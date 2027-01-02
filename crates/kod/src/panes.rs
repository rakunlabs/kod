//! The panes with editors, each with its own tabs. A file can be in several of them. Then its
//! document has a twin for each other pane, which keeps the caret, the folds and the place there.
//! The text and everything about the file belong to the document, which is always the one of the
//! pane that was used last.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use kod_core::command::Command;
use kod_core::layout::{Layout, MAX_PANES, Rect, Side};
use rune::edit::Caret;
use rune::{Cursor, Drag, El, Phase, Tx, col, el};
use rune_kit::Kit;
use rune_kit::shell::{TabDragState, TabReorder};

use crate::app::{App, Doc, DocId};
use crate::view::TAB_BAR_HEIGHT;

/// A tab that is dropped this near to an edge gets a new pane there.
const EDGE: f32 = 0.25;
/// Four make two rows of two.
pub const MAX_ARRANGED: usize = 4;

pub struct Panes {
    pub layout: Layout,
    /// The tab that each pane shows.
    shown: HashMap<usize, DocId>,
    /// The pane that was used last.
    pub active: usize,
    drags: HashMap<usize, TabDragState>,
    /// Where the tab that is being dragged would go.
    target: Option<Target>,
    /// The pane whose tab is dragged beyond its own tabs.
    pub beyond: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Target {
    pane: usize,
    /// For a new pane at that side of it.
    side: Option<Side>,
}

impl Default for Panes {
    fn default() -> Self {
        Self {
            layout: Layout::Pane(0),
            shown: HashMap::new(),
            active: 0,
            drags: HashMap::new(),
            target: None,
            beyond: None,
        }
    }
}

impl Panes {
    pub fn drag(&self, pane: usize) -> TabDragState {
        self.drags.get(&pane).cloned().unwrap_or_default()
    }

    pub fn drag_mut(&mut self, pane: usize) -> &mut TabDragState {
        self.drags.entry(pane).or_default()
    }

    /// Divides a pane. Returns the new one.
    fn split(&mut self, pane: usize, side: Side) -> usize {
        let used = self.layout.panes();
        let new = (0..).find(|own| !used.contains(own)).unwrap_or(0);
        self.layout.split(pane, new, side);
        new
    }

    fn is_full(&self) -> bool {
        self.layout.panes().len() >= MAX_PANES
    }

    /// What is at a point of the window. `area` is where the panes are.
    fn target_at(&self, area: Rect, [x, y]: [f32; 2]) -> Option<Target> {
        let rects = self.layout.rects(area).into_iter();
        let mut rects = rects.filter(|(_, [left, top, width, height])| {
            (*left..left + width).contains(&x) && (*top..top + height).contains(&y)
        });
        let (pane, [left, top, width, height]) = rects.next()?;
        let below = y - top - TAB_BAR_HEIGHT;
        if below < 0.0 || self.is_full() {
            return Some(Target { pane, side: None });
        }
        let (x, y) = ((x - left) / width, below / (height - TAB_BAR_HEIGHT));
        let edges = [
            (x, Side::Left),
            (1.0 - x, Side::Right),
            (y, Side::Up),
            (1.0 - y, Side::Down),
        ];
        let nearest = edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0));
        let side = nearest.filter(|(distance, _)| *distance < EDGE);
        Some(Target {
            pane,
            side: side.map(|(_, side)| side),
        })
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
    /// The document as it is in each pane.
    pub fn views(&self) -> impl Iterator<Item = &Doc> {
        std::iter::once(self).chain(&self.twins)
    }

    /// What a pane shows of the document, if it has a tab there.
    pub fn view_in(&self, pane: usize) -> Option<&Doc> {
        self.views().find(|doc| doc.pane == pane)
    }

    /// Goes on with the caret, folds and place of another pane.
    fn go_on_in(&mut self, pane: usize) {
        use std::mem::swap;
        let mut twins = self.twins.iter_mut();
        let Some(twin) = twins.find(|twin| twin.pane == pane) else {
            return;
        };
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

    /// Takes the document out of a pane, but only if it is in another one too.
    fn leave(&mut self, pane: usize) -> bool {
        if self.twins.is_empty() || self.view_in(pane).is_none() {
            return false;
        }
        if self.pane == pane {
            self.go_on_in(self.twins[0].pane);
        }
        self.twins.retain(|twin| twin.pane != pane);
        true
    }

    /// Adds the document to another pane, at the same place.
    pub fn add_twin(&mut self, view: DocId, pane: usize) -> &mut Doc {
        let mut twin = Doc::empty(self.id, view, pane);
        self.temporary = false;
        twin.edit = self.edit.clone();
        twin.edit.focused = false;
        twin.set_folds(self.folds.lines().to_vec());
        twin.layout.set_scroll_offset(self.layout.scroll_offset());
        self.update_twin(&mut twin);
        self.twins.push(twin);
        let last = self.twins.len() - 1;
        &mut self.twins[last]
    }

    /// Gives the twins the text and what is drawn with it. Returns whether that was something new.
    pub fn update_twins(&mut self) -> bool {
        let mut twins = std::mem::take(&mut self.twins);
        let mut changed = false;
        for twin in &mut twins {
            changed |= self.update_twin(twin);
        }
        self.twins = twins;
        changed
    }

    fn update_twin(&self, twin: &mut Doc) -> bool {
        let mut changed = false;
        // The window takes all for the same field, so it leaves the focus in the one before.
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
        copy!(paints);
        copy!(seen);
        changed |= twin.words.copy_colors(&self.words);
        changed |= twin.hints.copy(&self.hints);
        changed |= twin.runs.copy(&self.runs);
        changed |= twin.symbols.copy(&self.symbols);
        changed |= twin.conflicts.copy(&self.conflicts);
        let revision = |doc: &Doc| doc.columns.as_ref().map(|columns| columns.revision());
        if revision(twin) != revision(self) {
            twin.columns.clone_from(&self.columns);
            changed = true;
        }
        changed
    }
}

impl App {
    pub fn is_split(&self) -> bool {
        self.panes.layout != Layout::Pane(self.panes.active)
    }

    /// The document that a pane shows, as it is there.
    pub fn shown_in(&self, pane: usize) -> Option<&Doc> {
        self.doc(*self.panes.shown.get(&pane)?)?.view_in(pane)
    }

    /// What all panes show.
    pub fn all_shown(&self) -> impl Iterator<Item = &Doc> {
        let panes = self.panes.layout.panes().into_iter();
        panes.filter_map(|pane| self.shown_in(pane))
    }

    /// The tabs of a pane.
    pub fn tabs_in(&self, pane: usize) -> impl DoubleEndedIterator<Item = &Doc> {
        self.docs.iter().filter_map(move |doc| doc.view_in(pane))
    }

    /// The document with a view, or its twin.
    pub fn by_view(&self, view: DocId) -> Option<&Doc> {
        let mut all = self.docs.iter().flat_map(Doc::views);
        all.find(|doc| doc.view == view)
    }

    pub fn by_view_mut(&mut self, view: DocId) -> Option<&mut Doc> {
        let mut docs = self.docs.iter_mut();
        docs.find_map(|doc| {
            if doc.view == view {
                return Some(doc);
            }
            doc.twins.iter_mut().find(|twin| twin.view == view)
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
        if let Some(doc) = self.doc_mut(id) {
            doc.go_on_in(pane);
        }
        // A tab that was covered still believes that it has the focus, and would take it once it is
        // shown again.
        for doc in &mut self.docs {
            doc.edit.focused &= doc.id == id;
            for twin in &mut doc.twins {
                twin.edit.focused = false;
            }
        }
        self.panes.active = pane;
        self.panes.shown.insert(pane, id);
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
        let focused = |doc: &&Doc| doc.viewer.is_none() && doc.edit.focused;
        let view = self.all_shown().find(focused).map(|doc| doc.view);
        if let Some(view) = view {
            self.activate_view(view);
        }
    }

    /// Does work for the documents of the panes that are not active, too.
    pub fn for_other_panes(&mut self, mut work: impl FnMut(&mut Self) -> bool) -> bool {
        let own = self.active;
        let others: HashSet<_> = self.all_shown().map(|doc| doc.id).collect();
        let mut changed = false;
        for other in others.into_iter().filter(|other| Some(*other) != own) {
            self.active = Some(other);
            changed |= work(self);
        }
        self.active = own;
        changed
    }

    /// Shows other tabs where one was closed, and closes panes without tabs. `at` is where the
    /// closed tab was.
    pub fn settle_panes(&mut self, at: usize, tx: &mut Tx) {
        let active = self.active_view();
        for pane in self.panes.layout.panes() {
            if self.tabs_in(pane).next().is_some() || self.sessions.waits_for(pane) {
                continue;
            }
            self.panes.shown.remove(&pane);
            if let Some(next) = self.panes.layout.remove(pane) {
                self.panes.drags.remove(&pane);
                if self.panes.active == pane {
                    self.panes.active = next;
                }
            }
        }
        let panes = self.panes.layout.panes();
        for &pane in &panes {
            if self.shown_in(pane).is_some() {
                continue;
            }
            let mut after = self.docs.iter().skip(at);
            let after = after.find(|doc| doc.view_in(pane).is_some());
            let next = after.or_else(|| self.tabs_in(pane).next_back());
            match next.map(|doc| doc.id) {
                Some(next) => self.panes.shown.insert(pane, next),
                None => self.panes.shown.remove(&pane),
            };
        }
        if self.shown_in(self.panes.active).is_none()
            && let Some(pane) = panes.iter().find(|pane| self.shown_in(**pane).is_some())
        {
            self.panes.active = *pane;
        }
        let pane = self.panes.active;
        match self.shown_in(pane).map(|doc| doc.id) {
            Some(id) => {
                self.activate_in(id, pane);
                if self.active_view() != active {
                    self.select(id, tx);
                }
            }
            None => self.active = None,
        }
    }

    /// Closes the tab of the active pane if the document has one in another pane too. Nothing is
    /// lost then. Returns whether it did that.
    pub fn close_twin(&mut self, id: DocId, tx: &mut Tx) -> bool {
        let pane = self.panes.active;
        let Some(at) = self.docs.iter().position(|doc| doc.id == id) else {
            return false;
        };
        if !self.docs[at].leave(pane) {
            return false;
        }
        if self.panes.shown.get(&pane) == Some(&id) {
            self.panes.shown.remove(&pane);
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
        match (command, self.active) {
            (_, None) => false,
            (Command::SplitRight | Command::SplitDown, Some(id)) => self.can_split(id),
            (Command::MoveTab, Some(id)) => self.can_move_tab(id),
            _ => match command.pane() {
                Some(index) => index < self.panes.layout.panes().len(),
                None => self.is_split(),
            },
        }
    }

    /// Whether the pane of a tab has others. Without them, a new pane for it would change nothing.
    fn has_company(&self, id: DocId) -> bool {
        let pane = self.pane_of(id);
        pane.is_some_and(|pane| self.tabs_in(pane).nth(1).is_some())
    }

    pub fn can_split(&self, id: DocId) -> bool {
        let is_text = self.doc(id).is_some_and(|doc| doc.viewer.is_none());
        !self.panes.is_full() && (is_text || self.has_company(id))
    }

    pub fn can_move_tab(&self, id: DocId) -> bool {
        self.doc(id).is_some() && (self.is_split() || self.has_company(id))
    }

    /// The pane with a tab, which is the active one if the document is in several.
    fn pane_of(&self, id: DocId) -> Option<usize> {
        let doc = self.doc(id)?;
        let own = doc.view_in(self.panes.active).unwrap_or(doc);
        Some(own.pane)
    }

    pub fn run_panes(&mut self, command: Command, tx: &mut Tx) {
        let panes = self.panes.layout.panes();
        if let Some(index) = command.pane() {
            if let Some(&pane) = panes.get(index) {
                self.go_to_pane(pane, tx);
            }
            return;
        }
        let Some(id) = self.active else { return };
        match command {
            Command::SplitRight => self.split(id, Side::Right, tx),
            Command::SplitDown => self.split(id, Side::Down, tx),
            Command::MoveTab => self.move_tab(id, tx),
            Command::JoinPanes => self.join_panes(tx),
            Command::NextPane => self.go_to_pane(self.next_pane(self.panes.active), tx),
            _ => {}
        }
    }

    fn next_pane(&self, pane: usize) -> usize {
        let panes = self.panes.layout.panes();
        let at = panes.iter().position(|own| *own == pane).unwrap_or(0);
        panes[(at + 1) % panes.len()]
    }

    /// Where a tab goes that is to be next to the active one.
    pub fn pane_beside(&mut self) -> usize {
        let pane = self.panes.active;
        if self.is_split() {
            self.next_pane(pane)
        } else {
            self.panes.split(pane, Side::Right)
        }
    }

    /// Shows a tab, and stays in the active one if that is in another pane.
    pub fn show_beside(&mut self, id: DocId, tx: &mut Tx) {
        let (own, pane) = (self.active, self.panes.active);
        let Some(to) = self.doc(id).map(|doc| doc.pane) else {
            return;
        };
        self.activate_in(id, to);
        self.select(id, tx);
        if let Some(own) = own.filter(|_| to != pane) {
            self.activate_in(own, pane);
            self.select(own, tx);
        }
    }

    fn go_to_pane(&mut self, pane: usize, tx: &mut Tx) {
        self.activate_pane(pane);
        self.focus_editor(tx);
    }

    /// Shows a document in a new pane too. What is not text can only be in one, so it moves there.
    pub fn split(&mut self, id: DocId, side: Side, tx: &mut Tx) {
        let Some(pane) = self.pane_of(id).filter(|_| self.can_split(id)) else {
            return;
        };
        let new = self.panes.split(pane, side);
        if self.doc(id).is_some_and(|doc| doc.viewer.is_some()) {
            return self.move_to(id, pane, new, tx);
        }
        let view = self.take_id();
        if let Some(doc) = self.doc_mut(id) {
            doc.go_on_in(pane);
            doc.add_twin(view, new);
        }
        self.activate_in(id, new);
        self.select(id, tx);
    }

    /// Moves a tab to the next pane, or to a new one if there is only one.
    pub fn move_tab(&mut self, id: DocId, tx: &mut Tx) {
        let Some(from) = self.pane_of(id).filter(|_| self.can_move_tab(id)) else {
            return;
        };
        let to = if self.is_split() {
            self.next_pane(from)
        } else {
            self.panes.split(from, Side::Right)
        };
        self.move_to(id, from, to, tx);
    }

    fn move_to(&mut self, id: DocId, from: usize, to: usize, tx: &mut Tx) {
        let Some(at) = self.docs.iter().position(|doc| doc.id == id) else {
            return;
        };
        let doc = &mut self.docs[at];
        doc.temporary = false;
        if doc.view_in(to).is_some() {
            doc.leave(from);
        } else {
            doc.go_on_in(from);
            doc.pane = to;
        }
        if self.panes.shown.get(&from) == Some(&id) {
            self.panes.shown.remove(&from);
        }
        self.activate_in(id, to);
        self.settle_panes(at, tx);
        self.select(id, tx);
    }

    /// Shows documents next to each other, up to [`MAX_ARRANGED`], in place of the splits there are.
    pub fn arrange(&mut self, ids: &[DocId], tx: &mut Tx) {
        self.join_panes(tx);
        let mut panes = vec![0];
        for (index, &id) in ids.iter().enumerate().skip(1) {
            let (from, side) = match index {
                1 => (panes[0], Side::Right),
                2 => (panes[1], Side::Down),
                _ => (panes[0], Side::Down),
            };
            let new = self.panes.split(from, side);
            panes.push(new);
            self.move_to(id, 0, new, tx);
        }
        for &id in ids {
            self.keep_tab(id);
        }
        if let Some(&first) = ids.first() {
            self.select(first, tx);
        }
    }

    fn join_panes(&mut self, tx: &mut Tx) {
        for doc in &mut self.docs {
            // The document has the view that was used last.
            doc.twins.clear();
            doc.pane = 0;
        }
        self.panes = Panes::default();
        if let Some(id) = self.active {
            self.select(id, tx);
        }
    }

    pub fn reorder_tab(&mut self, pane: usize, reorder: TabReorder) {
        let tabs: Vec<_> = self.tabs_in(pane).map(|doc| doc.id).collect();
        let (Some(from), Some(to)) = (tabs.get(reorder.from), tabs.get(reorder.to)) else {
            return;
        };
        self.put_at(*from, *to);
    }

    /// Puts a tab where another one is.
    fn put_at(&mut self, from: DocId, to: DocId) {
        let place = |id| self.docs.iter().position(|doc| doc.id == id);
        if let (Some(from), Some(to)) = (place(from), place(to)) {
            let mut doc = self.docs.remove(from);
            doc.temporary = false;
            self.docs.insert(to, doc);
        }
    }

    /// Where a dragged tab would go. `None` if that changes nothing.
    fn drop_target(&self, id: DocId, from: usize, area: Rect, at: [f32; 2]) -> Option<Target> {
        let target = self.panes.target_at(area, at)?;
        let stays =
            target.pane == from && (target.side.is_none() || self.tabs_in(from).nth(1).is_none());
        (self.doc(id).is_some() && !stays).then_some(target)
    }

    /// Notices when a tab is dragged straight to those of another pane. The strip only looks at how
    /// far it is moved up or down.
    fn drag_beyond(&mut self, area: Rect, [x, _]: [f32; 2]) -> bool {
        let mut dragged = self.panes.drags.iter();
        let dragged = dragged.find(|(_, drag)| drag.dragging().is_some());
        let rects = self.panes.layout.rects(area);
        let beyond = dragged.map(|(pane, _)| *pane).filter(|pane| {
            let mut own = rects.iter().filter(|(own, _)| own == pane);
            own.any(|(_, [left, _, width, _])| !(*left..left + width).contains(&x))
        });
        std::mem::replace(&mut self.panes.beyond, beyond) != beyond
    }

    /// Shows where a tab would go that is dragged out of the tabs of a pane.
    pub fn drag_tab(&mut self, id: DocId, from: usize, area: Rect, at: Option<[f32; 2]>) {
        let target = at.and_then(|at| self.drop_target(id, from, area, at));
        self.panes.target = target;
        for pane in self.panes.layout.panes() {
            let over = target.is_some_and(|own| own.pane == pane && own.side.is_none());
            let top = self.panes.layout.rects(area).into_iter();
            let mut top = top.filter(|(own, _)| *own == pane).map(|(_, rect)| rect[1]);
            let bar = top.next().map_or(0.0, |top| top + TAB_BAR_HEIGHT);
            // Its tabs make room for it.
            let point = at.filter(|[_, y]| over && *y < bar);
            self.panes.drag_mut(pane).set_incoming(point);
        }
    }

    pub fn drop_tab(
        &mut self,
        id: DocId,
        from: usize,
        area: Rect,
        at: Option<[f32; 2]>,
        tx: &mut Tx,
    ) {
        let target = at.and_then(|at| self.drop_target(id, from, area, at));
        let slot = target.and_then(|own| self.panes.drag(own.pane).incoming_slot());
        self.end_drag();
        let Some(Target { pane, side }) = target else {
            return;
        };
        let before = slot.and_then(|slot| self.tabs_in(pane).nth(slot).map(|doc| doc.id));
        let to = match side {
            Some(side) => self.panes.split(pane, side),
            None => pane,
        };
        self.move_to(id, from, to, tx);
        if let Some(before) = before.filter(|before| *before != id) {
            let place = |id| self.docs.iter().position(|doc| doc.id == id);
            let (own, next) = (place(id), place(before));
            if own > next {
                self.put_at(id, before);
            } else if let (Some(own), Some(next)) = (own, next) {
                let doc = self.docs.remove(own);
                self.docs.insert(next - 1, doc);
            }
        }
    }

    /// Forgets where a tab would go once none is dragged. The drag may have been given up.
    pub fn sync_tab_drag(&mut self) {
        let dragging = |drag: &TabDragState| drag.dragging().is_some();
        if !self.panes.drags.values().any(dragging) {
            self.panes.beyond = None;
        }
        if self.panes.target.is_some() && !self.panes.drags.values().any(TabDragState::torn_out) {
            self.end_drag();
        }
    }

    fn end_drag(&mut self) {
        self.panes.target = None;
        for drag in self.panes.drags.values_mut() {
            drag.set_incoming(None);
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

    /// Divides the window as it was at the last start. What is open already goes to `pane`.
    pub fn lay_out(&mut self, layout: Layout, pane: usize) {
        for doc in &mut self.docs {
            doc.pane = pane;
        }
        self.panes = Panes {
            layout,
            active: pane,
            ..Panes::default()
        };
        if let Some(id) = self.active {
            self.panes.shown.insert(pane, id);
        }
    }

    /// Makes a document the one that a pane shows, unless it shows one already.
    pub fn show_in(&mut self, pane: usize, id: DocId) {
        if self.doc(id).is_some_and(|doc| doc.view_in(pane).is_some()) {
            self.panes.shown.entry(pane).or_insert(id);
        }
    }
}

/// The key of what a pane shows under its tabs.
pub fn area_key(pane: usize) -> String {
    numbered("editor-area", pane)
}

pub fn tabs_key(pane: usize) -> String {
    numbered("tabs", pane)
}

fn numbered(name: &str, pane: usize) -> String {
    match pane {
        0 => name.to_owned(),
        _ => format!("{name}-{}", pane + 1),
    }
}

/// All panes with the lines between them. `pane` draws one that is this high.
pub fn view(
    app: &App,
    [x, y, width, height]: Rect,
    k: &Kit,
    mut pane: impl FnMut(usize, f32) -> El,
) -> El {
    let in_window = [x, y, width, height];
    let area = [0.0, 0.0, width, height];
    let layout = &app.panes.layout;
    let rects = layout.rects(area);
    let mark = app.panes.target.and_then(|target| {
        let (_, [x, y, width, height]) = rects.iter().find(|(own, _)| *own == target.pane)?;
        let (top, height) = (y + TAB_BAR_HEIGHT, height - TAB_BAR_HEIGHT);
        let half = [width / 2.0, height / 2.0];
        let [x, y, width, height] = match target.side {
            None => [*x, top, *width, height],
            Some(Side::Left) => [*x, top, half[0], height],
            Some(Side::Right) => [x + half[0], top, half[0], height],
            Some(Side::Up) => [*x, top, *width, half[1]],
            Some(Side::Down) => [*x, top + half[1], *width, half[1]],
        };
        let mark = el().key("panes-target").absolute(x, y);
        Some(mark.size(width, height).fill(k.selection()))
    });
    // They are next to each other, so that dividing one leaves the others as they are.
    let panes = rects.iter().map(|&(index, [x, y, width, height])| {
        col()
            .key(format!("pane-{index}"))
            .absolute(x, y)
            .size(width, height)
            .clip_rounded(0.0)
            .child(pane(index, height))
            .on_press_within(move |app: &mut App, _: &mut Tx| app.activate_pane(index))
    });
    let panes: Vec<_> = panes.collect();
    let lines = layout.lines(area).into_iter().flat_map(|line| {
        let [x, y, width, height] = line.rect;
        let (split, first, length) = (line.split, line.first, line.length);
        let handle = el().key(format!("panes-resize-{split}"));
        let handle = if line.down {
            let handle = handle.absolute(x, y - 3.0).size(width, 7.0);
            handle.cursor(Cursor::ResizeRow)
        } else {
            let handle = handle.absolute(x - 3.0, y).size(7.0, height);
            handle.cursor(Cursor::ResizeColumn)
        };
        let handle = handle
            .on_drag(move |app: &mut App, drag: &mut Drag, _| match drag.phase {
                Phase::Down => drag.data = first,
                Phase::Move if length > 0.0 => {
                    let moved = if line.down { drag.dy } else { drag.dx };
                    let share = (drag.data + moved) / length;
                    app.panes.layout.set_share(split, share);
                }
                Phase::Move | Phase::Up => {}
            })
            .on_double_press(move |app: &mut App, _: &mut Tx| {
                app.panes.layout.set_share(split, 0.5);
            });
        let line = el().key(format!("panes-line-{split}")).absolute(x, y);
        [line.size(width, height).fill(k.c.border_base), handle]
    });
    col()
        .key("panes")
        .on_pointer_move_local(move |app: &mut App, at, tx: &mut Tx| {
            let at = at.pressing.then_some([at.window_x, at.window_y]);
            if !at.is_some_and(|at| app.drag_beyond(in_window, at)) {
                tx.live_only();
            }
        })
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .children(panes)
        .children(lines)
        .children(mark)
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

    #[test]
    fn a_tab_can_be_dropped_at_an_edge() {
        let mut panes = Panes::default();
        panes.split(0, Side::Right);
        let area = [100.0, 0.0, 801.0, 400.0 + TAB_BAR_HEIGHT];
        let at = |x, y| {
            panes
                .target_at(area, [x, y])
                .map(|own| (own.pane, own.side))
        };
        assert_eq!(at(10.0, 10.0), None);
        assert_eq!(at(110.0, 10.0), Some((0, None)));
        assert_eq!(at(110.0, 200.0), Some((0, Some(Side::Left))));
        assert_eq!(at(300.0, 200.0), Some((0, None)));
        assert_eq!(at(700.0, 420.0), Some((1, Some(Side::Down))));
        assert_eq!(at(890.0, 220.0), Some((1, Some(Side::Right))));
    }
}
