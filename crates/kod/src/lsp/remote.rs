//! The language servers of a room, which guests ask through the room.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use kod_lang::Tool;
use kod_lsp::{Event, Failure, FileEdit, Paths, RequestId};
use kod_room::{Connection, Digest, RoomServer, ServerState, ToHost, digest};
use rune::Tx;
use serde_json::Value;

use super::{Link, Opened, Server, ServerId, State};
use crate::app::{App, Doc};

/// Lines of places in more files than this are not shown.
const MAX_FILES: usize = 200;

pub struct Remote {
    /// Its number in the room.
    server: u32,
    next: RequestId,
    /// The files that it knows, by their numbers in the room.
    files: Vec<u32>,
    /// What the texts have to be for the changes that it has offered last.
    offered: HashMap<String, Digest>,
}

impl Remote {
    /// `None` if the file is not connected with the room now.
    pub fn request(
        &mut self,
        method: &str,
        params: &Value,
        doc: &Doc,
        room: &Connection,
    ) -> Option<RequestId> {
        let file = doc.linked.as_ref()?.file()?;
        self.next += 1;
        room.send(ToHost::Ask {
            server: self.server,
            id: self.next,
            file,
            method: method.to_owned(),
            params: params.to_string(),
            text: digest(&doc.edit.text),
        });
        Some(self.next)
    }

    pub fn cancel(&self, id: RequestId, room: &Connection) {
        let server = self.server;
        room.send(ToHost::Cancel { server, id });
    }
}

impl App {
    /// Whether to ask for what is long and new after each change. Through a room, that waits until
    /// typing pauses.
    pub(super) fn can_ask_much(&self, doc: &Doc) -> bool {
        !self.is_guest() || doc.rest.1 == Some(doc.edit.content_revision())
    }

    fn remote(&mut self, number: u32) -> Option<&mut Server> {
        let mut servers = self.lsp.servers.iter_mut();
        servers.find(|own| matches!(&own.link, Link::Room(remote) if remote.server == number))
    }

    /// Takes the list of the servers in the room.
    pub fn room_servers(&mut self, now: Vec<RoomServer>, tx: &mut Tx) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let numbers: Vec<_> = now.iter().map(|server| server.id).collect();
        self.forget_remote(|number| !numbers.contains(&number));
        for new in now {
            if self.remote(new.id).is_none() {
                let id = self.lsp.next_id;
                self.lsp.next_id += 1;
                self.lsp.servers.push(Server {
                    id,
                    tool: Tool {
                        command: new.name,
                        args: Vec::new(),
                        settings: Default::default(),
                    },
                    paths: Paths::Room { root: root.clone() },
                    root: root.clone(),
                    link: Link::Room(Remote {
                        server: new.id,
                        next: 0,
                        files: Vec::new(),
                        offered: HashMap::new(),
                    }),
                    state: State::Starting,
                    open: HashMap::new(),
                });
            }
            let Some(server) = self.remote(new.id) else {
                continue;
            };
            if let Link::Room(remote) = &mut server.link {
                remote.files = new.files;
            }
            let id = server.id;
            match (new.state, &server.state) {
                (ServerState::Ready(can), State::Starting) => {
                    self.on_server(id, Event::Ready(can), tx);
                }
                (ServerState::Stopped(reason), State::Starting | State::Ready(_)) => {
                    self.on_server(id, Event::Stopped { reason }, tx);
                }
                _ => {}
            }
        }
    }

    /// Forgets servers of the room, by their numbers in it.
    pub fn forget_remote(&mut self, is_gone: impl Fn(u32) -> bool) {
        let gone = |server: &Server| match &server.link {
            Link::Room(remote) => is_gone(remote.server),
            Link::Own(_) => false,
        };
        let ids: Vec<ServerId> = self
            .lsp
            .servers
            .iter()
            .filter(|server| gone(server))
            .map(|server| server.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        self.lsp.servers.retain(|server| !ids.contains(&server.id));
        let pending = std::mem::take(&mut self.lsp.pending);
        let (old, kept) = pending
            .into_iter()
            .partition(|pending| ids.contains(&pending.server));
        self.lsp.pending = kept;
        for doc in &mut self.docs {
            doc.marks.retain(|mark| {
                !ids.iter()
                    .any(|id| mark.origin == super::Origin::Server(*id))
            });
            doc.words.ask_again();
            doc.hints.ask_again();
            doc.symbols.ask_again();
        }
        // A file that waits for its formatting still has to be saved.
        for pending in Vec::from_iter::<Vec<super::Pending>>(old) {
            if matches!(pending.purpose, super::Purpose::Format { .. }) {
                self.save_formatted(pending.doc);
            }
        }
    }

    /// Finds out which documents the servers of the room know.
    pub(super) fn sync_remote(&mut self) {
        let docs = &self.docs;
        for server in &mut self.lsp.servers {
            let Link::Room(remote) = &server.link else {
                continue;
            };
            let known = docs.iter().filter(|doc| {
                let file = doc.linked.as_ref().and_then(|linked| linked.file());
                file.is_some_and(|file| remote.files.contains(&file))
            });
            let known: Vec<_> = known.collect();
            server
                .open
                .retain(|id, _| known.iter().any(|doc| doc.id == *id));
            for doc in known {
                let revision = doc.edit.content_revision();
                let opened = server.open.entry(doc.id).or_insert_with(|| Opened {
                    path: PathBuf::new(),
                    revision,
                    version: 0,
                    checked: false,
                    text: String::new(),
                    language: String::new(),
                });
                if opened.revision != revision {
                    (opened.revision, opened.checked) = (revision, false);
                }
                if doc.path.as_ref() != Some(&opened.path) {
                    opened.path = doc.path.clone().unwrap_or_default();
                }
            }
        }
    }

    pub fn remote_answer(
        &mut self,
        number: u32,
        id: RequestId,
        result: Result<String, Failure>,
        texts: Vec<(String, Digest)>,
        tx: &mut Tx,
    ) {
        let Some(server) = self.remote(number) else {
            return;
        };
        if let Link::Room(remote) = &mut server.link
            && !texts.is_empty()
        {
            remote.offered = texts.into_iter().collect();
        }
        let result = result.map(|result| serde_json::from_str(&result).unwrap_or_default());
        let id_here = server.id;
        self.on_server(id_here, Event::Response { id, result }, tx);
    }

    pub fn remote_refresh(&mut self, number: u32, tx: &mut Tx) {
        if let Some(id) = self.remote(number).map(|server| server.id) {
            self.on_server(id, Event::Refresh, tx);
        }
    }

    pub fn remote_problems(&mut self, number: u32, file: u32, items: &str, text: Option<Digest>) {
        self.sync_servers();
        let mut servers = self.lsp.servers.iter_mut();
        let server =
            servers.find(|own| matches!(&own.link, Link::Room(remote) if remote.server == number));
        let mut docs = self.docs.iter_mut();
        let doc = docs.find(|doc| doc.linked.as_ref().and_then(|own| own.file()) == Some(file));
        let Some((server, doc)) = server.zip(doc) else {
            return;
        };
        if let Some(opened) = server.open.get_mut(&doc.id) {
            opened.checked = text.is_none_or(|text| text == digest(&doc.edit.text));
        }
        let items = serde_json::from_str::<Value>(items).unwrap_or_default();
        let items = kod_lsp::diagnostics(&serde_json::json!({ "diagnostics": items }));
        doc.take_problems(server.id, items, server.encoding());
    }

    /// Whether a document is what a server of the room has offered to change. `None` for servers
    /// that run here.
    pub(super) fn fits_offer(&self, id: ServerId, doc: &Doc) -> Option<bool> {
        let Link::Room(remote) = &self.lsp.server(id)?.link else {
            return None;
        };
        let name = doc
            .path
            .as_deref()
            .and_then(|path| self.name_in_room(path))?;
        Some(remote.offered.get(&name) == Some(&digest(&doc.edit.text)))
    }

    /// Lets the room change files that are not open here.
    pub(super) fn change_in_room(&mut self, id: ServerId, closed: Vec<FileEdit>) {
        let encoding = self
            .lsp
            .server(id)
            .map(Server::encoding)
            .unwrap_or_default();
        let files = closed
            .into_iter()
            .filter_map(|file| Some((self.name_in_room(&file.path)?, file.edits)));
        let files = files.collect();
        if let Some(room) = self.online.connection() {
            room.send(ToHost::Change { encoding, files });
        }
    }

    /// Reads files that are not open, from the disk or from the room, and calls `then` with their
    /// texts on another thread.
    pub(super) fn read_closed(
        &mut self,
        paths: Vec<PathBuf>,
        then: impl FnOnce(HashMap<PathBuf, Arc<str>>) + Send + 'static,
    ) {
        if !self.is_guest() {
            let read = |path: PathBuf| {
                let loaded = kod_core::file::load(&path).ok()?;
                Some((path, Arc::from(loaded.text)))
            };
            let work = move || then(paths.into_iter().filter_map(read).collect());
            rune::task::spawn("kod-read", work).ok();
            return;
        }
        let start = move |texts| {
            // Without a thread, there is no answer, which is no harm.
            rune::task::spawn("kod-read", move || then(texts)).ok();
        };
        /// Calls `then` once nobody waits for a text any more.
        struct Collected<F: FnOnce(HashMap<PathBuf, Arc<str>>)> {
            texts: RefCell<HashMap<PathBuf, Arc<str>>>,
            left: std::cell::Cell<usize>,
            then: RefCell<Option<F>>,
        }
        impl<F: FnOnce(HashMap<PathBuf, Arc<str>>)> Collected<F> {
            fn came(&self) {
                self.left.set(self.left.get() - 1);
                if self.left.get() == 0
                    && let Some(then) = self.then.borrow_mut().take()
                {
                    then(self.texts.take());
                }
            }
        }
        let paths: Vec<_> = paths.into_iter().take(MAX_FILES).collect();
        let all = Rc::new(Collected {
            texts: RefCell::default(),
            left: std::cell::Cell::new(paths.len() + 1),
            then: RefCell::new(Some(start)),
        });
        for path in paths {
            let own = Rc::clone(&all);
            let name = path.clone();
            let answer = move |text: Result<String, String>| {
                if let Ok(text) = text {
                    own.texts.borrow_mut().insert(name, text.into());
                }
                own.came();
            };
            if self.read_in_room(Path::new(&path), answer).is_err() {
                all.came();
            }
        }
        all.came();
    }
}
