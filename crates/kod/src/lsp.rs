//! Language servers and what they show in the editor.

mod agents;
mod changes;
mod completion;
pub mod hints;
mod places;
mod remote;
mod symbols;
mod words;

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use kod_lang::Tool;
use kod_lsp::{
    Capabilities, Client, Completion, Diagnostic, Encoding, Event, Failure, Launch, Paths,
    Position, RequestId, Severity,
};
use rune::{TextEdit, Tx};
use serde_json::{Value, json};

use crate::app::{App, Doc, DocId, Message, Place};

use self::hints::Hints;
use changes::Revisions;
pub use changes::{ALL_ACTIONS, Offers, REFACTORS, SOURCE_ACTIONS};
pub use completion::{Call, Menu, Stops};
pub use places::{Links, Reference, Show, What};
pub use symbols::{FolderSymbol, Symbols};
pub use words::Words;

pub type ServerId = u64;

/// Larger files are not sent to servers.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// How long the pointer has to rest before a card opens or closes.
const HOVER_DELAY: Duration = Duration::from_millis(300);

pub struct Server {
    id: ServerId,
    tool: Tool,
    root: PathBuf,
    paths: Paths,
    link: Link,
    state: State,
    /// The documents the server knows, as it last saw them.
    open: HashMap<DocId, Opened>,
}

/// The way to a server.
enum Link {
    Own(Client),
    /// It runs where the files of the room are.
    Room(remote::Remote),
}

enum State {
    Starting,
    Ready(Capabilities),
    Stopped(String),
}

struct Opened {
    path: PathBuf,
    revision: u64,
    version: i64,
    /// The server has told the problems of this version.
    checked: bool,
    /// Only kept for a server that takes changes to it.
    text: String,
    language: String,
}

impl Server {
    pub fn name(&self) -> &str {
        &self.tool.command
    }

    /// Why the server is not running, if it is not.
    pub fn stopped(&self) -> Option<&str> {
        match &self.state {
            State::Stopped(reason) => Some(reason),
            _ => None,
        }
    }

    pub fn serves(&self, doc: DocId) -> bool {
        self.open.contains_key(&doc)
    }

    fn capabilities(&self) -> Option<&Capabilities> {
        match &self.state {
            State::Ready(capabilities) => Some(capabilities),
            _ => None,
        }
    }

    fn encoding(&self) -> Encoding {
        self.capabilities().map(|c| c.encoding).unwrap_or_default()
    }

    /// The name of a document that the server knows.
    fn uri(&self, doc: &Doc) -> Option<String> {
        let opened = self.open.get(&doc.id)?;
        Some(self.paths.to_uri(&opened.path))
    }

    /// The parameters that most requests about a place start with.
    fn position(&self, doc: &Doc, byte: usize) -> Value {
        json!({
            "textDocument": { "uri": self.uri(doc) },
            "position": Position::from_byte(&doc.edit.text, byte, self.encoding()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Server(ServerId),
    /// By its command.
    Linter(String),
    /// Rows with another number of columns.
    Columns,
}

/// A problem that a server or a linter found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub origin: Origin,
    pub range: Range<usize>,
    pub severity: Severity,
    pub message: String,
    /// The problem as the server wrote it.
    pub raw: Value,
}

enum Purpose {
    Complete {
        start: usize,
    },
    /// Shows more about an item in the menu.
    Resolve {
        items: Rc<[Completion]>,
        index: usize,
    },
    /// Finishes a completion that was accepted. `before` is the text up to it.
    Finish {
        before: String,
    },
    Signature,
    Hover {
        byte: usize,
    },
    /// Whether the word at `start` can be clicked.
    Link {
        start: usize,
    },
    Symbols,
    FolderSymbols {
        query: String,
    },
    /// The places with the same name as at the caret.
    SameName {
        caret: usize,
        revision: u64,
    },
    Tokens {
        revision: u64,
    },
    Hints {
        revision: u64,
    },
    /// Finds the function or type to ask more about.
    Prepare {
        what: What,
        show: Show,
    },
    Places {
        what: What,
        show: Show,
        byte: usize,
    },
    Rename {
        revisions: Revisions,
    },
    Actions {
        revisions: Revisions,
    },
    Command,
    Format {
        revision: u64,
    },
    /// For an agent.
    Agent {
        want: agents::Want,
        reply: kod_mcp::Reply,
    },
}

impl Purpose {
    /// Whether the user asked for this and has to know when it fails.
    fn is_command(&self) -> bool {
        use Purpose::*;
        match self {
            Prepare { .. }
            | Places { .. }
            | Rename { .. }
            | Actions { .. }
            | Command
            | Format { .. } => true,
            Complete { .. }
            | Resolve { .. }
            | Finish { .. }
            | Signature
            | Hover { .. }
            | Link { .. }
            | SameName { .. }
            | Tokens { .. }
            | Hints { .. }
            | FolderSymbols { .. }
            | Agent { .. }
            | Symbols => false,
        }
    }
}

struct Pending {
    server: ServerId,
    id: RequestId,
    doc: DocId,
    purpose: Purpose,
}

pub struct Card {
    pub doc: DocId,
    /// The word or problem the card is about.
    pub range: Range<usize>,
    pub text: Option<String>,
}

#[derive(Default)]
pub struct Lsp {
    pub servers: Vec<Server>,
    pub menu: Option<Menu>,
    pub call: Option<Call>,
    pub card: Option<Card>,
    pub on_card: bool,
    pub links: Links,
    next_id: ServerId,
    pending: Vec<Pending>,
    hover_target: Option<(DocId, usize)>,
    /// Counts pointer moves, so that an outdated timer can tell.
    hover_generation: u64,
}

impl Lsp {
    fn server(&self, id: ServerId) -> Option<&Server> {
        self.servers.iter().find(|server| server.id == id)
    }
}

impl App {
    /// Starts the servers the open documents need, and tells servers what changed.
    pub fn sync_servers(&mut self) {
        self.sync_remote();
        for server in &mut self.lsp.servers {
            let Link::Own(client) = &server.link else {
                continue;
            };
            let paths = &server.paths;
            let tool = &server.tool;
            server.open.retain(|id, opened| {
                let same = |doc: &Doc| {
                    let language = doc.language.as_ref();
                    doc.id == *id
                        && doc.path.as_ref() == Some(&opened.path)
                        && language.is_some_and(|language| {
                            language.name == opened.language && language.lsp.contains(tool)
                        })
                };
                let keep = self.docs.iter().any(same);
                if !keep {
                    let uri = paths.to_uri(&opened.path);
                    client.notify(
                        "textDocument/didClose",
                        json!({ "textDocument": { "uri": uri } }),
                    );
                }
                keep
            });
        }

        let mut missing = Vec::new();
        for doc in self
            .docs
            .iter()
            .filter(|doc| doc.edit.text.len() <= MAX_BYTES)
        {
            let (Some(language), Some(root)) = (&doc.language, &doc.project) else {
                continue;
            };
            if !self.is_trusted(root) {
                continue;
            }
            for tool in &language.lsp {
                let wanted = (tool, root);
                let known = self
                    .lsp
                    .servers
                    .iter()
                    .any(|s| (&s.tool, &s.root) == wanted);
                if !known && !missing.contains(&(tool.clone(), root.clone())) {
                    missing.push((tool.clone(), root.clone()));
                }
            }
        }
        for (tool, root) in missing {
            self.start_server(tool, root);
        }

        for doc in self
            .docs
            .iter()
            .filter(|doc| doc.edit.text.len() <= MAX_BYTES)
        {
            let (Some(language), Some(root), Some(path)) = (&doc.language, &doc.project, &doc.path)
            else {
                continue;
            };
            let revision = doc.edit.content_revision();
            for server in &mut self.lsp.servers {
                let Link::Own(client) = &server.link else {
                    continue;
                };
                if server.root != *root || !language.lsp.contains(&server.tool) {
                    continue;
                }
                let uri = server.paths.to_uri(path);
                let capabilities = match &server.state {
                    State::Ready(capabilities) => Some(capabilities),
                    _ => None,
                };
                match server.open.get_mut(&doc.id) {
                    Some(opened) if opened.revision == revision => {}
                    Some(opened) => {
                        opened.revision = revision;
                        opened.version += 1;
                        opened.checked = false;
                        let text = &doc.edit.text;
                        let change = match capabilities.filter(|server| server.incremental) {
                            Some(server) => kod_lsp::change(&opened.text, text, server.encoding),
                            None => json!({ "text": text }),
                        };
                        // Before a server is ready, it is not known what it takes.
                        if capabilities.is_none_or(|server| server.incremental) {
                            opened.text.clone_from(text);
                        }
                        let params = json!({
                            "textDocument": { "uri": uri, "version": opened.version },
                            "contentChanges": [change],
                        });
                        client.notify("textDocument/didChange", params);
                    }
                    None => {
                        let params = json!({ "textDocument": {
                            "uri": uri,
                            "languageId": language.id_for(path),
                            "version": 1,
                            "text": doc.edit.text,
                        }});
                        client.notify("textDocument/didOpen", params);
                        let opened = Opened {
                            path: path.clone(),
                            revision,
                            version: 1,
                            checked: false,
                            text: doc.edit.text.clone(),
                            language: language.name.clone(),
                        };
                        server.open.insert(doc.id, opened);
                    }
                }
            }
        }
    }

    fn start_server(&mut self, tool: Tool, root: PathBuf) {
        let id = self.lsp.next_id;
        self.lsp.next_id += 1;
        let launch = Launch {
            program: kod_rpc::Launch {
                command: tool.command.clone(),
                args: tool.args.clone(),
                root: root.clone(),
            },
            settings: json!(tool.settings),
        };
        let deliver = self.deliver();
        let client = Client::start(launch, move |event| {
            deliver(Message::Server { server: id, event });
        });
        self.lsp.servers.push(Server {
            id,
            tool,
            paths: Paths::for_root(&root),
            root,
            link: Link::Own(client),
            state: State::Starting,
            open: HashMap::new(),
        });
    }

    pub fn restart_servers(&mut self) {
        // Those of a room belong to its owner.
        let servers = std::mem::take(&mut self.lsp.servers).into_iter();
        let servers = servers.filter(|server| matches!(server.link, Link::Room(_)));
        self.lsp = Lsp {
            servers: servers.collect(),
            next_id: self.lsp.next_id,
            links: std::mem::take(&mut self.lsp.links),
            ..Lsp::default()
        };
        for doc in &mut self.docs {
            doc.marks.clear();
            doc.columns = None;
            doc.forget_symbols();
        }
        self.restart_linters();
    }

    /// Stops the servers that no document needs.
    pub fn stop_idle_servers(&mut self) {
        self.lsp
            .servers
            .retain(|server| matches!(server.link, Link::Room(_)) || !server.open.is_empty());
    }

    /// Tells the servers about files that are not open.
    pub fn tell_changed(&self, written: &[PathBuf]) {
        for server in &self.lsp.servers {
            let own = written.iter().filter(|path| path.starts_with(&server.root));
            let changes: Vec<_> = own
                // 2 means changed.
                .map(|path| json!({ "uri": server.paths.to_uri(path), "type": 2 }))
                .collect();
            if let Link::Own(client) = &server.link
                && !changes.is_empty()
            {
                let method = "workspace/didChangeWatchedFiles";
                let params = json!({ "changes": changes });
                client.notify(method, params);
            }
        }
    }

    pub fn tell_saved(&self, id: DocId) {
        for server in self.lsp.servers.iter() {
            if let Link::Own(client) = &server.link
                && let Some(opened) = server.open.get(&id)
            {
                let uri = server.paths.to_uri(&opened.path);
                let params = json!({ "textDocument": { "uri": uri } });
                client.notify("textDocument/didSave", params);
            }
        }
    }

    pub fn on_server(&mut self, id: ServerId, event: Event, tx: &mut Tx) {
        let Some(server) = self.lsp.servers.iter_mut().find(|server| server.id == id) else {
            return;
        };
        match event {
            Event::Ready(capabilities) => {
                if !capabilities.incremental {
                    for opened in server.open.values_mut() {
                        opened.text = String::new();
                    }
                }
                server.state = State::Ready(capabilities);
            }
            Event::Refresh => {
                for doc in &mut self.docs {
                    doc.words.ask_again();
                    doc.hints.ask_again();
                }
            }
            Event::Stopped { reason } => {
                server.state = State::Stopped(reason);
                self.lsp.pending.retain(|pending| pending.server != id);
                for doc in &mut self.docs {
                    doc.marks.retain(|mark| mark.origin != Origin::Server(id));
                    doc.words = Words::default();
                    doc.hints = Hints::default();
                }
            }
            Event::Diagnostics {
                path,
                version,
                items,
            } => {
                let encoding = server.encoding();
                let doc = self.docs.iter_mut().find(|doc| {
                    let path_of = doc.path.as_deref();
                    path_of.is_some_and(|own| server.paths.same(own, &path))
                });
                let Some(doc) = doc else { return };
                if let Some(opened) = server.open.get_mut(&doc.id) {
                    opened.checked |= version.is_none_or(|version| version == opened.version);
                }
                doc.take_problems(id, items, encoding);
            }
            Event::Edit(edit) => {
                self.change_files(id, &edit, None, None);
            }
            Event::Response {
                id: request,
                result,
            } => {
                let pending = &mut self.lsp.pending;
                let at = pending
                    .iter()
                    .position(|p| (p.server, p.id) == (id, request));
                if let Some(at) = at {
                    let pending = pending.swap_remove(at);
                    self.answered(pending, result, tx);
                }
            }
        }
    }

    /// Asks the first server that can about a place. Returns whether there is one.
    fn ask_at(
        &mut self,
        doc: DocId,
        byte: usize,
        method: &str,
        can: impl Fn(&Capabilities) -> bool,
        purpose: Purpose,
    ) -> bool {
        self.ask(
            doc,
            method,
            |server| server.capabilities().is_some_and(&can),
            purpose,
            |server, doc| server.position(doc, byte),
        )
    }

    /// Asks the first server that can. Returns whether there is one.
    fn ask(
        &mut self,
        id: DocId,
        method: &str,
        can: impl Fn(&Server) -> bool,
        purpose: Purpose,
        params: impl FnOnce(&Server, &Doc) -> Value,
    ) -> bool {
        // Positions only make sense to a server that has the current text.
        self.sync_servers();
        self.send_changes(id);
        let Some(doc) = self.docs.iter().find(|doc| doc.id == id) else {
            return false;
        };
        let connection = self.online.connection();
        let mut servers = self.lsp.servers.iter_mut();
        let Some(server) = servers.find(|server| server.serves(id) && can(server)) else {
            return false;
        };
        let params = params(server, doc);
        // A newer question of the same kind makes the older one pointless.
        let kind = std::mem::discriminant(&purpose);
        self.lsp.pending.retain(|pending| {
            // Several files can wait to be saved until they are formatted.
            let formats = matches!(pending.purpose, Purpose::Format { .. });
            let agents = matches!(pending.purpose, Purpose::Agent { .. });
            let other = agents || (formats && pending.doc != id);
            let keep = other || std::mem::discriminant(&pending.purpose) != kind;
            if !keep && pending.server == server.id {
                match (&server.link, connection) {
                    (Link::Own(client), _) => client.cancel(pending.id),
                    (Link::Room(remote), Some(room)) => remote.cancel(pending.id, room),
                    (Link::Room(_), None) => {}
                }
            }
            keep
        });
        let request = match (&mut server.link, connection) {
            (Link::Own(client), _) => client.request(method, params),
            (Link::Room(remote), Some(room)) => match remote.request(method, &params, doc, room) {
                Some(request) => request,
                None => return false,
            },
            (Link::Room(_), None) => return false,
        };
        self.lsp.pending.push(Pending {
            server: server.id,
            id: request,
            doc: id,
            purpose,
        });
        true
    }

    fn answered(&mut self, pending: Pending, result: Result<Value, Failure>, tx: &mut Tx) {
        let Some(server) = self.lsp.server(pending.server) else {
            return;
        };
        let (encoding, name) = (server.encoding(), server.name().to_owned());
        let result = match result {
            Ok(result) => result,
            Err(e) => {
                if let Purpose::Agent { reply, .. } = pending.purpose {
                    return reply.send(Err(format!("{name}: {}", e.message)));
                }
                if e.outdated {
                    self.ask_again(pending.doc, &pending.purpose);
                }
                // Saving a file with a mistake in it is not a reason to complain.
                let saving = self
                    .doc(pending.doc)
                    .is_some_and(|d| d.formatting.is_some());
                let formatting = matches!(pending.purpose, Purpose::Format { .. });
                if pending.purpose.is_command() && !(saving && formatting) {
                    self.notice = Some(format!("{name}: {}", e.message));
                }
                if formatting {
                    self.save_formatted(pending.doc);
                }
                return;
            }
        };
        match pending.purpose {
            Purpose::Complete { start } => {
                self.completions_came(pending.server, pending.doc, start, &result);
            }
            Purpose::Resolve { items, index } => self.item_resolved(&items, index, &result),
            Purpose::Finish { before } => {
                self.finish_completion(pending.doc, &before, &result, encoding);
            }
            Purpose::Signature => self.signature_came(pending.doc, &result),
            Purpose::Link { start } => self.link_came(pending.doc, start, &result),
            Purpose::Symbols => self.symbols_came(pending.doc, &result, encoding),
            Purpose::FolderSymbols { query } => {
                self.folder_symbols_came(pending.server, &query, &result);
            }
            Purpose::SameName { caret, revision } => {
                self.same_names_came(pending.doc, (caret, revision), &result, encoding);
            }
            Purpose::Tokens { revision } => {
                self.tokens_came(pending.server, pending.doc, revision, &result);
            }
            Purpose::Hints { revision } => {
                self.hints_came(pending.doc, revision, &result, encoding);
            }
            Purpose::Prepare { what, show } => {
                self.prepared_places(pending.server, pending.doc, (what, show), &result);
            }
            Purpose::Places { what, show, byte } => {
                let asked = (what, show, byte);
                self.places_came(pending.server, pending.doc, asked, &result);
            }
            Purpose::Rename { revisions } => {
                self.change_files(pending.server, &result, Some(&revisions), None);
            }
            Purpose::Actions { revisions } => {
                self.actions_came(pending.server, revisions, &result, tx);
            }
            Purpose::Command => {}
            Purpose::Agent { want, reply } => {
                self.answer_agent(pending.server, pending.doc, want, reply, &result);
            }
            Purpose::Hover { byte } => {
                if let Some(text) = kod_lsp::hover_text(&result) {
                    self.show_hover(pending.doc, byte, text);
                }
            }
            Purpose::Format { revision } => {
                self.formatted(pending.doc, revision, &result, encoding);
                self.save_formatted(pending.doc);
            }
        }
    }

    /// Shows a place in a file that a server named.
    pub fn go_to(&mut self, path: PathBuf, place: Option<Place>, tx: &mut Tx) {
        let paths = Paths::for_root(&path);
        let mut docs = self.docs.iter();
        let open = docs.find(|doc| {
            let own = doc.path.as_deref();
            own.is_some_and(|own| paths.same(own, &path))
        });
        match open.map(|doc| doc.id) {
            Some(id) => self.show(id, place, tx),
            None => self.glance_at(path, place),
        }
    }

    /// Called for each move of the pointer over the text. Returns whether it is on other text now.
    /// This doesn't ask Rune what is there, which can answer for where the text was before it
    /// scrolled.
    pub fn pointer_at(&mut self, view: DocId, at: [f32; 2]) -> bool {
        let style = self.config.style;
        // The twin of a document has no cards and links.
        let doc = self.by_view(view).filter(|doc| self.is_main(doc));
        let Some(id) = doc.map(|doc| doc.id) else {
            return false;
        };
        let byte = doc.and_then(|doc| {
            let (byte, on_it) = doc.byte_at(at, style)?;
            let char = doc.edit.text[byte..].chars().next();
            (on_it && char.is_some_and(|char| !char.is_whitespace())).then_some(byte)
        });
        let changed = self.lsp.links.is_elsewhere(byte.map(|byte| (id, byte)));
        if changed {
            self.hovered(id, byte);
        }
        changed
    }

    /// Called when the pointer moves to other text, or off the text.
    pub fn hovered(&mut self, id: DocId, byte: Option<usize>) {
        self.pointer_moved(byte.map(|byte| (id, byte)));
        let card = self.lsp.card.as_ref();
        if byte.is_some_and(|byte| card.is_some_and(|c| c.doc == id && c.range.contains(&byte))) {
            self.lsp.hover_generation += 1;
            return;
        }
        self.hover_later(byte.map(|byte| (id, byte)));
    }

    pub fn hovered_card(&mut self, on_card: bool) {
        self.lsp.on_card = on_card;
        if !on_card {
            self.hover_later(None);
        }
    }

    /// Shows what is known about a place, without waiting for the pointer.
    pub fn hover_at(&mut self, id: DocId, byte: usize) {
        self.lsp.hover_target = Some((id, byte));
        self.lsp.hover_generation += 1;
        self.hover_rested(self.lsp.hover_generation);
    }

    fn hover_later(&mut self, target: Option<(DocId, usize)>) {
        self.lsp.hover_target = target;
        self.lsp.hover_generation += 1;
        if target.is_some() || self.lsp.card.is_some() {
            let generation = self.lsp.hover_generation;
            self.spawn_after(HOVER_DELAY, move || Message::HoverRested { generation });
        }
    }

    pub fn hover_rested(&mut self, generation: u64) {
        if generation != self.lsp.hover_generation || self.lsp.on_card {
            return;
        }
        self.lsp.card = None;
        let Some((id, byte)) = self.lsp.hover_target else {
            return;
        };
        let Some(doc) = self.doc(id) else {
            return;
        };
        let problem = doc.marks_at(byte).next().map(|mark| mark.range.clone());
        let column = doc.columns.as_ref().and_then(|columns| {
            let (number, name) = columns.name_at(&doc.edit.text, byte)?;
            Some(format!("Column {number}: `{}`", name.replace('`', "'")))
        });
        self.lsp.card = problem.map(|range| Card {
            doc: id,
            range,
            text: None,
        });
        if let Some(column) = column {
            self.show_hover(id, byte, column);
        }
        // While a program is stopped, its values say more than its types.
        if !self.ask_value(id, byte) {
            self.ask_hover(id, byte);
        }
    }

    /// Asks a server about what is at a byte.
    pub fn ask_hover(&mut self, id: DocId, byte: usize) {
        self.ask_at(
            id,
            byte,
            "textDocument/hover",
            |c| c.hover,
            Purpose::Hover { byte },
        );
    }

    /// Shows an answer about what is at a byte, if the pointer is still there.
    pub fn show_hover(&mut self, id: DocId, byte: usize, text: String) {
        if self.lsp.hover_target != Some((id, byte)) {
            return;
        }
        let Some(doc) = self.doc(id) else { return };
        let range = word_at(&doc.edit.text, byte);
        let card = self.lsp.card.get_or_insert(Card {
            doc: id,
            range,
            text: None,
        });
        card.text = Some(text);
    }

    pub fn close_card(&mut self) {
        self.lsp.card = None;
        self.lsp.on_card = false;
        self.lsp.hover_target = None;
        self.lsp.hover_generation += 1;
    }

    /// Goes to the first problem after the caret, or around to the first one.
    pub fn next_problem(&mut self, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let caret = doc.edit.range().0;
        let next = doc
            .marks
            .iter()
            .find(|mark| mark.range.start > caret)
            .or(doc.marks.first());
        if let Some(start) = next.map(|mark| mark.range.start) {
            self.show_bytes(doc.id, start..start, tx);
        }
    }
}

impl Doc {
    /// Shows what a server has found, in place of what it has found before.
    fn take_problems(&mut self, id: ServerId, items: Vec<Diagnostic>, encoding: Encoding) {
        self.marks.retain(|mark| mark.origin != Origin::Server(id));
        self.marks.extend(items.into_iter().map(|item| Mark {
            origin: Origin::Server(id),
            range: item.range.to_bytes(&self.edit.text, encoding),
            severity: item.severity,
            message: item.message,
            raw: item.raw,
        }));
        self.marks
            .sort_by_key(|mark| (mark.range.start, mark.severity));
    }

    pub fn marks_at(&self, byte: usize) -> impl Iterator<Item = &Mark> {
        self.marks.iter().filter(move |mark| {
            mark.range.contains(&byte) || (mark.range.is_empty() && mark.range.start == byte)
        })
    }

    /// Keeps the marks on their text after an edit at the caret that made it `grown` longer.
    pub fn move_marks(&mut self, grown: isize) {
        let edited = self.edit.focus.saturating_sub(grown.max(0) as usize);
        let moved = |at: usize| {
            if at >= edited {
                at.saturating_add_signed(grown)
            } else {
                at
            }
        };
        for mark in &mut self.marks {
            mark.range = moved(mark.range.start)..moved(mark.range.end);
        }
        self.words.move_tokens(moved);
        self.hints.follow(moved);
    }
}

fn bytes_of(
    edits: Vec<kod_lsp::TextEdit>,
    text: &str,
    encoding: Encoding,
) -> Vec<(Range<usize>, String)> {
    let edits = edits.into_iter();
    edits
        .map(|edit| (edit.range.to_bytes(text, encoding), edit.text))
        .collect()
}

/// Makes `edits` as one undo step, and keeps the selection. Their ranges must not overlap.
/// Edits at the same place are applied so that their texts are in the order of the list. Those
/// that overlap have no meaning, so then nothing changes.
fn apply_edits(edit: &mut TextEdit, mut edits: Vec<(Range<usize>, String)>) {
    edits.reverse();
    edits.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    let is_wrong = |pair: &[(Range<usize>, String)]| pair[1].0.end > pair[0].0.start;
    if edits.windows(2).any(is_wrong) || edits.iter().any(|(range, _)| range.start > range.end) {
        return;
    }
    let mut ends = [edit.anchor, edit.focus];
    // An edit in a hidden part would go around it.
    edit.clear_concealed();
    edit.clear_extra_carets();
    edit.undo_group(|edit| {
        for (range, text) in edits {
            if edit.text[range.clone()] == text {
                continue;
            }
            for end in &mut ends {
                if range.end <= *end {
                    *end = *end - range.len() + text.len();
                } else if range.start < *end {
                    *end = range.start + text.floor_char_boundary(*end - range.start);
                }
            }
            edit.set_selection(range.start, range.end);
            edit.insert(&text);
        }
    });
    let [anchor, focus] = ends.map(|end| edit.text.floor_char_boundary(end));
    edit.set_selection(anchor, focus);
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_word(text: Option<&str>) -> bool {
    text.is_some_and(|text| text.chars().all(is_word_char))
}

fn word_start(text: &str, byte: usize) -> usize {
    text[..byte].trim_end_matches(is_word_char).len()
}

pub fn word_at(text: &str, byte: usize) -> Range<usize> {
    let byte = text.floor_char_boundary(byte);
    let rest = &text[byte..];
    let after = rest.len() - rest.trim_start_matches(is_word_char).len();
    let start = word_start(text, byte);
    start..(byte + after).max(start + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_are_one_undo_step_and_keep_the_caret() {
        let mut edit = TextEdit::new("a\nfo\nz");
        edit.set_caret(4);
        apply_edits(
            &mut edit,
            vec![(2..4, "foo".into()), (0..0, "use x;\n".into())],
        );
        assert_eq!(edit.text, "use x;\na\nfoo\nz");
        assert_eq!(edit.focus, "use x;\na\nfoo".len());
        edit.undo();
        assert_eq!(edit.text, "a\nfo\nz");
        edit.set_selection(2, 4);
        let mut other = TextEdit::new("abc");
        let at = |range, text: &str| (range, text.to_owned());
        apply_edits(
            &mut other,
            vec![at(1..1, "X"), at(1..1, "Y"), at(1..2, "B")],
        );
        assert_eq!(other.text, "aXYBc");
        apply_edits(&mut other, vec![at(0..3, ""), at(2..5, "")]);
        assert_eq!(other.text, "aXYBc");
        apply_edits(&mut edit, vec![(0..0, "x\n".into())]);
        assert_eq!(edit.selected(), "fo");
    }

    #[test]
    fn finds_words() {
        assert_eq!(word_at("a çok_1.b", 4), 2..8);
        assert_eq!(word_start("a.foo", 5), 2);
        assert_eq!(word_at("a", 1), 0..1);
    }
}
