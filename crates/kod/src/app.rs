use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use kod_core::command::Command;
use kod_core::file::{self, Format, LoadError, Loaded, SaveError, Stamp};
use kod_core::search::Matches;
use kod_core::text::toggle_comment;
use kod_core::workspace::{self, Listing};
use kod_lang::{Language, Registry};
use rune::{
    Chord, CloseResponse, FileDialogOptions, Key, KeyEvent, Mods, QuitResponse, TextEdit, Tx, Waker,
};
use rune_kit::code_editor::CodeLayoutHandle;
use rune_kit::shell::{PaneState, TabDragState, TabReorder};
use rune_kit::{FileNode, FileTree, TreeModel};

use crate::find::Find;
use crate::picker::{Picker, PickerKind};

pub type DocId = u64;

/// A place in a file, counted from 0. The columns are bytes.
pub struct Place {
    pub line: usize,
    pub columns: Range<usize>,
}

pub struct Doc {
    pub id: DocId,
    /// `None` until a new file is first saved.
    pub path: Option<PathBuf>,
    pub edit: TextEdit,
    pub language: Option<Language>,
    pub format: Format,
    pub dirty: bool,
    pub layout: CodeLayoutHandle,
    /// The text on disk, as last read or written.
    saved: String,
    stamp: Option<Stamp>,
    saving: bool,
    /// Saving was asked for again while a save was running.
    save_again: bool,
    close_after_save: bool,
}

impl Doc {
    pub fn name(&self) -> String {
        match self.path.as_deref().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => "Untitled".into(),
        }
    }

    pub fn update_dirty(&mut self) {
        self.dirty = self.edit.text != self.saved;
    }
}

/// A question that has to be answered before the user can go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prompt {
    CloseTab(DocId),
    Quit,
    /// The file changed on disk since it was opened.
    Overwrite(DocId),
}

pub enum Message {
    Listed {
        root: PathBuf,
        listing: Listing,
    },
    Loaded {
        path: PathBuf,
        place: Option<Place>,
        result: Result<Loaded, LoadError>,
    },
    Reloaded {
        id: DocId,
        result: Result<Loaded, LoadError>,
    },
    Saved {
        id: DocId,
        path: PathBuf,
        text: String,
        result: Result<Stamp, SaveError>,
    },
    Searched {
        generation: u64,
        result: Matches,
    },
}

pub struct App {
    pub root: Option<PathBuf>,
    pub files: TreeModel<FileNode<()>>,
    /// Every file in the folder, relative to the root.
    pub paths: Vec<String>,
    pub docs: Vec<Doc>,
    pub active: Option<DocId>,
    pub tab_drag: TabDragState,
    pub sidebar: PaneState,
    pub notice: Option<String>,
    pub prompt: Option<Prompt>,
    pub find: Find,
    pub picker: Option<Picker>,
    /// Counts folder searches, so that an outdated one can tell and stop.
    pub search_generation: Arc<AtomicU64>,
    languages: Registry,
    keys: Vec<(Chord, Command)>,
    next_id: DocId,
    /// Quit once every document is saved.
    quitting: bool,
    startup: Vec<PathBuf>,
    waker: Option<Waker>,
    sender: Sender<Message>,
    messages: Receiver<Message>,
}

impl App {
    /// `paths` are the files and folders to open at startup.
    pub fn new(paths: Vec<PathBuf>, language_dir: Option<&Path>) -> Self {
        let mut languages = Registry::builtin();
        let errors = language_dir
            .map(|dir| languages.load_dir(dir))
            .unwrap_or_default();
        let keys = Command::ALL.iter().flat_map(|&command| {
            command
                .keys()
                .iter()
                .map(move |key| match Chord::parse(key) {
                    Ok(chord) => (chord, command),
                    Err(e) => panic!("shortcut {key} of {}: {e:?}", command.id()),
                })
        });
        let (sender, messages) = channel();
        Self {
            root: None,
            files: TreeModel::new(),
            paths: Vec::new(),
            docs: Vec::new(),
            active: None,
            tab_drag: TabDragState::new(),
            sidebar: PaneState::new(240.0).range(160.0, 600.0),
            notice: errors
                .first()
                .map(|e| format!("Could not load a language pack: {e}")),
            prompt: None,
            find: Find::default(),
            picker: None,
            search_generation: Arc::default(),
            languages,
            keys: keys.collect(),
            next_id: 1,
            quitting: false,
            startup: paths,
            waker: None,
            sender,
            messages,
        }
    }

    pub fn start(&mut self, waker: Waker) {
        self.waker = Some(waker);
        for path in std::mem::take(&mut self.startup) {
            if path.is_dir() {
                self.open_folder(path);
            } else {
                self.open_file(path, None);
            }
        }
    }

    pub fn doc(&self, id: DocId) -> Option<&Doc> {
        self.docs.iter().find(|doc| doc.id == id)
    }

    pub fn doc_mut(&mut self, id: DocId) -> Option<&mut Doc> {
        self.docs.iter_mut().find(|doc| doc.id == id)
    }

    pub fn active_doc(&self) -> Option<&Doc> {
        self.doc(self.active?)
    }

    /// Does work off the UI thread and delivers what it returns to [`Self::poll`].
    fn spawn(&mut self, work: impl FnOnce() -> Message + Send + 'static) {
        self.spawn_after(Duration::ZERO, work);
    }

    pub fn spawn_after(
        &mut self,
        delay: Duration,
        work: impl FnOnce() -> Message + Send + 'static,
    ) {
        let sender = self.sender.clone();
        let waker = self.waker.clone();
        let work = move || {
            if sender.send(work()).is_ok()
                && let Some(wake) = waker
            {
                wake();
            }
        };
        let spawned = if delay.is_zero() {
            rune::task::spawn("kod-work", work)
        } else {
            rune::task::spawn_after("kod-work", delay, work)
        };
        if let Err(e) = spawned {
            self.notice = Some(format!("Could not start a background task: {e}"));
        }
    }

    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        while let Ok(message) = self.messages.try_recv() {
            changed = true;
            match message {
                Message::Listed { root, listing } => self.listed(root, listing),
                Message::Loaded {
                    path,
                    place,
                    result,
                } => self.loaded(path, place, result, tx),
                Message::Reloaded { id, result } => self.reloaded(id, result),
                Message::Saved {
                    id,
                    path,
                    text,
                    result,
                } => self.saved(id, path, text, result, tx),
                Message::Searched { generation, result } => self.searched(generation, result),
            }
        }
        self.sync_find() || changed
    }

    pub fn on_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.prompt.is_some() {
            return false;
        }
        let found = self
            .keys
            .iter()
            .find(|(chord, _)| chord.matches_tx(event, tx));
        let command = found.map(|&(_, command)| command);
        if self.picker.is_some() {
            use Command::{GoToFile, GoToLine, SearchFolder, ShowCommands};
            return match command {
                Some(command @ (GoToFile | GoToLine | SearchFolder | ShowCommands)) => {
                    self.run(command, tx);
                    true
                }
                // The others act on what is behind the picker.
                Some(_) => true,
                None => self.picker_key(event, tx),
            };
        }
        if let Some(command) = command {
            self.run(command, tx);
            return true;
        }
        let escape = event.key == Key::Escape && event.mods == Mods::NONE;
        if escape
            && self.find.open
            && self
                .active_doc()
                .is_some_and(|doc| !doc.edit.has_extra_carets())
        {
            self.close_find(tx);
            return true;
        }
        false
    }

    pub fn run(&mut self, command: Command, tx: &mut Tx) {
        match command {
            Command::NewFile => {
                let empty = Loaded {
                    text: String::new(),
                    format: Format::default(),
                    stamp: None,
                };
                let id = self.add_doc(None, empty);
                self.select(id, tx);
            }
            Command::OpenFile => {
                let options = self.dialog("Open File");
                tx.open_file(options, |app: &mut App, answer, _| match answer {
                    Ok(Some(path)) => app.open_file(path, None),
                    Ok(None) => {}
                    Err(e) => app.notice = Some(format!("Could not show the file dialog: {e:?}")),
                });
            }
            Command::OpenFolder => {
                let options = self.dialog("Open Folder");
                tx.open_folder(options, |app: &mut App, answer, _| match answer {
                    Ok(Some(path)) => app.open_folder(path),
                    Ok(None) => {}
                    Err(e) => app.notice = Some(format!("Could not show the file dialog: {e:?}")),
                });
            }
            Command::Save => {
                if let Some(id) = self.active {
                    self.save(id, tx);
                }
            }
            Command::SaveAs => {
                if let Some(id) = self.active {
                    self.save_as(id, tx);
                }
            }
            Command::CloseTab => {
                if let Some(id) = self.active {
                    self.close(id, tx);
                }
            }
            Command::NextTab => self.step_tab(1, tx),
            Command::PreviousTab => self.step_tab(-1, tx),
            Command::Find => self.open_find(tx),
            Command::FindNext => self.step_find(true, tx),
            Command::FindPrevious => self.step_find(false, tx),
            Command::GoToLine => {
                if self.active.is_some() {
                    self.open_picker(PickerKind::Line, tx);
                }
            }
            Command::GoToFile => self.open_picker(PickerKind::Files, tx),
            Command::SearchFolder => self.open_picker(PickerKind::Search, tx),
            Command::ShowCommands => self.open_picker(PickerKind::Commands, tx),
            Command::ToggleComment => self.toggle_comment(),
            Command::ToggleSidebar => self.sidebar.toggle(),
            Command::RefreshFiles => self.refresh_files(),
        }
    }

    fn dialog(&self, title: &str) -> FileDialogOptions {
        FileDialogOptions {
            title: title.into(),
            directory: self.root.clone(),
            ..Default::default()
        }
    }

    pub fn open_folder(&mut self, root: PathBuf) {
        self.files = TreeModel::new();
        self.paths.clear();
        self.root = Some(root);
        self.refresh_files();
    }

    fn refresh_files(&mut self) {
        if let Some(root) = self.root.clone() {
            self.spawn(move || Message::Listed {
                listing: workspace::list(&root),
                root,
            });
        }
    }

    fn listed(&mut self, root: PathBuf, listing: Listing) {
        if self.root.as_ref() != Some(&root) {
            return;
        }
        if listing.truncated {
            self.notice = Some(format!(
                "The folder is too large: showing {} entries",
                listing.entries.len()
            ));
        }
        let entries = listing
            .entries
            .iter()
            .map(|entry| (&entry.path, (!entry.dir).then_some(())));
        let mut files = FileTree::new()
            .compact_folders(false)
            .build_entries(entries);
        for entry in listing.entries.iter().filter(|entry| entry.dir) {
            files.set_expanded(&entry.path, self.files.is_expanded(&entry.path));
        }
        if let Some(cursor) = self.files.cursor()
            && files.contains(cursor)
        {
            files.select(cursor);
        }
        self.files = files;
        let files = listing.entries.into_iter().filter(|entry| !entry.dir);
        self.paths = files.map(|entry| entry.path).collect();
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.kind == PickerKind::Files)
        {
            self.update_picker();
        }
    }

    /// Opens a file of the folder, by its path relative to the root.
    pub fn open_entry(&mut self, id: &str, place: Option<Place>, tx: &mut Tx) {
        let Some(root) = &self.root else { return };
        // One component at a time gives the system's own separators.
        let path: PathBuf = root.iter().chain(Path::new(id).iter()).collect();
        match self
            .docs
            .iter()
            .find(|doc| doc.path.as_ref() == Some(&path))
        {
            Some(doc) => self.show(doc.id, place, tx),
            None => self.open_file(path, place),
        }
    }

    pub fn open_file(&mut self, path: PathBuf, place: Option<Place>) {
        self.spawn(move || Message::Loaded {
            result: file::load(&path),
            path,
            place,
        });
    }

    fn loaded(
        &mut self,
        path: PathBuf,
        place: Option<Place>,
        result: Result<Loaded, LoadError>,
        tx: &mut Tx,
    ) {
        if let Some(doc) = self
            .docs
            .iter()
            .find(|doc| doc.path.as_ref() == Some(&path))
        {
            self.show(doc.id, place, tx);
            return;
        }
        match result {
            Ok(loaded) => {
                let id = self.add_doc(Some(path), loaded);
                self.show(id, place, tx);
            }
            Err(e) => self.notice = Some(format!("Could not open {}: {e}", path.display())),
        }
    }

    fn add_doc(&mut self, path: Option<PathBuf>, loaded: Loaded) -> DocId {
        let id = self.next_id;
        self.next_id += 1;
        let mut edit = TextEdit::new(loaded.text.clone());
        edit.set_caret(0);
        self.docs.push(Doc {
            id,
            language: self.language_for(path.as_deref()),
            path,
            edit,
            format: loaded.format,
            dirty: false,
            layout: CodeLayoutHandle::new(),
            saved: loaded.text,
            stamp: loaded.stamp,
            saving: false,
            save_again: false,
            close_after_save: false,
        });
        id
    }

    fn language_for(&self, path: Option<&Path>) -> Option<Language> {
        self.languages.for_path(path?).cloned()
    }

    fn reload(&mut self, id: DocId) {
        if let Some(path) = self.doc(id).and_then(|doc| doc.path.clone()) {
            self.spawn(move || Message::Reloaded {
                id,
                result: file::load(&path),
            });
        }
    }

    fn reloaded(&mut self, id: DocId, result: Result<Loaded, LoadError>) {
        let Some(doc) = self.doc_mut(id) else { return };
        match result {
            Ok(loaded) => {
                let caret = loaded.text.floor_char_boundary(doc.edit.focus);
                // An edit rather than a new buffer, so undo brings the discarded text back.
                doc.edit.set_selection(0, doc.edit.text.len());
                doc.edit.insert(&loaded.text);
                doc.edit.set_caret(caret);
                doc.saved = loaded.text;
                doc.format = loaded.format;
                doc.stamp = loaded.stamp;
                doc.update_dirty();
            }
            Err(e) => self.notice = Some(format!("Could not reload the file: {e}")),
        }
    }

    pub fn select(&mut self, id: DocId, tx: &mut Tx) {
        let Some(doc) = self.doc(id) else { return };
        let [x, y] = doc.layout.scroll_offset();
        // The path CodeEditor gives its viewport when it draws a scroll bar.
        tx.scroll_to_instant(
            format!("{}/scroll-scroll-area/scroll", editor_key(id)),
            x,
            y,
        );
        self.active = Some(id);
        self.focus_editor(tx);
    }

    /// Selects a document, and `place` in it when given.
    fn show(&mut self, id: DocId, place: Option<Place>, tx: &mut Tx) {
        let Some(Place { line, columns }) = place else {
            return self.select(id, tx);
        };
        let Some(doc) = self.doc_mut(id) else { return };
        let bounds = line_bounds(&doc.edit, line);
        let byte = |column: usize| {
            doc.edit
                .text
                .floor_char_boundary((bounds.start + column).min(bounds.end))
        };
        let (start, end) = (byte(columns.start), byte(columns.end));
        doc.edit.clear_extra_carets();
        doc.edit.set_selection(start, end);
        self.active = Some(id);
        self.focus_editor(tx);
        self.reveal_caret(tx);
    }

    pub fn go_to_line(&mut self, line: usize, column: usize, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let text = &doc.edit.text[line_bounds(&doc.edit, line)];
        let column = text
            .char_indices()
            .nth(column)
            .map_or(text.len(), |(byte, _)| byte);
        self.show(
            doc.id,
            Some(Place {
                line,
                columns: column..column,
            }),
            tx,
        );
    }

    pub fn focus_editor(&self, tx: &mut Tx) {
        if let Some(id) = self.active {
            tx.focus_when_shown(editor_key(id), false);
        }
    }

    /// Scrolls the active document to its caret, unless it is in view.
    pub fn reveal_caret(&self, tx: &mut Tx) {
        if let Some(id) = self.active {
            tx.scroll_center_unless_visible_in_instant(editor_key(id), CARET_KEY);
        }
    }

    fn step_tab(&mut self, step: isize, tx: &mut Tx) {
        let Some(at) = self.docs.iter().position(|doc| Some(doc.id) == self.active) else {
            return;
        };
        let next = (at as isize + step).rem_euclid(self.docs.len() as isize) as usize;
        self.select(self.docs[next].id, tx);
    }

    pub fn reorder_tab(&mut self, reorder: TabReorder) {
        if reorder.from < self.docs.len() && reorder.to < self.docs.len() {
            let doc = self.docs.remove(reorder.from);
            self.docs.insert(reorder.to, doc);
        }
    }

    fn toggle_comment(&mut self) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        let Some(token) = doc
            .language
            .as_ref()
            .and_then(|language| language.comment.clone())
        else {
            return;
        };
        let edit = &mut doc.edit;
        edit.clear_extra_carets();
        let (start, end) = edit.range();
        let first = edit.line_of_byte(start);
        let mut last = edit.line_of_byte(end);
        if last > first && edit.line_range(last).start == end {
            last -= 1;
        }
        let from = edit.line_range(first).start;
        let to = from
            + edit.text[from..edit.line_range(last).end]
                .trim_end_matches(['\n', '\r'])
                .len();
        let block = toggle_comment(&edit.text[from..to], &token);
        let caret_from_end = edit.text.len() - end;
        edit.set_selection(from, to);
        edit.insert(&block);
        if start == end {
            let caret = edit.text.len().saturating_sub(caret_from_end).max(from);
            edit.set_caret(edit.text.floor_char_boundary(caret));
        } else {
            edit.set_selection(from, from + block.len());
        }
        doc.update_dirty();
    }

    pub fn save(&mut self, id: DocId, tx: &mut Tx) {
        let Some(doc) = self.doc(id) else { return };
        match doc.path.clone() {
            Some(path) => self.write(id, path, false),
            None => self.save_as(id, tx),
        }
    }

    fn save_as(&mut self, id: DocId, tx: &mut Tx) {
        let Some(doc) = self.doc(id) else { return };
        let mut options = self.dialog("Save As");
        if let Some(path) = &doc.path {
            options.directory = path.parent().map(Path::to_owned);
            options.file_name = Some(doc.name());
        }
        tx.save_file(options, move |app: &mut App, answer, _| match answer {
            // The dialog has already asked about replacing an existing file.
            Ok(Some(path)) => app.write(id, path, true),
            Ok(None) => app.save_failed(id),
            Err(e) => {
                app.notice = Some(format!("Could not show the file dialog: {e:?}"));
                app.save_failed(id);
            }
        });
    }

    fn write(&mut self, id: DocId, path: PathBuf, force: bool) {
        let Some(doc) = self.doc_mut(id) else { return };
        if doc.saving {
            doc.save_again = true;
            return;
        }
        doc.saving = true;
        let (text, format, stamp) = (doc.edit.text.clone(), doc.format, doc.stamp);
        self.spawn(move || {
            let result = file::save(&path, &text, format, stamp, force);
            Message::Saved {
                id,
                path,
                text,
                result,
            }
        });
    }

    fn save_failed(&mut self, id: DocId) {
        self.quitting = false;
        if let Some(doc) = self.doc_mut(id) {
            doc.saving = false;
            doc.save_again = false;
            doc.close_after_save = false;
        }
    }

    fn saved(
        &mut self,
        id: DocId,
        path: PathBuf,
        text: String,
        result: Result<Stamp, SaveError>,
        tx: &mut Tx,
    ) {
        let stamp = match result {
            Ok(stamp) => stamp,
            Err(e) => {
                self.save_failed(id);
                match e {
                    SaveError::Changed => self.prompt = Some(Prompt::Overwrite(id)),
                    SaveError::Io(e) => {
                        self.notice = Some(format!("Could not save {}: {e}", path.display()))
                    }
                }
                return;
            }
        };
        let language = self.language_for(Some(&path));
        let Some(doc) = self.doc_mut(id) else { return };
        let is_new = doc.stamp.is_none() || doc.path.as_ref() != Some(&path);
        doc.path = Some(path);
        doc.language = language;
        doc.stamp = Some(stamp);
        doc.saved = text;
        doc.saving = false;
        doc.update_dirty();
        let save_again = std::mem::take(&mut doc.save_again) && doc.dirty;
        let close = doc.close_after_save && !doc.dirty;
        if save_again {
            self.save(id, tx);
        } else if close {
            self.remove(id, tx);
        }
        if is_new {
            self.refresh_files();
        }
        if self.quitting {
            self.continue_quit(tx);
        }
    }

    pub fn close(&mut self, id: DocId, tx: &mut Tx) {
        match self.doc_mut(id) {
            Some(doc) if doc.dirty => {
                self.active = Some(id);
                self.prompt = Some(Prompt::CloseTab(id));
            }
            Some(doc) if doc.saving => doc.close_after_save = true,
            Some(_) => self.remove(id, tx),
            None => {}
        }
    }

    fn remove(&mut self, id: DocId, tx: &mut Tx) {
        let Some(at) = self.docs.iter().position(|doc| doc.id == id) else {
            return;
        };
        self.docs.remove(at);
        if self.active == Some(id) {
            self.active = None;
            if let Some(doc) = self.docs.get(at).or(self.docs.last()) {
                self.select(doc.id, tx);
            }
        }
    }

    /// Whether the app can close now. If not, asks what to do with unsaved documents.
    fn can_quit(&mut self) -> bool {
        if self.docs.iter().any(|doc| doc.dirty) {
            self.prompt = Some(Prompt::Quit);
            return false;
        }
        self.quitting = self.docs.iter().any(|doc| doc.saving);
        !self.quitting
    }

    pub fn on_close_request(&mut self) -> CloseResponse {
        if self.can_quit() {
            CloseResponse::Close
        } else {
            CloseResponse::Defer
        }
    }

    pub fn on_quit_request(&mut self) -> QuitResponse {
        if self.can_quit() {
            QuitResponse::Quit
        } else {
            QuitResponse::Defer
        }
    }

    /// Saves unsaved documents one at a time, then quits.
    fn continue_quit(&mut self, tx: &mut Tx) {
        if self.docs.iter().any(|doc| doc.saving) {
            return;
        }
        match self.docs.iter().find(|doc| doc.dirty).map(|doc| doc.id) {
            Some(id) => {
                self.active = Some(id);
                self.save(id, tx);
            }
            None => tx.quit(),
        }
    }

    pub fn dismiss_prompt(&mut self, tx: &mut Tx) {
        if self.prompt.take() == Some(Prompt::Quit) {
            tx.cancel_quit();
        }
    }

    /// The prompt's main answer: save, or overwrite the file on disk.
    pub fn accept_prompt(&mut self, tx: &mut Tx) {
        match self.prompt.take() {
            Some(Prompt::CloseTab(id)) => {
                if let Some(doc) = self.doc_mut(id) {
                    doc.close_after_save = true;
                }
                self.save(id, tx);
            }
            Some(Prompt::Quit) => {
                self.quitting = true;
                self.continue_quit(tx);
            }
            Some(Prompt::Overwrite(id)) => {
                if let Some(path) = self.doc(id).and_then(|doc| doc.path.clone()) {
                    self.write(id, path, true);
                }
            }
            None => {}
        }
    }

    /// The prompt's other answer: lose the changes made here.
    pub fn discard_prompt(&mut self, tx: &mut Tx) {
        match self.prompt.take() {
            Some(Prompt::CloseTab(id)) => self.remove(id, tx),
            Some(Prompt::Quit) => tx.quit(),
            Some(Prompt::Overwrite(id)) => self.reload(id),
            None => {}
        }
    }
}

/// The key of an invisible mark at the caret, to scroll to.
pub const CARET_KEY: &str = "caret-mark";

/// The bytes of a line without its line break. A line past the end gives the last one.
fn line_bounds(edit: &TextEdit, line: usize) -> Range<usize> {
    let range = edit.line_range(line.min(edit.line_of_byte(edit.text.len())));
    let text = &edit.text[range.clone()];
    range.start..range.start + text.trim_end_matches(['\n', '\r']).len()
}

pub fn editor_key(id: DocId) -> String {
    format!("editor-{id}")
}
