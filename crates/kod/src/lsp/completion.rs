//! What helps while typing: completions, the places a completion leaves to fill in, and the
//! parameters of a call.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use kod_core::search;
use kod_lang::IndentStyle;
use kod_lsp::{Completion, Encoding, Resolved, Signature, Snippet};
use rune::{Key, KeyEvent, Mods};
use serde_json::Value;

use super::{Purpose, Server, ServerId, apply_edits, bytes_of, is_word, is_word_char, word_start};
use crate::app::{App, Doc, DocId};

const MAX_COMPLETIONS: usize = 200;

pub struct Menu {
    pub doc: DocId,
    /// Where the word being completed starts.
    pub start: usize,
    pub items: Rc<[Completion]>,
    /// Indices of the items that match the word.
    pub shown: Rc<[usize]>,
    pub active: usize,
    server: ServerId,
    incomplete: bool,
    /// Moving the caret away from here closes the menu.
    caret: usize,
    /// What the server told about single items, by their index.
    resolved: HashMap<usize, Resolved>,
    /// The item the server was last asked about.
    asked: Option<usize>,
}

impl Menu {
    #[cfg(all(test, unix))]
    pub fn forget_resolved(&mut self) {
        self.resolved.clear();
    }

    pub fn active_item(&self) -> Option<(&Completion, &Resolved)> {
        let index = *self.shown.get(self.active)?;
        let item = &self.items[index];
        Some((item, self.resolved.get(&index).unwrap_or(&item.more)))
    }
}

/// The parameters of the call at the caret.
pub struct Call {
    pub doc: DocId,
    /// Where the card is shown.
    pub at: usize,
    pub signature: Option<Signature>,
    /// The caret when the server was last asked.
    caret: usize,
}

/// The places to fill in after accepting a completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stops {
    places: Vec<Range<usize>>,
    active: usize,
}

impl Stops {
    /// The places that are still to be visited.
    pub fn left(&self) -> &[Range<usize>] {
        &self.places[self.active..]
    }

    fn holds(&self, caret: usize) -> bool {
        let active = &self.places[self.active];
        (active.start..=active.end).contains(&caret)
    }

    /// Follows an edit at the caret that made the text `grown` longer. Returns whether it was in
    /// the active place.
    pub fn typed(&mut self, grown: isize, caret: usize) -> bool {
        let old = self.places[self.active].clone();
        let Some(end) = old.end.checked_add_signed(grown) else {
            return false;
        };
        if end < old.start || !(old.start..=end).contains(&caret) {
            return false;
        }
        self.replaced(old.clone(), end - old.start);
        true
    }

    /// Follows a change of the text in `range` to one of the length `len`.
    pub fn replaced(&mut self, range: Range<usize>, len: usize) {
        let moved = |at: usize| at - range.len() + len;
        let mut active = self.active;
        let mut index = 0;
        self.places.retain_mut(|place| {
            let is_active = index == self.active;
            index += 1;
            let around = place.start <= range.start && range.end <= place.end;
            if around && (is_active || place.start < place.end) {
                place.end = moved(place.end);
            } else if range.end <= place.start {
                *place = moved(place.start)..moved(place.end);
            } else if range.start < place.end {
                // The place is gone with the text it was in.
                active -= usize::from(index <= self.active);
                return is_active;
            }
            true
        });
        self.active = active;
    }
}

impl App {
    /// Called after the user edits a document.
    pub fn edited(&mut self, id: DocId) {
        self.close_card();
        self.peek = None;
        let Some(doc) = self.doc_mut(id) else { return };
        let grown = doc.changed();
        let typed = typed_char(doc, grown);
        let caret = doc.edit.focus;
        let start = word_start(&doc.edit.text, caret);

        let asks_for = |server: &Server, signature: bool| {
            let Some(typed) = typed.filter(|_| server.serves(id)) else {
                return false;
            };
            let triggers = server.capabilities().map(|c| match signature {
                true => &c.signature_triggers,
                false => &c.triggers,
            });
            triggers.is_some_and(|list| list.iter().any(|t| t.chars().eq([typed])))
        };
        let servers = &self.lsp.servers;
        let for_call = servers.iter().any(|server| asks_for(server, true));
        let for_word = servers.iter().any(|server| asks_for(server, false));
        if for_call {
            self.show_call();
        }
        match &self.lsp.menu {
            // The word goes on or gets shorter.
            Some(menu) if menu.doc == id && menu.start == start && caret > start => {
                if menu.incomplete {
                    self.complete();
                } else {
                    self.filter_menu();
                }
                return;
            }
            _ => self.lsp.menu = None,
        }
        if typed.is_some_and(|c| is_word_char(c) && !c.is_numeric()) || for_word {
            self.complete();
        }
    }

    /// Asks for completions at the caret.
    pub fn complete(&mut self) {
        let Some(doc) = self.active_doc() else { return };
        let (id, caret) = (doc.id, doc.edit.focus);
        let start = word_start(&doc.edit.text, caret);
        self.ask_at(
            id,
            caret,
            "textDocument/completion",
            |c| c.completion,
            Purpose::Complete { start },
        );
    }

    pub(super) fn completions_came(
        &mut self,
        server: ServerId,
        id: DocId,
        start: usize,
        result: &Value,
    ) {
        let list = kod_lsp::completions(result);
        let Some(doc) = self.active_doc().filter(|doc| doc.id == id) else {
            return;
        };
        if !is_word(doc.edit.text.get(start..doc.edit.focus)) {
            return;
        }
        self.lsp.menu = Some(Menu {
            doc: id,
            start,
            items: list.items.into(),
            shown: Rc::new([]),
            active: 0,
            server,
            incomplete: list.incomplete,
            caret: 0,
            resolved: HashMap::new(),
            asked: None,
        });
        self.filter_menu();
    }

    fn filter_menu(&mut self) {
        let Some(mut menu) = self.lsp.menu.take() else {
            return;
        };
        let Some(doc) = self.doc(menu.doc) else {
            return;
        };
        menu.caret = doc.edit.focus;
        let word = doc
            .edit
            .text
            .get(menu.start..menu.caret)
            .unwrap_or_default();
        let filters: Vec<_> = menu.items.iter().map(|item| item.filter.as_str()).collect();
        menu.shown = search::complete(&filters, word, MAX_COMPLETIONS).into();
        menu.active = 0;
        if !menu.shown.is_empty() {
            self.lsp.menu = Some(menu);
        }
    }

    /// Follows the caret: closes what it has left, and asks about where it is. Returns whether
    /// something changed.
    pub fn sync_typing(&mut self) -> bool {
        let caret = self.active_doc().map(|doc| (doc.id, doc.edit.focus));
        let mut changed = false;
        if let Some(menu) = &self.lsp.menu
            && caret != Some((menu.doc, menu.caret))
        {
            self.lsp.menu = None;
            changed = true;
        }
        for doc in &mut self.docs {
            let edit = &doc.edit;
            let left = |stops: &Stops| !stops.holds(edit.focus) || edit.has_extra_carets();
            if doc.stops.as_ref().is_some_and(left) {
                doc.stops = None;
                changed = true;
            }
        }
        if let Some(call) = &self.lsp.call {
            if caret.map(|(id, _)| id) != Some(call.doc) {
                self.lsp.call = None;
                changed = true;
            } else if caret.map(|(_, at)| at) != Some(call.caret) {
                self.show_call();
            }
        }
        self.resolve_active();
        changed
    }

    /// Asks for the rest of the item that is pointed at in the menu.
    fn resolve_active(&mut self) {
        let Some(menu) = &mut self.lsp.menu else {
            return;
        };
        let Some(&index) = menu.shown.get(menu.active) else {
            return;
        };
        if menu.asked == Some(index) || menu.resolved.contains_key(&index) {
            return;
        }
        menu.asked = Some(index);
        let (doc, server, items) = (menu.doc, menu.server, Rc::clone(&menu.items));
        let item = items[index].raw.clone();
        self.ask(
            doc,
            "completionItem/resolve",
            |s| s.id == server && s.capabilities().is_some_and(|c| c.resolve),
            Purpose::Resolve { items, index },
            |_, _| item,
        );
    }

    pub(super) fn item_resolved(&mut self, items: &Rc<[Completion]>, index: usize, item: &Value) {
        if let Some(menu) = &mut self.lsp.menu
            && Rc::ptr_eq(&menu.items, items)
        {
            menu.resolved.insert(index, kod_lsp::resolved(item));
        }
    }

    /// Handles the keys for the menu, the places to fill in and the parameters.
    pub fn typing_key(&mut self, event: &KeyEvent) -> bool {
        if !self.active_doc().is_some_and(|doc| doc.edit.focused) {
            return false;
        }
        self.menu_key(event) || self.stops_key(event) || self.close_call(event)
    }

    fn menu_key(&mut self, event: &KeyEvent) -> bool {
        let Some(menu) = self.lsp.menu.as_mut().filter(|_| event.mods == Mods::NONE) else {
            return false;
        };
        let count = menu.shown.len();
        match event.key {
            Key::Down => menu.active = (menu.active + 1) % count,
            Key::Up => menu.active = (menu.active + count - 1) % count,
            Key::Escape => self.lsp.menu = None,
            Key::Enter | Key::Tab => {
                let active = menu.active;
                self.accept_completion(active);
            }
            _ => return false,
        }
        true
    }

    fn stops_key(&mut self, event: &KeyEvent) -> bool {
        if self.find.open {
            return false;
        }
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return false;
        };
        let Some(stops) = &mut doc.stops else {
            return false;
        };
        match (&event.key, event.mods) {
            (Key::Escape, Mods::NONE) => {
                doc.stops = None;
                return true;
            }
            (Key::Tab, Mods::NONE) => stops.active += 1,
            (Key::Tab, Mods::SHIFT) => stops.active = stops.active.saturating_sub(1),
            _ => return false,
        }
        doc.select_stop();
        true
    }

    fn close_call(&mut self, event: &KeyEvent) -> bool {
        let escape = event.key == Key::Escape && event.mods == Mods::NONE;
        escape && self.lsp.call.take().is_some_and(|c| c.signature.is_some())
    }

    pub fn accept_completion(&mut self, index: usize) {
        let Some(menu) = self.lsp.menu.take() else {
            return;
        };
        let Some(&index) = menu.shown.get(index) else {
            return;
        };
        let item = menu.items[index].clone();
        let resolved = menu.resolved.get(&index);
        let more = resolved.unwrap_or(&item.more).clone();
        let server = self.lsp.server(menu.server);
        let encoding = server.map(Server::encoding).unwrap_or_default();
        let Some(doc) = self.doc_mut(menu.doc) else {
            return;
        };
        let text = &doc.edit.text;
        let caret = doc.edit.focus;
        let start = item
            .replace
            .map_or(menu.start, |range| range.start.to_byte(text, encoding))
            .min(caret);
        let mut insert = item.insert;
        if insert.contains('\n') && !item.as_is {
            insert = doc.indented(&insert, start);
        }
        let snippet = if item.snippet {
            Snippet::parse(&insert)
        } else {
            Snippet::plain(insert)
        };
        let before = text[..start].to_owned();
        // Only the word has changed since the server answered, so its other places still hold.
        let extra = bytes_of(more.extra, text, encoding);
        // The answer would have the same changes again.
        let is_whole = resolved.is_some() || !extra.is_empty();
        doc.insert_snippet(start..caret, snippet, extra);
        if !is_whole {
            // An import may still follow.
            let server = menu.server;
            self.ask(
                menu.doc,
                "completionItem/resolve",
                |s| s.id == server && s.capabilities().is_some_and(|c| c.resolve),
                Purpose::Finish { before },
                |_, _| item.raw,
            );
        }
        if item.snippet {
            self.show_call();
        }
    }

    /// Makes the changes elsewhere that belong to a completion which is already in the text.
    pub(super) fn finish_completion(
        &mut self,
        id: DocId,
        before: &str,
        item: &Value,
        encoding: Encoding,
    ) {
        let Some(doc) = self.doc_mut(id) else { return };
        // The places are only right while the text up to the completion is the same.
        if !doc.edit.text.starts_with(before) {
            return;
        }
        let extra = bytes_of(kod_lsp::resolved(item).extra, &doc.edit.text, encoding);
        if !extra.is_empty() && extra.iter().all(|(range, _)| range.end <= before.len()) {
            doc.apply(extra);
        }
    }

    /// Asks for the parameters of the call at the caret.
    pub fn show_call(&mut self) -> bool {
        let Some(doc) = self.active_doc() else {
            return false;
        };
        let (id, caret) = (doc.id, doc.edit.focus);
        let asked = self.ask_at(
            id,
            caret,
            "textDocument/signatureHelp",
            |c| c.signature,
            Purpose::Signature,
        );
        if !asked {
            self.lsp.call = None;
            return false;
        }
        let call = self.lsp.call.get_or_insert(Call {
            doc: id,
            at: caret,
            signature: None,
            caret,
        });
        call.caret = caret;
        true
    }

    pub(super) fn signature_came(&mut self, id: DocId, result: &Value) {
        let Some(signature) = kod_lsp::signature(result) else {
            self.lsp.call = None;
            return;
        };
        let Some(call) = self.lsp.call.as_mut().filter(|call| call.doc == id) else {
            return;
        };
        let doc = self.docs.iter().find(|doc| doc.id == id);
        // The card stays where it is while the caret moves on in the same line.
        let same_line = doc.is_some_and(|doc| {
            let between = doc.edit.text.get(call.at..call.caret);
            between.is_some_and(|text| !text.contains('\n'))
        });
        if call.signature.is_none() || !same_line {
            call.at = call.caret;
        }
        call.signature = Some(signature);
    }
}

impl Doc {
    /// Makes `edits`, which must not overlap, as one undo step.
    pub fn apply(&mut self, edits: Vec<(Range<usize>, String)>) {
        // The places to fill in follow each edit, not just the difference in length.
        let mut stops = self.stops.take();
        if let Some(stops) = &mut stops {
            let mut sorted: Vec<_> = edits.iter().map(|(r, text)| (r, text.len())).collect();
            sorted.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
            for (range, len) in sorted {
                stops.replaced(range.clone(), len);
            }
        }
        apply_edits(&mut self.edit, edits);
        self.changed();
        self.stops = stops;
    }

    fn insert_snippet(
        &mut self,
        word: Range<usize>,
        snippet: Snippet,
        extra: Vec<(Range<usize>, String)>,
    ) {
        let mut start = word.start;
        for (range, text) in extra.iter().filter(|(range, _)| range.end <= word.start) {
            start = start - range.len() + text.len();
        }
        let mut edits = vec![(word, snippet.text)];
        edits.extend(extra);
        self.apply(edits);
        let places = snippet.stops.into_iter();
        let places: Vec<_> = places.map(|p| start + p.start..start + p.end).collect();
        if let [only] = &places[..] {
            self.edit.set_selection(only.start, only.end);
            return;
        }
        match &mut self.stops {
            // The new places come before the ones that are left.
            Some(stops) if stops.holds(start) => {
                stops.places.splice(stops.active..=stops.active, places);
            }
            _ => self.stops = Some(Stops { places, active: 0 }),
        }
        self.select_stop();
    }

    fn select_stop(&mut self) {
        let Some(stops) = &self.stops else { return };
        if let Some(place) = stops.places.get(stops.active).cloned() {
            let last = stops.active + 1 == stops.places.len();
            self.edit.clear_extra_carets();
            self.edit.set_selection(place.start, place.end);
            if !last {
                return;
            }
        }
        self.stops = None;
    }

    /// Gives the lines after the first the indentation of the line at `byte`.
    fn indented(&self, insert: &str, byte: usize) -> String {
        let line = self.edit.line_range(self.edit.line_of_byte(byte)).start;
        let before = &self.edit.text[line..byte];
        let around = &before[..before.len() - before.trim_start().len()];
        let indent = self.indent();
        let step = match indent.style {
            IndentStyle::Space => " ".repeat(indent.width.into()),
            IndentStyle::Tab => "\t".into(),
        };
        let mut lines = insert.split('\n');
        let mut result = lines.next().unwrap_or_default().to_owned();
        for line in lines {
            let rest = line.trim_start_matches('\t');
            result.push('\n');
            result.push_str(around);
            result.push_str(&step.repeat(line.len() - rest.len()));
            result.push_str(rest);
        }
        result
    }
}

/// The character that was just typed, if an edit was that.
fn typed_char(doc: &Doc, grown: isize) -> Option<char> {
    if doc.edit.has_extra_carets() {
        return None;
    }
    let (before, after) = doc.edit.text.split_at(doc.edit.focus);
    let typed = before.chars().next_back()?;
    let len = typed.len_utf8() as isize;
    let pairs = ["()", "[]", "{}", "<>", "\"\"", "''", "``"];
    let paired = || {
        let closer = after.chars().next();
        closer.is_some_and(|c| pairs.contains(&format!("{typed}{c}").as_str()))
    };
    // The first letter in place of the text that was there to fill in.
    let filled = || {
        let place = doc.stops.as_ref().map(|stops| &stops.left()[0]);
        grown < 0 && place.is_some_and(|place| place.len() == typed.len_utf8())
    };
    (grown == len || (grown == len + 1 && paired()) || filled()).then_some(typed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(places: &[Range<usize>], active: usize) -> Stops {
        Stops {
            places: places.to_vec(),
            active,
        }
    }

    #[test]
    fn places_follow_what_is_typed() {
        // f(aa, bb)
        let mut found = stops(&[2..4, 6..8, 9..9], 0);
        assert!(found.typed(-1, 3));
        assert_eq!(found, stops(&[2..3, 5..7, 8..8], 0));
        assert!(found.typed(2, 5));
        assert_eq!(found, stops(&[2..5, 7..9, 10..10], 0));
        assert!(!found.typed(1, 8), "typed somewhere else");
    }

    #[test]
    fn places_follow_changes_elsewhere() {
        let mut found = stops(&[2..2, 4..4, 5..5], 1);
        found.replaced(0..0, 3);
        assert_eq!(found, stops(&[5..5, 7..7, 8..8], 1));
        found.replaced(7..7, 2);
        assert_eq!(found, stops(&[5..5, 7..9, 10..10], 1));
        // One that is inside the active one goes away with its text.
        let mut nested = stops(&[1..5, 2..4, 6..6], 0);
        assert!(nested.typed(-3, 2));
        assert_eq!(nested, stops(&[1..2, 3..3], 0));
    }
}
