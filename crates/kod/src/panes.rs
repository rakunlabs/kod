//! Two editors side by side, each with its own tabs. A file can be in both of them. Then its
//! document has a twin, which keeps the caret, the folds and the place in the other pane. The text
//! and everything about the file belong to the document, which is always the one of the pane that
//! was used last.

use std::ops::Range;

use kod_core::command::Command;
use rune::edit::Caret;
use rune::{Cursor, Drag, El, Phase, Tx, col, el, row};
use rune_kit::Kit;
use rune_kit::shell::{TabDragState, TabReorder};

use crate::app::{App, Doc, DocId};

/// Neither pane gets narrower than this part of the window.
const LEAST: f32 = 0.15;

pub struct Panes {
    /// The tab that each pane shows.
    shown: [Option<DocId>; 2],
    /// The pane that was used last.
    pub active: usize,
    pub drags: [TabDragState; 2],
    /// The part of the width that the left one has.
    pub share: f32,
}

impl Default for Panes {
    fn default() -> Self {
        Self {
            shown: [None; 2],
            active: 0,
            drags: [TabDragState::new(), TabDragState::new()],
            share: 0.5,
        }
    }
}

/// Where a place in `old` is in `new`, if one part of it has changed.
fn follow(old: &str, new: &str) -> impl Fn(usize) -> usize + use<> {
    let same = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b);
    let start = same.count();
    let rest = old.as_bytes()[start..].iter().rev();
    let rest = rest.zip(new.as_bytes()[start..].iter().rev());
    let end = rest.take_while(|(a, b)| a == b).count();
    let changed: Range<usize> = start..old.len() - end;
    let (old_len, new_len) = (old.len(), new.len());
    move |at| {
        if at <= changed.start {
            at
        } else if at >= changed.end {
            at + new_len - old_len
        } else {
            at.min(new_len - end)
        }
    }
}

impl Doc {
    /// What a pane shows of the document, if it has a tab there.
    pub fn view_in(&self, pane: usize) -> Option<&Doc> {
        let twin = self.twin.as_deref();
        [Some(self), twin]
            .into_iter()
            .flatten()
            .find(|doc| doc.pane == pane)
    }

    /// Goes on with the caret, folds and place of the other pane.
    fn swap_views(&mut self) {
        use std::mem::swap;
        let Some(twin) = &mut self.twin else { return };
        swap(&mut self.view, &mut twin.view);
        swap(&mut self.pane, &mut twin.pane);
        swap(&mut self.edit, &mut twin.edit);
        swap(&mut self.layout, &mut twin.layout);
        swap(&mut self.long, &mut twin.long);
        swap(&mut self.folds, &mut twin.folds);
        swap(&mut self.shape, &mut twin.shape);
        swap(&mut self.minimap, &mut twin.minimap);
        swap(&mut self.outline, &mut twin.outline);
        swap(&mut self.preview, &mut twin.preview);
        swap(&mut self.steps, &mut twin.steps);
        self.stops = None;
    }

    /// Adds the document to another pane, at the same place.
    pub fn add_twin(&mut self, view: DocId, pane: usize) {
        let mut twin = Doc::empty(self.id, view, pane);
        self.temporary = false;
        twin.edit = self.edit.clone();
        twin.edit.focused = false;
        twin.set_folds(self.folds.lines().to_vec());
        twin.layout.set_scroll_offset(self.layout.scroll_offset());
        self.twin = Some(Box::new(twin));
        self.update_twin();
    }

    /// Gives the twin the text and what is drawn with it. Returns whether that was something new.
    pub fn update_twin(&mut self) -> bool {
        let Some(mut twin) = self.twin.take() else {
            return false;
        };
        let mut changed = false;
        // The window takes both for the same field, so it leaves the focus in the one before.
        if self.edit.focused && twin.edit.focused {
            twin.edit.focused = false;
            changed = true;
        }
        if twin.edit.content_revision() != self.edit.content_revision() {
            changed = true;
            let follow = follow(&twin.edit.text, &self.edit.text);
            let place = |at| self.edit.text.floor_char_boundary(follow(at));
            let carets = twin.edit.carets().into_iter();
            let mut carets =
                carets.map(|caret| Caret::selection(place(caret.anchor), place(caret.focus)));
            // The history comes along, so that undoing works in both panes.
            let mut edit = self.edit.clone();
            edit.focused = twin.edit.focused;
            if edit.preedit().is_some() {
                edit.cancel_composition();
            }
            edit.clear_concealed();
            if let Some(first) = carets.next() {
                edit.set_carets(first, carets);
            }
            twin.edit = edit;
            twin.move_folds();
            twin.hide_long_lines();
        }
        macro_rules! copy {
            ($($field:ident).+) => {
                if twin.$($field).+ != self.$($field).+ {
                    twin.$($field).+.clone_from(&self.$($field).+);
                    changed = true;
                }
            };
        }
        copy!(path);
        copy!(project);
        copy!(language);
        copy!(chosen_indent);
        copy!(format);
        copy!(dirty);
        copy!(marks);
        copy!(changes);
        changed |= twin.words.copy_colors(&self.words);
        changed |= twin.runs.copy(&self.runs);
        changed |= twin.symbols.copy(&self.symbols);
        changed |= twin.conflicts.copy(&self.conflicts);
        let revision = |doc: &Doc| doc.columns.as_ref().map(|columns| columns.revision());
        if revision(&twin) != revision(self) {
            twin.columns.clone_from(&self.columns);
            changed = true;
        }
        self.twin = Some(twin);
        changed
    }
}

impl App {
    pub fn is_split(&self) -> bool {
        self.docs.iter().any(|doc| doc.view_in(1).is_some())
    }

    /// The document that a pane shows, as it is there.
    pub fn shown_in(&self, pane: usize) -> Option<&Doc> {
        self.doc(self.panes.shown[pane]?)?.view_in(pane)
    }

    /// The tabs of a pane.
    pub fn tabs_in(&self, pane: usize) -> impl DoubleEndedIterator<Item = &Doc> {
        self.docs.iter().filter_map(move |doc| doc.view_in(pane))
    }

    /// The document with a view, or its twin.
    pub fn by_view(&self, view: DocId) -> Option<&Doc> {
        let docs = self.docs.iter();
        let mut all = docs.flat_map(|doc| [Some(doc), doc.twin.as_deref()]);
        all.find_map(|doc| doc.filter(|doc| doc.view == view))
    }

    pub fn by_view_mut(&mut self, view: DocId) -> Option<&mut Doc> {
        let mut docs = self.docs.iter_mut();
        docs.find_map(|doc| {
            if doc.view == view {
                return Some(doc);
            }
            doc.twin.as_deref_mut().filter(|twin| twin.view == view)
        })
    }

    /// Whether it is a document and not a twin.
    pub fn is_main(&self, doc: &Doc) -> bool {
        self.doc(doc.id).is_some_and(|main| main.view == doc.view)
    }

    pub fn active_view(&self) -> Option<DocId> {
        self.active_doc().map(|doc| doc.view)
    }

    /// Makes a document the active one, in the pane that was used last if it has a tab there.
    pub fn activate(&mut self, id: DocId) {
        let last = self.panes.active;
        let Some(doc) = self.doc(id) else { return };
        let here = doc.view_in(last).is_some();
        self.activate_in(id, if here { last } else { doc.pane });
    }

    pub fn activate_pane(&mut self, pane: usize) {
        if self.panes.active != pane
            && let Some(id) = self.shown_in(pane).map(|doc| doc.id)
        {
            self.activate_in(id, pane);
        }
    }

    /// The document has to have a tab in the pane.
    fn activate_in(&mut self, id: DocId, pane: usize) {
        if self.panes.active != pane {
            self.close_card();
            self.lsp.menu = None;
            self.lsp.call = None;
            self.peek = None;
        }
        if let Some(doc) = self.doc_mut(id).filter(|doc| doc.pane != pane) {
            doc.swap_views();
        }
        self.panes.active = pane;
        self.panes.shown[pane] = Some(id);
        self.active = Some(id);
    }

    /// Makes the pane with a view the active one.
    pub fn activate_view(&mut self, view: DocId) {
        if self.active_view() == Some(view) {
            return;
        }
        if let Some((id, pane)) = self.by_view(view).map(|doc| (doc.id, doc.pane)) {
            self.activate_in(id, pane);
        }
    }

    /// Keys are for the pane that has the focus, however it got that.
    pub fn follow_focus(&mut self) {
        if self.active_doc().is_some_and(|doc| doc.edit.focused) {
            return;
        }
        let focused = [0, 1].into_iter().filter_map(|pane| self.shown_in(pane));
        let mut focused = focused.filter(|doc| doc.viewer.is_none() && doc.edit.focused);
        if let Some(view) = focused.next().map(|doc| doc.view) {
            self.activate_view(view);
        }
    }

    /// Does work for the document of the pane that is not active, too.
    pub fn for_other_pane(&mut self, work: impl FnOnce(&mut Self) -> bool) -> bool {
        let other = self.panes.shown[1 - self.panes.active];
        let own = self.active;
        let Some(other) = other.filter(|_| other != own && self.is_split()) else {
            return false;
        };
        self.active = Some(other);
        let changed = work(self);
        self.active = own;
        changed
    }

    /// Shows other tabs where one was closed, and closes a pane without tabs. `at` is where the
    /// closed tab was.
    pub fn settle_panes(&mut self, at: usize, tx: &mut Tx) {
        let active = self.active_view();
        if self.tabs_in(0).next().is_none() {
            for doc in &mut self.docs {
                doc.pane = 0;
            }
            self.panes.shown.swap(0, 1);
            self.panes.active = 0;
        }
        for pane in [0, 1] {
            if self.shown_in(pane).is_some() {
                continue;
            }
            let mut after = self.docs.iter().skip(at);
            let after = after.find(|doc| doc.view_in(pane).is_some());
            let next = after.or_else(|| {
                let mut docs = self.docs.iter().rev();
                docs.find(|doc| doc.view_in(pane).is_some())
            });
            self.panes.shown[pane] = next.map(|doc| doc.id);
        }
        if self.shown_in(self.panes.active).is_none() {
            self.panes.active = 0;
        }
        let pane = self.panes.active;
        match self.panes.shown[pane] {
            Some(id) => {
                self.activate_in(id, pane);
                if self.active_view() != active {
                    self.select(id, tx);
                }
            }
            None => self.active = None,
        }
    }

    /// Closes the tab of the active pane if the document has one in the other pane too. Nothing
    /// is lost then. Returns whether it did that.
    pub fn close_twin(&mut self, id: DocId, tx: &mut Tx) -> bool {
        let pane = self.panes.active;
        let Some(at) = self.docs.iter().position(|doc| doc.id == id) else {
            return false;
        };
        let doc = &mut self.docs[at];
        if doc.twin.is_none() || doc.view_in(pane).is_none() {
            return false;
        }
        if doc.pane == pane {
            doc.swap_views();
        }
        doc.twin = None;
        if self.panes.shown[pane] == Some(id) {
            self.panes.shown[pane] = None;
            self.active = None;
        }
        self.settle_panes(at, tx);
        true
    }

    /// Closes a tab without asking.
    pub fn close_unsaved(&mut self, id: DocId, tx: &mut Tx) {
        if !self.close_twin(id, tx) {
            self.remove(id, tx);
        }
    }

    pub fn can_run_panes(&self, command: Command) -> bool {
        let Some(doc) = self.active_doc() else {
            return false;
        };
        match command {
            Command::OpenBeside => doc.viewer.is_none() || self.can_move_tab(doc.id),
            Command::MoveTab => self.can_move_tab(doc.id),
            _ => self.is_split(),
        }
    }

    /// Moving the only tab of the only pane would change nothing.
    pub fn can_move_tab(&self, id: DocId) -> bool {
        let known = self.doc(id).is_some_and(|doc| doc.twin.is_none());
        known && (self.is_split() || self.docs.len() > 1)
    }

    pub fn run_panes(&mut self, command: Command, tx: &mut Tx) {
        match command {
            Command::LeftPane => self.go_to_pane(0, tx),
            Command::RightPane => self.go_to_pane(1, tx),
            Command::JoinPanes => self.join_panes(tx),
            Command::OpenBeside => {
                if let Some(id) = self.active {
                    self.open_beside(id, tx);
                }
            }
            Command::MoveTab => {
                if let Some(id) = self.active {
                    self.move_tab(id, tx);
                }
            }
            _ => {}
        }
    }

    fn go_to_pane(&mut self, pane: usize, tx: &mut Tx) {
        self.activate_pane(pane);
        self.focus_editor(tx);
    }

    pub fn open_beside(&mut self, id: DocId, tx: &mut Tx) {
        let other = 1 - self.panes.active;
        let view = self.take_id();
        let Some(doc) = self.doc_mut(id) else { return };
        if doc.viewer.is_some() {
            // Only text can be in both.
            return self.move_tab(id, tx);
        }
        if doc.twin.is_none() {
            doc.add_twin(view, other);
        }
        self.activate_in(id, other);
        self.select(id, tx);
    }

    pub fn move_tab(&mut self, id: DocId, tx: &mut Tx) {
        if !self.can_move_tab(id) {
            self.notice = Some("The tab has nowhere to go".into());
            return;
        }
        let at = self.docs.iter().position(|doc| doc.id == id).unwrap_or(0);
        let Some(doc) = self.doc_mut(id) else { return };
        let from = doc.pane;
        doc.pane = 1 - from;
        doc.temporary = false;
        if self.panes.shown[from] == Some(id) {
            self.panes.shown[from] = None;
        }
        self.panes.shown[1 - from] = Some(id);
        self.panes.active = 1 - from;
        self.active = Some(id);
        self.settle_panes(at, tx);
        self.select(id, tx);
    }

    fn join_panes(&mut self, tx: &mut Tx) {
        for doc in &mut self.docs {
            // The document has the view that was used last.
            doc.twin = None;
            doc.pane = 0;
        }
        self.panes.shown = [self.active, None];
        self.panes.active = 0;
        if let Some(id) = self.active {
            self.select(id, tx);
        }
    }

    pub fn reorder_tab(&mut self, pane: usize, reorder: TabReorder) {
        let tabs: Vec<_> = self.tabs_in(pane).map(|doc| doc.id).collect();
        let (Some(from), Some(to)) = (tabs.get(reorder.from), tabs.get(reorder.to)) else {
            return;
        };
        let place = |id| self.docs.iter().position(|doc| doc.id == id);
        if let (Some(from), Some(to)) = (place(*from), place(*to)) {
            let mut doc = self.docs.remove(from);
            doc.temporary = false;
            self.docs.insert(to, doc);
        }
    }

    pub fn step_tab(&mut self, step: isize, tx: &mut Tx) {
        let tabs: Vec<_> = self.tabs_in(self.panes.active).map(|doc| doc.id).collect();
        let Some(at) = tabs.iter().position(|id| Some(*id) == self.active) else {
            return;
        };
        let next = (at as isize + step).rem_euclid(tabs.len() as isize) as usize;
        self.select(tabs[next], tx);
    }

    /// What the panes show, for the next start.
    pub fn shown_tabs(&self) -> [Option<DocId>; 2] {
        self.panes.shown
    }

    pub fn show_tabs(&mut self, shown: [Option<DocId>; 2], pane: usize) {
        self.panes.shown = shown;
        self.panes.active = pane.min(1);
    }
}

/// The key of what a pane shows under its tabs.
pub fn area_key(pane: usize) -> &'static str {
    ["editor-area", "editor-area-2"][pane.min(1)]
}

pub fn tabs_key(pane: usize) -> &'static str {
    ["tabs", "tabs-2"][pane.min(1)]
}

/// Both panes with the line between them. `width` is that of both.
pub fn both(app: &App, [left, right]: [El; 2], width: f32, k: &Kit) -> El {
    let share = app.panes.share.clamp(LEAST, 1.0 - LEAST);
    let first = (width * share).round();
    let pane = |index: usize, content: El| {
        let pane = col().key(format!("pane-{index}")).h_full().min_w(0.0);
        pane.child(content)
            .on_press_within(move |app: &mut App, _: &mut Tx| app.activate_pane(index))
    };
    let handle = el()
        .key("panes-resize")
        .pin(Some(first - 3.0), Some(0.0), None, Some(0.0))
        .w(7.0)
        .cursor(Cursor::ResizeColumn)
        .on_drag(move |app: &mut App, drag: &mut Drag, _| match drag.phase {
            Phase::Down => drag.data = first,
            Phase::Move if width > 0.0 => {
                let share = (drag.data + drag.dx) / width;
                app.panes.share = share.clamp(LEAST, 1.0 - LEAST);
            }
            Phase::Move => {}
            Phase::Up => app.save_state("left_pane", app.panes.share.into()),
        });
    row()
        .key("panes")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(pane(0, left).w(first))
        .child(el().key("panes-line").w(1.0).h_full().fill(k.c.border_base))
        .child(pane(1, right).grow(1.0))
        .child(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_follow_a_change() {
        let after = |old: &str, new: &str| {
            let follow = follow(old, new);
            (0..=old.len()).map(follow).collect::<Vec<_>>()
        };
        assert_eq!(after("abc", "abc"), [0, 1, 2, 3]);
        assert_eq!(after("abc", "aXXbc"), [0, 1, 4, 5]);
        assert_eq!(after("abcd", "ad"), [0, 1, 1, 1, 2]);
        assert_eq!(after("ab", ""), [0, 0, 0]);
        assert_eq!(after("aa", "aaa"), [0, 1, 2]);
    }
}
