//! Connects the modes of Vim and Helix to the active document.

use std::cell::Cell;
use std::ops::Range;

use kod_core::command::Command;
use kod_core::lines::{Change, Selection};
use kod_core::modal::ex::{Ex, SELECTED};
use kod_core::modal::{Ask, Host, Key as ModalKey, Modal, Style};
use kod_core::search::{self, Options, Query};
use rune::{Color, Ime, Key, KeyEvent, TextEdit, TextHighlight, Tx};
use rune_kit::Kit;

use crate::app::{App, CARET_KEY, Doc, DocId};
use crate::picker::{PickerKind, Source};
use crate::viewer;

#[derive(Default)]
pub struct Modes {
    modal: Modal,
    /// The document that the mode is for.
    doc: Option<DocId>,
    /// Keys that came while the clipboard is being read.
    waiting: Option<Vec<ModalKey>>,
    /// The height of the editor, in points.
    pub height: Cell<f32>,
}

/// A search that was started with `/` or `?`.
pub struct Search {
    pub backward: bool,
    /// What was selected before.
    before: Vec<Selection>,
}

impl Modes {
    pub fn set_style(&mut self, style: Style) {
        if self.modal.style() != style {
            self.modal.set_style(style);
        }
    }

    pub fn status(&self) -> Option<(&'static str, String)> {
        self.modal.status()
    }

    /// Whether the text shows cursors on characters instead of carets between them.
    pub fn has_blocks(&self) -> bool {
        !self.modal.types()
    }

    /// The characters under the cursors.
    pub fn blocks(&self, doc: &Doc, char_width: f32, k: &Kit) -> Vec<TextHighlight> {
        if !self.has_blocks() || !doc.edit.focused {
            return Vec::new();
        }
        let text = &doc.edit.text;
        let cursors = self.modal.cursors(text, &doc.selections());
        let blocks = cursors.into_iter().map(|at| {
            let at = text.floor_char_boundary(at);
            match text[at..].chars().next().filter(|char| !char.is_control()) {
                Some(char) => TextHighlight::new(at..at + char.len_utf8(), k.c.text_base)
                    .color(k.c.page)
                    .pad(0.0)
                    .radius(0.0),
                None => TextHighlight::caret(at, k.c.text_base).caret_width(char_width),
            }
        });
        blocks.collect()
    }
}

/// `None` for keys that no mode uses.
fn modal_keys(event: &KeyEvent) -> Option<Vec<ModalKey>> {
    let mods = event.mods;
    let mac = cfg!(target_os = "macos");
    let one = |key| Some(vec![key]);
    let plain = !mods.ctrl && !mods.alt && !mods.cmd;
    match &event.key {
        Key::Command(char) if !mac && !mods.shift && !mods.alt => one(ModalKey::Ctrl(*char)),
        Key::Text(text) if mods.ctrl && !mods.alt => {
            let char = text.chars().next().filter(|_| mac && !mods.cmd)?;
            one(ModalKey::Ctrl(char.to_ascii_lowercase()))
        }
        // With Option, other characters are typed on macOS.
        Key::Text(text) if mods.alt && !mods.ctrl && !mods.cmd && !mac => {
            one(ModalKey::Alt(text.chars().next()?))
        }
        Key::Text(text) => Some(text.chars().map(ModalKey::Char).collect()),
        Key::Escape if plain => one(ModalKey::Escape),
        Key::Enter if plain => one(ModalKey::Enter),
        Key::Backspace if plain => one(ModalKey::Backspace),
        Key::Delete if plain => one(ModalKey::Delete),
        Key::Tab if plain && !mods.shift => one(ModalKey::Tab),
        _ if !plain || mods.shift => None,
        Key::Left => one(ModalKey::Left),
        Key::Right => one(ModalKey::Right),
        Key::Up => one(ModalKey::Up),
        Key::Down => one(ModalKey::Down),
        Key::Home => one(ModalKey::Home),
        Key::End => one(ModalKey::End),
        Key::PageUp => one(ModalKey::PageUp),
        Key::PageDown => one(ModalKey::PageDown),
        _ => None,
    }
}

/// The active document, for the modes.
struct Page<'a> {
    app: &'a mut App,
    tx: &'a mut Tx,
    id: DocId,
    asked: Vec<Ask>,
}

impl Page<'_> {
    fn doc(&mut self) -> Option<&mut Doc> {
        self.app.doc_mut(self.id)
    }
}

impl Host for Page<'_> {
    fn text(&self) -> &str {
        self.app.doc(self.id).map_or("", |doc| &doc.edit.text)
    }

    fn selections(&self) -> Vec<Selection> {
        let doc = self.app.doc(self.id);
        doc.map_or_else(|| vec![Selection::caret(0)], Doc::selections)
    }

    fn select(&mut self, selections: &[Selection]) {
        if let Some(doc) = self.doc() {
            doc.select(selections);
        }
    }

    fn change(&mut self, change: Change) {
        if let Some(doc) = self.doc() {
            doc.change(change);
        }
    }

    fn undo(&mut self) {
        if let Some(doc) = self.doc() {
            doc.undo_command();
        }
    }

    fn redo(&mut self) {
        if let Some(doc) = self.doc() {
            doc.redo_command();
        }
    }

    fn run(&mut self, command: Command) {
        self.app.run(command, self.tx);
    }

    fn copy(&mut self, text: String) {
        self.tx.copy(text);
    }

    fn page(&self) -> usize {
        let line = self.app.config.style.line_height.max(1.0);
        (self.app.modes.height.get() / line) as usize
    }

    fn unfolded(&self, at: usize, down: bool) -> usize {
        let Some(doc) = self.app.doc(self.id) else {
            return at;
        };
        let line = doc.line_at(at);
        let hidden = doc.hidden_lines().into_iter();
        let mut hidden = hidden.filter(|lines| lines.contains(&line));
        match hidden.next() {
            Some(lines) if down && lines.end < doc.line_count() => doc.line(lines.end).start,
            Some(lines) => doc.line(lines.start - 1).start,
            None => at,
        }
    }

    fn ask(&mut self, ask: Ask) {
        self.asked.push(ask);
    }
}

impl Doc {
    /// Undoes a whole command, with what was typed after it.
    fn undo_command(&mut self) {
        let steps = self.undo_steps();
        let command = self.commands.iter().find(|command| command.end == steps);
        let to = command.map_or(steps.saturating_sub(1), |command| command.start);
        for _ in to..steps {
            self.undo_own(true);
        }
        self.changed();
    }

    fn redo_command(&mut self) {
        let steps = self.undo_steps();
        let command = self.commands.iter().find(|command| command.start == steps);
        let to = command.map_or(steps + 1, |command| command.end);
        for _ in steps..to {
            self.undo_own(false);
        }
        self.changed();
    }

    /// Remembers which steps are one command.
    fn keep_command(&mut self, steps: Range<usize>) {
        self.commands.retain(|command| command.end <= steps.start);
        if steps.len() > 1 {
            self.commands.push(steps);
        }
    }
}

impl App {
    fn focused_text(&self) -> Option<DocId> {
        let doc = self.active_doc()?;
        let ready = doc.viewer.is_none() && doc.edit.focused && doc.edit.preedit().is_none();
        ready.then_some(doc.id)
    }

    /// Goes back to normal mode in another document.
    pub fn sync_modes(&mut self) {
        if self.modes.doc != self.active_view() {
            self.modes.doc = self.active_view();
            self.modes.waiting = None;
            self.modes.modal.reset();
        }
    }

    /// Handles a key while the text has the focus.
    pub fn modes_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        self.sync_modes();
        if self.modes.modal.style() == Style::Standard {
            return false;
        }
        let (Some(id), Some(keys)) = (self.focused_text(), modal_keys(event)) else {
            return false;
        };
        let types = self.modes.modal.types();
        let mut done = false;
        for key in keys {
            done |= self.modal_key(id, key, tx);
        }
        // Outside of insert mode, nothing types.
        let would_type = matches!(
            event.key,
            Key::Text(_) | Key::Enter | Key::Tab | Key::Backspace | Key::Delete
        );
        done || (!types && would_type)
    }

    /// Takes what an input method typed as keys, outside of insert mode.
    pub fn modes_ime(&mut self, event: &Ime, tx: &mut Tx) -> bool {
        self.sync_modes();
        if self.modes.modal.types() || self.focused_text().is_none() {
            return false;
        }
        if let (Ime::Commit(text), Some(id)) = (event, self.active) {
            for char in text.chars() {
                self.modal_key(id, ModalKey::Char(char), tx);
            }
        }
        true
    }

    fn modal_key(&mut self, id: DocId, key: ModalKey, tx: &mut Tx) -> bool {
        if let Some(waiting) = &mut self.modes.waiting {
            waiting.push(key);
            return true;
        }
        if self.modes.modal.pastes(key) {
            self.modes.waiting = Some(vec![key]);
            tx.read_clipboard(move |app: &mut App, content, tx| {
                app.modes.modal.set_clipboard(content.text());
                let mut waiting = app.modes.waiting.take().unwrap_or_default().into_iter();
                if let Some(first) = waiting.next() {
                    app.press_modal(id, first, tx);
                }
                for key in waiting {
                    app.modal_key(id, key, tx);
                }
            });
            return true;
        }
        self.press_modal(id, key, tx)
    }

    fn press_modal(&mut self, id: DocId, key: ModalKey, tx: &mut Tx) -> bool {
        if key == ModalKey::Escape {
            self.lsp.menu = None;
            self.lsp.call = None;
        }
        self.close_card();
        self.with_modal(id, tx, |modal, page| modal.key(key, page))
            .unwrap_or_default()
    }

    /// Lets the modes work on a document, and does what they ask for after that.
    fn with_modal<T>(
        &mut self,
        id: DocId,
        tx: &mut Tx,
        work: impl FnOnce(&mut Modal, &mut Page) -> T,
    ) -> Option<T> {
        let doc = self.doc(id)?;
        let (steps, typed) = (doc.undo_steps(), self.modes.modal.types());
        let before = (doc.edit.content_revision(), doc.edit.caret_stamp());
        let mut modal = std::mem::take(&mut self.modes.modal);
        let mut page = Page {
            app: self,
            tx,
            id,
            asked: Vec::new(),
        };
        let result = work(&mut modal, &mut page);
        let asked = page.asked;
        let types = modal.types();
        // A command may have changed the settings.
        if self.modes.modal.style() == Style::Standard {
            self.modes.modal = modal;
        }
        if let Some(doc) = self.doc_mut(id) {
            let now = doc.undo_steps();
            if !typed {
                doc.command_start = steps;
            }
            if !types && now > doc.command_start {
                doc.keep_command(doc.command_start..now);
                doc.command_start = now;
            }
            if before != (doc.edit.content_revision(), doc.edit.caret_stamp()) {
                doc.stops = None;
                tx.scroll_into_view_in(self.editor_key(id), CARET_KEY);
            }
        }
        for ask in asked {
            self.modes_ask(id, ask, tx);
        }
        Some(result)
    }

    fn modes_ask(&mut self, id: DocId, ask: Ask, tx: &mut Tx) {
        match ask {
            Ask::Command { selected } => {
                let query = if selected { SELECTED } else { "" };
                self.open_picker_with(PickerKind::Ex, Source::None, query, tx);
                if let Some(picker) = &mut self.picker {
                    picker.query.set_caret(query.len());
                }
            }
            Ask::Pattern { split } => {
                self.open_picker_with(PickerKind::Pattern { split }, Source::None, "", tx);
            }
            Ask::Search { backward } => {
                let Some(doc) = self.doc(id) else { return };
                let before = doc.selections();
                self.find.search = Some(Search { backward, before });
                self.find.query = TextEdit::new("");
                self.find.replacing = false;
                self.find.options = Options {
                    regex: true,
                    ..Options::default()
                };
                self.show_find(tx);
            }
            Ask::Next { backward, count } => {
                self.go_to_next(id, self.find.backward != backward, count, tx);
            }
            Ask::Word { text, backward } => {
                let is_word = |char: char| char.is_alphanumeric() || char == '_';
                let edge = |at: bool| if at { r"\b" } else { "" };
                let (start, end) = (text.starts_with(is_word), text.ends_with(is_word));
                let pattern = search::escape(&text);
                let pattern = format!("{}{pattern}{}", edge(start), edge(end));
                self.find.query = TextEdit::new(pattern);
                self.find.options = Options {
                    case: true,
                    regex: true,
                    word: false,
                };
                self.find.backward = backward;
                self.go_to_next(id, backward, 1, tx);
            }
            Ask::Hover => {
                if let Some(doc) = self.doc(id) {
                    let at = self.modes.modal.cursors(&doc.edit.text, &doc.selections())[0];
                    self.hover_at(id, at);
                }
            }
            Ask::CloseWithoutSaving => self.close_unsaved(id, tx),
            Ask::SaveAndClose => self.save_and_close(id, tx),
        }
    }

    fn go_to_next(&mut self, id: DocId, backward: bool, count: usize, tx: &mut Tx) {
        self.sync_find();
        let Some(doc) = self.doc(id) else { return };
        let mut at = self.modes.modal.cursors(&doc.edit.text, &doc.selections())[0];
        let matches = &self.find.matches;
        let mut found = None;
        for _ in 0..count.min(matches.len().max(1)) {
            let next = if backward {
                let before = matches.iter().rev().find(|found| found.start < at);
                before.or(matches.last())
            } else {
                let after = matches.iter().find(|found| found.start > at);
                after.or(matches.first())
            };
            let Some(next) = next else {
                self.notice = Some(format!("{} is not in the file", self.find.query.text));
                return;
            };
            at = next.start;
            found = Some(next.clone());
        }
        if let Some(found) = found {
            self.with_modal(id, tx, |modal, page| modal.go_to_match(found, page));
        }
    }

    /// Ends a search that was started with `/`. `go` is whether it goes to the match.
    pub fn end_search(&mut self, go: bool, tx: &mut Tx) {
        let Some(search) = self.find.search.take() else {
            return;
        };
        self.find.open = false;
        let Some(id) = self.active else { return };
        if let Some(doc) = self.doc_mut(id) {
            doc.select(&search.before);
        }
        self.focus_editor(tx);
        if go && !self.find.query.text.is_empty() {
            self.find.backward = search.backward;
            // Case only matters when there is an upper case letter.
            let query = &self.find.query.text;
            self.find.options.case = query.chars().any(char::is_uppercase);
            self.go_to_next(id, search.backward, 1, tx);
        }
    }

    pub fn select_pattern(&mut self, pattern: &str, split: bool, tx: &mut Tx) {
        let options = Options {
            regex: true,
            case: pattern.chars().any(char::is_uppercase),
            ..Options::default()
        };
        let Some(id) = self.active else { return };
        let Some(doc) = self.doc(id) else { return };
        match Query::new(pattern, options) {
            Ok(Some(query)) => {
                let matches = query.find_all(&doc.edit.text);
                self.with_modal(id, tx, |modal, page| {
                    modal.select_matches(&matches, split, page);
                });
            }
            Ok(None) => {}
            Err(_) => self.notice = Some("Not a valid pattern".into()),
        }
    }

    pub fn run_ex(&mut self, command: Ex, tx: &mut Tx) {
        let Some(id) = self.active else { return };
        match command {
            Ex::Write => self.save(id, tx),
            Ex::WriteAll => {
                let unsaved = self
                    .docs
                    .iter()
                    .filter(|doc| doc.dirty && doc.path.is_some());
                for id in unsaved.map(|doc| doc.id).collect::<Vec<_>>() {
                    self.save(id, tx);
                }
            }
            Ex::Close { force: false } => self.close(id, tx),
            Ex::Close { force: true } => self.close_unsaved(id, tx),
            Ex::Quit { force: false } => tx.request_quit(),
            Ex::Quit { force: true } => tx.quit(),
            Ex::WriteClose => self.save_and_close(id, tx),
            Ex::WriteQuit => self.save_and_quit(tx),
            Ex::Line(line) => self.go_to_line(line.saturating_sub(1), 0, tx),
            Ex::Open(path) => {
                let own = self.doc(id).and_then(|doc| doc.path.as_ref()?.parent());
                let folder = self.root.as_deref().or(own).unwrap_or(".".as_ref());
                let path = viewer::clean(&folder.join(path));
                self.open_file(path, None);
            }
            Ex::Format => self.format(),
            Ex::NextTab => self.run(Command::NextTab, tx),
            Ex::PreviousTab => self.run(Command::PreviousTab, tx),
            Ex::Substitute(command) => {
                let Some(doc) = self.doc_mut(id) else { return };
                let (start, end) = doc.edit.range();
                match command.change(&doc.edit.text, doc.edit.focus, start..end) {
                    Ok(Some(change)) => {
                        doc.change(change);
                        self.modes.modal.reset();
                        self.reveal_caret(tx);
                    }
                    Ok(None) => self.notice = Some("Nothing to replace".into()),
                    Err(_) => self.notice = Some("Not a valid pattern".into()),
                }
            }
        }
    }
}

/// The color of the caret that is not shown.
pub const HIDDEN: Color = Color::TRANSPARENT;
