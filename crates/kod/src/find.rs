//! Finding text in the active document.

use std::ops::Range;

use kod_core::search::Query;
use rune::{TextEdit, Tx};

use crate::app::{App, DocId};

#[derive(Default)]
pub struct Find {
    pub open: bool,
    pub query: TextEdit,
    /// Matches in the active document, up to date after [`App::sync_find`].
    pub matches: Vec<Range<usize>>,
    /// What `matches` was computed from.
    source: Option<(DocId, u64, String)>,
}

impl App {
    pub fn open_find(&mut self, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let selected = doc.edit.selected();
        if !selected.is_empty() && !selected.contains('\n') {
            self.find.query = TextEdit::new(selected);
        }
        let end = self.find.query.text.len();
        self.find.query.set_selection(0, end);
        self.find.open = true;
        tx.focus_when_shown("find", false);
    }

    pub fn close_find(&mut self, tx: &mut Tx) {
        self.find.open = false;
        self.focus_editor(tx);
    }

    /// Finds the matches again if the query or the document changed. Returns whether they did.
    pub fn sync_find(&mut self) -> bool {
        let Some(doc) = self.active_doc() else {
            return self.find.source.take().is_some();
        };
        let (id, revision, query) = (doc.id, doc.edit.content_revision(), &self.find.query.text);
        if let Some((old_id, old_revision, old_query)) = &self.find.source
            && (*old_id, *old_revision, old_query) == (id, revision, query)
        {
            return false;
        }
        let matches = Query::new(query)
            .map(|query| query.find_all(&doc.edit.text))
            .unwrap_or_default();
        self.find.source = Some((id, revision, query.clone()));
        self.find.matches = matches;
        true
    }

    /// The index of the match that is selected in the document.
    pub fn current_match(&self) -> Option<usize> {
        let (start, end) = self.active_doc()?.edit.range();
        let index = self
            .find
            .matches
            .binary_search_by_key(&start, |found| found.start)
            .ok()?;
        (self.find.matches[index].end == end).then_some(index)
    }

    /// Shows the first match from the start of the selection on, as the query is typed.
    pub fn find_typed(&mut self, tx: &mut Tx) {
        self.sync_find();
        if let Some(doc) = self.active_doc() {
            self.show_match_from(doc.edit.range().0, tx);
        }
    }

    pub fn step_find(&mut self, forward: bool, tx: &mut Tx) {
        self.sync_find();
        let Some(doc) = self.active_doc() else { return };
        let (start, end) = doc.edit.range();
        if forward {
            self.show_match_from(end, tx);
        } else {
            let before = self
                .find
                .matches
                .iter()
                .rev()
                .find(|found| found.end <= start);
            self.show_match(before.or(self.find.matches.last()).cloned(), tx);
        }
    }

    fn show_match_from(&mut self, from: usize, tx: &mut Tx) {
        let next = self.find.matches.iter().find(|found| found.start >= from);
        self.show_match(next.or(self.find.matches.first()).cloned(), tx);
    }

    fn show_match(&mut self, found: Option<Range<usize>>, tx: &mut Tx) {
        let (Some(found), Some(id)) = (found, self.active) else {
            return;
        };
        if let Some(doc) = self.doc_mut(id) {
            doc.edit.clear_extra_carets();
            doc.edit.set_selection(found.start, found.end);
            self.reveal_caret(tx);
        }
    }
}
