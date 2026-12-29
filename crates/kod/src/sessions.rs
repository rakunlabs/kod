//! Opens the tabs of the last time again, with the text that was not saved.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kod_core::file::{self, Format, LoadError, Loaded};
use kod_core::layout::Layout;
use kod_core::session::{self, Beside, Ended, Session, Store, Tab, Text};
use rune::Tx;

use crate::app::{App, Doc, DocId, Message};
use crate::online::is_remote;
use crate::picker::{PickerKind, Source};
use crate::viewer::{self, Viewer};

/// At most this much typing is lost in a crash.
const DELAY: Duration = Duration::from_secs(1);
/// The same for texts that take longer to write.
const LARGE_DELAY: Duration = Duration::from_secs(10);
const LARGE: usize = 1024 * 1024;

#[derive(Default)]
pub struct Sessions {
    dir: Option<PathBuf>,
    store: Option<Arc<Mutex<Store>>>,
    /// How many times tabs are being restored. Until that is done, nothing is written.
    restoring: usize,
    /// Only files were opened, such as the message of a commit, and no folder.
    only_files: bool,
    /// The sessions whose tabs are open now.
    continues: Vec<Ended>,
    /// The last one that was written, with the versions of the unsaved texts.
    written: (Session, HashMap<DocId, (u64, Format)>),
    /// Counts the writes.
    number: u64,
    /// Whether a write is running or about to.
    busy: bool,
    /// Files that are opened in the background, and where they go.
    pub awaited: HashMap<PathBuf, Awaited>,
}

/// The place of a tab that is not there yet.
pub struct Awaited {
    pane: usize,
    /// Whether the pane showed it.
    shown: bool,
    pub active: bool,
}

impl Sessions {
    /// Whether something is still to come in a pane.
    pub fn waits_for(&self, pane: usize) -> bool {
        self.awaited.values().any(|own| own.pane == pane)
    }

    pub fn keep_in(&mut self, dir: PathBuf) {
        self.store = Some(Arc::new(Mutex::new(Store::new(dir.clone()))));
        self.dir = Some(dir);
    }
}

pub struct Restored {
    tabs: Vec<RestoredTab>,
    continues: Vec<Ended>,
    /// Texts that could not be read.
    errors: Vec<String>,
    layout: Option<Layout>,
    /// The pane that was used last.
    pane: usize,
}

struct RestoredTab {
    tab: Tab,
    project: Option<PathBuf>,
    loaded: Result<Loaded, LoadError>,
    text: Option<String>,
    active: bool,
    /// Whether the layout is the one it was in.
    whole: bool,
    /// The panes that showed it.
    shown: Vec<usize>,
}

impl App {
    /// Opens a folder in this window, with its tabs.
    pub fn enter_folder(&mut self, root: PathBuf) {
        if self.online.room.is_some() {
            self.notice = Some("Leave the room before you open another folder".into());
            return;
        }
        if !root.is_dir() {
            self.notice = Some(format!("Could not open the folder {}", root.display()));
            return;
        }
        self.open_folder(root.clone());
        let Some(dir) = self.sessions.dir.clone() else {
            return;
        };
        let ended = session::others(&dir).ended.into_iter();
        let own = ended.filter(|own| own.session.root.as_ref() == Some(&root));
        let all = self.docs.is_empty() && self.config.settings.restore_tabs;
        self.restore(own.collect(), all, true);
    }

    pub fn open_recent(&mut self, tx: &mut Tx) {
        let mut folders = self.recent_folders();
        folders.retain(|folder| Some(folder) != self.root.as_ref());
        let source = Source::Folders(folders.into());
        self.open_picker_with(PickerKind::Folders, source, "", tx);
    }

    /// Restores what belongs to the folder or the files that kod was started with. Without any, that
    /// is what was open last, unless another window is open.
    pub fn restore_start(&mut self, has_files: bool) {
        let Some(dir) = self.sessions.dir.clone() else {
            return;
        };
        self.sessions.only_files = has_files && self.root.is_none();
        if self.sessions.only_files {
            return;
        }
        let found = session::others(&dir);
        session::forget_old(&found.ended);
        let all = self.config.settings.restore_tabs;
        let started_empty = self.root.is_none();
        if started_empty && !found.running && all {
            let last = found.ended.iter().find(|own| {
                let root = own.session.root.as_deref();
                root.is_none_or(Path::is_dir)
            });
            if let Some(root) = last.and_then(|own| own.session.root.clone()) {
                self.open_folder(root);
            }
        }
        let root = self.root.clone();
        let (own, others): (Vec<_>, Vec<_>) = found.ended.into_iter().partition(|own| {
            let other = own.session.root.as_ref();
            other == root.as_ref() || (started_empty && other.is_none())
        });
        let left = others.iter().find(|own| own.session.has_unsaved());
        if let Some(root) = left.and_then(|own| own.session.root.as_ref()) {
            let root = root.display();
            self.notice = Some(format!(
                "There is unsaved text from {root}. Open that folder to get it back."
            ));
        }
        self.restore(own, all && !(started_empty && found.running), !has_files);
    }

    /// Opens the tabs of the first session, and those with unsaved text of the others. `all` is off
    /// to only do the latter.
    fn restore(&mut self, sessions: Vec<Ended>, all: bool, select: bool) {
        let mut wanted = Vec::new();
        let root = self.root.clone();
        let mut all = all;
        let (mut layout, mut pane) = (None, 0);
        for (at, own) in sessions.iter().enumerate() {
            let whole = all && own.session.root == root;
            all &= !whole;
            if whole {
                (layout, pane) = (own.session.layout.clone(), own.session.pane);
            }
            for (index, tab) in own.session.tabs.iter().enumerate() {
                if whole || tab.unsaved.is_some() {
                    let active = select && whole && own.session.active == Some(index);
                    let project = tab.path.as_deref().map(|path| self.find_project(path));
                    let shown = own.session.shown.iter().enumerate();
                    let shown = shown.filter(|(_, at)| whole && **at == Some(index));
                    let shown = shown.map(|(pane, _)| pane).collect();
                    wanted.push((at, tab.clone(), project, active, whole, shown));
                }
            }
        }
        if sessions.is_empty() {
            return;
        }
        self.sessions.restoring += 1;
        self.spawn(move || {
            let mut failed = HashSet::new();
            let mut errors = Vec::new();
            let mut tabs = Vec::new();
            for (at, tab, project, active, whole, shown) in wanted {
                let text = match tab.unsaved.as_ref().map(|own| sessions[at].text(own)) {
                    Some(Ok(text)) => Some(text),
                    Some(Err(e)) => {
                        failed.insert(at);
                        errors.push(format!("Could not read an unsaved text: {e}"));
                        None
                    }
                    None => None,
                };
                let loaded = match &tab.path {
                    Some(path) if viewer::kind(path).is_none() => file::load(path),
                    _ => Ok(Loaded {
                        text: String::new(),
                        format: Format::default(),
                        stamp: None,
                    }),
                };
                tabs.push(RestoredTab {
                    project: project.map(|find| find()),
                    tab,
                    loaded,
                    text,
                    active,
                    whole,
                    shown,
                });
            }
            let sessions = sessions.into_iter().enumerate();
            // What could not be read stays on disk.
            let continues = sessions.filter(|(at, _)| !failed.contains(at));
            Message::Restored(Restored {
                tabs,
                continues: continues.map(|(_, own)| own).collect(),
                errors,
                layout,
                pane,
            })
        });
    }

    pub fn restored(&mut self, found: Restored, tx: &mut Tx) {
        self.sessions.restoring -= 1;
        self.sessions.continues.extend(found.continues);
        if let Some(e) = found.errors.into_iter().next() {
            self.notice = Some(e);
        }
        let mut active = None;
        if let Some(layout) = found.layout.filter(|_| !self.is_split()) {
            self.lay_out(layout, found.pane);
        }
        let panes = self.panes.layout.panes();
        let mut previews = Vec::new();
        for mut own in found.tabs {
            if !own.whole || !panes.contains(&own.tab.pane) {
                own.tab.pane = self.panes.active;
                own.tab.others.clear();
                own.tab.preview = None;
            }
            let preview = own.tab.preview;
            let (is_active, shown) = (own.active, std::mem::take(&mut own.shown));
            let id = self.restore_tab(own, &shown);
            active = active.or(id.filter(|_| is_active));
            if let Some(id) = id {
                shown.into_iter().for_each(|pane| self.show_in(pane, id));
                previews.extend(preview.map(|pane| (id, pane)));
            }
        }
        for (id, pane) in previews {
            if panes.contains(&pane) && self.preview_of(id).is_none() {
                let preview = self.add_preview(id, pane);
                self.show_in(pane, preview);
            }
        }
        // The user may have opened something in the meantime.
        if self.active.is_none()
            && let Some(id) = active.or(self.docs.first().map(|doc| doc.id))
        {
            self.select(id, tx);
        }
        self.settle_panes(0, tx);
    }

    /// Puts a file where it was, now that it is there.
    pub fn put_awaited(&mut self, id: DocId, place: Awaited) {
        if !self.panes.layout.panes().contains(&place.pane) {
            return;
        }
        if let Some(doc) = self.doc_mut(id) {
            doc.pane = place.pane;
        }
        if place.shown {
            self.show_in(place.pane, id);
        }
    }

    fn restore_tab(&mut self, own: RestoredTab, shown: &[usize]) -> Option<DocId> {
        let RestoredTab {
            tab,
            project,
            loaded,
            text,
            active,
            ..
        } = own;
        let is_open = |doc: &&Doc| doc.path.is_some() && doc.path == tab.path;
        let open = self.docs.iter().find(is_open);
        let open = open.map(|doc| (doc.id, doc.dirty));
        if let Some(path) = &tab.path
            && let Some(kind) = viewer::kind(path)
        {
            if open.is_none() && path.exists() {
                let place = Awaited {
                    pane: tab.pane,
                    shown: shown.contains(&tab.pane),
                    active,
                };
                self.sessions.awaited.insert(path.clone(), place);
                self.open_viewer(path.clone(), kind);
            }
            return None;
        }
        let id = match (open, &text) {
            (Some(_), None) => return None,
            (Some((id, false)), Some(_)) => id,
            // Two windows had changed the same file.
            (Some((_, true)), Some(_)) => {
                let empty = Loaded {
                    text: String::new(),
                    format: Format::default(),
                    stamp: None,
                };
                self.add_doc(None, None, empty)
            }
            (None, _) => {
                let loaded = match loaded {
                    Ok(loaded) if loaded.stamp.is_some() || text.is_some() => loaded,
                    Err(_) if text.is_some() => Loaded {
                        text: String::new(),
                        format: Format::default(),
                        stamp: None,
                    },
                    // The file is gone.
                    _ => return None,
                };
                let id = self.add_doc(tab.path.clone(), project, loaded);
                self.load_base(id);
                id
            }
        };
        let is_new = open.is_none();
        let others = tab.others.into_iter().filter(|_| is_new);
        let others: Vec<_> = others.map(|own| (self.take_id(), own)).collect();
        if let Some(doc) = self.doc_mut(id) {
            if let (Some(text), Some(unsaved)) = (text, &tab.unsaved) {
                doc.format = unsaved.format;
                doc.set_text(&text, 0);
                // Saving asks first if the file has changed since.
                if doc.dirty && doc.path.is_some() {
                    doc.stamp = unsaved.stamp;
                }
            }
            let byte = |at: usize| doc.edit.text.floor_char_boundary(at);
            let (anchor, caret) = (byte(tab.anchor), byte(tab.caret));
            doc.show_long_lines();
            doc.edit.set_selection(anchor, caret);
            doc.hide_long_lines();
            doc.set_folds(tab.folds);
            doc.layout.set_scroll_offset(tab.scroll);
            doc.temporary = tab.temporary && !doc.dirty;
            doc.chosen_language = tab.language;
            if is_new {
                doc.pane = tab.pane;
            }
            for (view, other) in others {
                let twin = doc.add_twin(view, other.pane);
                let byte = |at: usize| twin.edit.text.floor_char_boundary(at);
                let (anchor, caret) = (byte(other.anchor), byte(other.caret));
                twin.show_long_lines();
                twin.edit.set_selection(anchor, caret);
                twin.hide_long_lines();
                twin.set_folds(other.folds);
                twin.layout.set_scroll_offset(other.scroll);
            }
        }
        self.update_language(id);
        Some(id)
    }

    /// What is open now, and the documents of the tabs.
    fn session(&self) -> (Session, Vec<&Doc>) {
        // They are counted from 0 on disk.
        let panes = self.panes.layout.panes();
        let number = |pane| panes.iter().position(|own| *own == pane).unwrap_or(0);
        let mut session = Session {
            root: self.local_root().cloned(),
            layout: self.is_split().then(|| self.panes.layout.numbered()),
            shown: vec![None; panes.len()],
            pane: number(self.panes.active),
            ..Session::default()
        };
        let only_unsaved = self.sessions.only_files && self.root.is_none();
        let mut docs = Vec::new();
        for doc in &self.docs {
            let is_file = match &doc.viewer {
                None => true,
                Some(viewer) => matches!(viewer, Viewer::Image { .. } | Viewer::Pdf(_)),
            };
            let kept = doc.dirty || (doc.path.is_some() && !only_unsaved);
            // What a guest sees stays in the room.
            let is_remote = doc.path.as_deref().is_some_and(is_remote);
            if !is_file || !kept || is_remote {
                continue;
            }
            if self.active == Some(doc.id) {
                session.active = Some(docs.len());
            }
            for (pane, own) in panes.iter().zip(&mut session.shown) {
                if self.shown_in(*pane).is_some_and(|own| own.id == doc.id) {
                    *own = Some(docs.len());
                }
            }
            let others = doc.twins.iter().map(|twin| Beside {
                pane: number(twin.pane),
                anchor: twin.edit.anchor,
                caret: twin.edit.focus,
                scroll: twin.layout.scroll_offset(),
                folds: twin.folds.lines().to_vec(),
            });
            session.tabs.push(Tab {
                path: doc.path.clone(),
                anchor: doc.edit.anchor,
                caret: doc.edit.focus,
                scroll: doc.layout.scroll_offset(),
                temporary: doc.temporary,
                folds: doc.folds.lines().to_vec(),
                language: doc.chosen_language.clone(),
                unsaved: None,
                pane: number(doc.pane),
                others: others.collect(),
                preview: self.preview_of(doc.id).map(|own| number(own.pane)),
                other: None,
            });
            docs.push(doc);
        }
        (session, docs)
    }

    /// Writes the session soon, if something has changed.
    pub fn sync_session(&mut self) {
        let own = &self.sessions;
        if own.store.is_none() || own.restoring > 0 || own.busy {
            return;
        }
        let (session, docs) = self.session();
        let unsaved = docs.iter().filter(|doc| doc.dirty);
        let versions = unsaved.clone().map(|doc| (doc.id, version(doc)));
        let same = own.written == (session, versions.collect());
        if same && own.continues.is_empty() {
            return;
        }
        let size: usize = unsaved.map(|doc| doc.edit.text.len()).sum();
        self.sessions.busy = true;
        let delay = if size > LARGE { LARGE_DELAY } else { DELAY };
        self.spawn_after(delay, || Message::SessionDue);
    }

    pub fn write_session(&mut self) {
        let Some(store) = self.sessions.store.clone() else {
            return;
        };
        if self.sessions.restoring > 0 {
            self.sessions.busy = false;
            return;
        }
        let (session, docs) = self.session();
        let mut versions = HashMap::new();
        let mut texts = Vec::new();
        for (tab, doc) in docs.into_iter().enumerate().filter(|(_, doc)| doc.dirty) {
            let known = self.sessions.written.1.get(&doc.id);
            let changed = known.is_none_or(|(revision, _)| *revision != version(doc).0);
            texts.push(Text {
                tab,
                doc: doc.id,
                text: changed.then(|| doc.edit.text.clone()),
                format: doc.format,
                stamp: doc.stamp,
            });
            versions.insert(doc.id, version(doc));
        }
        self.sessions.written = (session.clone(), versions);
        self.sessions.number += 1;
        let number = self.sessions.number;
        let continues = std::mem::take(&mut self.sessions.continues);
        self.spawn(move || {
            let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
            let written = store.write(number, session, texts, continues);
            Message::SessionWritten(written.map_err(|e| e.to_string()))
        });
    }

    pub fn session_written(&mut self, result: Result<(), String>) {
        self.sessions.busy = false;
        if let Err(e) = result {
            // Trying again each second would only repeat this.
            self.sessions.store = None;
            self.notice = Some(format!(
                "Could not keep the open tabs and unsaved text: {e}"
            ));
        }
    }

    /// Writes the session as the window closes. What is not saved by then is not wanted.
    pub fn end_session(&mut self) {
        let Some(store) = self.sessions.store.take() else {
            return;
        };
        if self.sessions.restoring > 0 {
            return;
        }
        let (mut session, docs) = self.session();
        let named: Vec<_> = docs.iter().map(|doc| doc.path.is_some()).collect();
        let only_files = self.sessions.only_files && self.root.is_none();
        let kept = |at: usize| named[at] && !only_files;
        let place = |at: usize| kept(at).then(|| (0..at).filter(|&at| kept(at)).count());
        session.active = session.active.and_then(place);
        for shown in &mut session.shown {
            *shown = shown.and_then(place);
        }
        let mut at = 0..;
        session.tabs.retain(|_| at.next().is_some_and(kept));
        self.sessions.number += 1;
        let continues = std::mem::take(&mut self.sessions.continues);
        let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
        let written = store.write(self.sessions.number, session, Vec::new(), continues);
        if let Err(e) = written {
            eprintln!("kod: could not keep the open tabs: {e}");
        }
    }
}

/// Changes with what saving would write.
fn version(doc: &Doc) -> (u64, Format) {
    (doc.edit.content_revision(), doc.format)
}
