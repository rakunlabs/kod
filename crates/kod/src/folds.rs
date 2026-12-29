//! Hides the lines that are in a function, block or the like. The text itself stays whole.

use std::ops::Range;

use kod_core::command::Command;
use kod_core::outline;
use rune::{El, Key, KeyEvent, Tx};
use rune_kit::code_editor::FoldRange;

use crate::app::{App, Doc, DocId};

#[derive(Default)]
pub struct Folds {
    /// The first lines of what is folded, in order.
    folded: Vec<usize>,
    /// The text that these lines are of. Only kept while something is folded.
    text: String,
    generation: u64,
}

impl Folds {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn lines(&self) -> &[usize] {
        &self.folded
    }
}

impl Doc {
    /// Folds these lines, and opens all others.
    pub fn set_folds(&mut self, mut lines: Vec<usize>) {
        lines.sort_unstable();
        lines.dedup();
        let ranges = self.fold_ranges();
        lines.retain(|line| {
            ranges
                .binary_search_by_key(line, |range| range.start)
                .is_ok()
        });
        if lines == self.folds.folded {
            return;
        }
        if lines.is_empty() {
            self.folds.text = String::new();
        } else if self.folds.folded.is_empty() {
            self.folds.text.clone_from(&self.edit.text);
        }
        self.folds.folded = lines;
        self.folds.generation += 1;
    }

    /// Keeps the folds at their lines after the text has changed.
    pub fn move_folds(&mut self) {
        if self.folds.folded.is_empty() || self.folds.text == self.edit.text {
            return;
        }
        let moved = outline::follow(&self.folds.text, &self.edit.text, &self.folds.folded);
        self.folds.text.clone_from(&self.edit.text);
        self.set_folds(moved);
    }

    /// What is folded, as the lines it hides.
    fn folded(&self) -> impl Iterator<Item = Range<usize>> {
        let ranges = self.fold_ranges();
        self.folds.folded.iter().filter_map(move |line| {
            let at = ranges.binary_search_by_key(line, |range| range.start);
            let range = &ranges[at.ok()?];
            Some(range.start + 1..range.end + 1)
        })
    }

    /// The lines that can't be seen, without those that are hidden twice.
    pub fn hidden_lines(&self) -> Vec<Range<usize>> {
        let mut hidden: Vec<Range<usize>> = Vec::new();
        for lines in self.folded() {
            match hidden.last_mut() {
                Some(last) if lines.start <= last.end => last.end = last.end.max(lines.end),
                _ => hidden.push(lines),
            }
        }
        hidden
    }

    /// The bytes that can't be seen: the hidden lines, each with the line break before it.
    fn hidden_bytes(&self) -> Vec<Range<usize>> {
        let hidden = self.hidden_lines().into_iter();
        let bytes = hidden.map(|lines| {
            let text = &self.edit.text[self.line(lines.start - 1)];
            let start = self.line(lines.start - 1).start + text.trim_end_matches('\r').len();
            let last = self.line(lines.end - 1);
            let end = last.start + self.edit.text[last].trim_end_matches('\r').len();
            start..end
        });
        bytes.collect()
    }

    /// Opens what hides a line.
    fn show_line(&mut self, line: usize) -> bool {
        let mut open = self.folds.folded.clone();
        let hides: Vec<_> = self
            .folded()
            .filter(|lines| lines.contains(&line))
            .collect();
        open.retain(|own| !hides.iter().any(|lines| lines.start == own + 1));
        let opens = !hides.is_empty();
        self.set_folds(open);
        opens
    }

    /// Opens what hides these bytes.
    pub fn show_folded(&mut self, bytes: Range<usize>) -> bool {
        if self.folds.folded.is_empty() {
            return false;
        }
        let start = self.show_line(self.line_at(bytes.start));
        self.show_line(self.line_at(bytes.end)) | start
    }

    /// Opens what a caret is in. One right after what is hidden goes in front of it, which looks
    /// the same.
    fn show_carets(&mut self) -> bool {
        if self.folds.folded.is_empty() {
            return false;
        }
        let hidden = self.hidden_bytes();
        let around = |at: usize| {
            let next = hidden.partition_point(|bytes| bytes.end < at);
            hidden.get(next).filter(|bytes| bytes.start < at)
        };
        let carets = self.edit.carets();
        let alone = carets.len() == 1 && carets[0].anchor == carets[0].focus;
        if alone
            && let Some(bytes) = around(carets[0].focus)
            && bytes.end == carets[0].focus
        {
            let start = bytes.start;
            self.show_long_lines();
            self.edit.set_caret(start);
            self.hide_long_lines();
            return true;
        }
        let ends = carets.iter().flat_map(|caret| [caret.anchor, caret.focus]);
        let inside = ends.filter(|&at| around(at).is_some_and(|bytes| at < bytes.end));
        let lines: Vec<_> = inside.map(|at| self.line_at(at)).collect();
        let mut opens = false;
        for line in lines {
            opens |= self.show_line(line);
        }
        opens
    }

    /// The first line of what a key would delete without showing it. `whole` is for keys that delete
    /// more than one character.
    fn fold_at_risk(&self, forward: bool, whole: bool) -> Option<usize> {
        let hidden = self.hidden_bytes();
        let mut carets = self.edit.carets().into_iter();
        carets.find_map(|caret| {
            if caret.anchor != caret.focus {
                return None;
            }
            let at = caret.focus;
            let line = self.line_at(at);
            let found = hidden.iter().find(|bytes| {
                // The line break after what is hidden is between it and the next line.
                let (near, own) = if forward {
                    (bytes.start == at, self.line_at(bytes.start))
                } else {
                    let next = self.line_at(bytes.end) + 1;
                    (self.line(next).start == at, next)
                };
                near || (whole && own == line)
            })?;
            Some(self.line_at(found.start))
        })
    }

    /// Those near `lines`, and all that are folded. An editor with very many would be slow.
    pub fn folds_near(&self, lines: Range<usize>) -> Vec<FoldRange> {
        let ranges = self.fold_ranges();
        let from = ranges.partition_point(|range| range.start < lines.start);
        let to = ranges.partition_point(|range| range.start < lines.end);
        let is_folded = |line| self.folds.folded.binary_search(&line).is_ok();
        // The first one is always there, as the numbers move when the text has none.
        let first = ranges.first().into_iter();
        let near = first.chain(&ranges[from..to]);
        let near = near.filter(|range| !is_folded(range.start));
        let near = near.map(|range| FoldRange::expanded(range.start, range.end));
        // What is folded inside of something folded can't be seen.
        let mut end = 0;
        let folded = self.folded().filter(move |lines| {
            let shown = lines.start > end;
            end = end.max(lines.end);
            shown
        });
        let folded = folded.map(|lines| FoldRange::collapsed(lines.start - 1, lines.end - 1));
        near.chain(folded).collect()
    }

    pub fn is_folded(&self, line: usize) -> bool {
        self.folds.folded.binary_search(&line).is_ok()
    }

    fn fold(&mut self, line: usize) {
        let mut lines = self.folds.folded.clone();
        lines.push(line);
        self.set_folds(lines);
        self.leave_folds();
    }

    /// Moves the caret out of what was just folded.
    fn leave_folds(&mut self) {
        let hidden = self.hidden_bytes();
        let carets = self.edit.carets();
        let mut ends = carets.iter().flat_map(|caret| [caret.anchor, caret.focus]);
        let is_in = |at: usize| {
            hidden
                .iter()
                .find(|bytes| bytes.start < at && at <= bytes.end)
        };
        if ends.any(|at| is_in(at).is_some()) {
            let caret = self.edit.focus;
            let caret = is_in(caret).map_or(caret, |bytes| bytes.start);
            self.show_long_lines();
            self.edit.clear_extra_carets();
            self.edit.set_caret(caret);
            self.hide_long_lines();
        }
    }

    /// The innermost thing that a line is in and that is not folded.
    fn fold_around(&self, line: usize) -> Option<usize> {
        let ranges = self.fold_ranges();
        let around = ranges
            .iter()
            .rev()
            .filter(|r| (r.start..=r.end).contains(&line));
        let mut around = around.filter(|range| !self.is_folded(range.start));
        around.next().map(|range| range.start)
    }

    fn run_fold(&mut self, command: Command) {
        let line = self.line_at(self.edit.focus);
        let folded = self.is_folded(line);
        match command {
            Command::Unfold | Command::ToggleFold if folded => {
                let mut lines = self.folds.folded.clone();
                lines.retain(|own| *own != line);
                self.set_folds(lines);
            }
            Command::Fold | Command::ToggleFold => {
                if let Some(line) = self.fold_around(line) {
                    self.fold(line);
                }
            }
            Command::FoldAll => {
                let all = self.fold_ranges();
                self.set_folds(all.iter().map(|range| range.start).collect());
                self.leave_folds();
            }
            Command::UnfoldAll => self.set_folds(Vec::new()),
            _ => {}
        }
    }
}

/// Keeps the focus in the text. The buttons come before it, so they would get it instead.
pub fn keep_focus(editor: &mut El) {
    let is_button = |el: &El| el.key_ref().is_some_and(|key| key.starts_with("fold-"));
    if is_button(editor) {
        let own = std::mem::replace(editor, rune::el());
        *editor = own.focusable(false).preserve_focus_on_press(true);
        return;
    }
    for child in &mut editor.children {
        keep_focus(child);
    }
}

impl App {
    /// Folds or opens what starts at a line, for its button.
    pub fn toggle_fold(&mut self, id: DocId, line: usize) {
        self.close_card();
        let Some(doc) = self.doc_mut(id) else { return };
        if doc.is_folded(line) {
            let mut lines = doc.folds.folded.clone();
            lines.retain(|own| *own != line);
            doc.set_folds(lines);
        } else {
            doc.fold(line);
        }
    }

    /// Opens what is next to the caret in place of deleting it. The editor would delete all that is
    /// hidden there.
    pub fn folds_key(&mut self, event: &KeyEvent) -> bool {
        let mods = event.mods;
        let whole = mods.ctrl || mods.alt || mods.cmd;
        // These are for the text on macOS.
        let emacs = |keys: &[&str]| {
            let typed = matches!(&event.key, Key::Text(text) if keys.contains(&text.as_str()));
            cfg!(target_os = "macos") && mods.ctrl && typed
        };
        let forward = event.key == Key::Delete || emacs(&["d", "k"]);
        if !forward && event.key != Key::Backspace && !emacs(&["h", "w", "u"]) {
            return false;
        }
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return false;
        };
        if doc.folds.folded.is_empty() || !doc.edit.focused {
            return false;
        }
        match doc.fold_at_risk(forward, whole) {
            Some(line) => doc.show_line(line + 1),
            None => false,
        }
    }

    pub fn run_folds(&mut self, command: Command, tx: &mut Tx) {
        self.close_card();
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        doc.run_fold(command);
        self.focus_editor(tx);
        self.reveal_caret(tx);
    }

    /// Shows the caret when something has moved it into hidden lines.
    pub fn sync_folds(&mut self, tx: &mut Tx) -> bool {
        let doc = self.active.and_then(|id| self.doc_mut(id));
        let opened = doc.is_some_and(Doc::show_carets);
        if opened {
            self.reveal_caret(tx);
        }
        opened
    }
}
