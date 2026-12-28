//! The commands for lines and for many selections, on the active document.

use kod_core::command::Command;
use kod_core::lines::{self, Case, Change, Selection, Tidy};
use kod_lang::IndentStyle;
use rune::{Caret, KeyEvent, Tx};
use rune_kit::code_editor::{IndentStyle as EditorIndent, auto_indent_enter, match_bracket};

use crate::app::{App, Doc};

/// The selections made with commands, to go back through.
#[derive(Default)]
pub struct Steps {
    /// The first is the main one.
    before: Vec<Vec<Selection>>,
    now: Vec<Selection>,
    revision: u64,
    /// Only whole words are selected, because it started from a caret in a word.
    whole: bool,
}

impl Doc {
    /// All selections, the main one first.
    pub fn selections(&self) -> Vec<Selection> {
        let carets = self.edit.carets().into_iter();
        carets
            .map(|caret| Selection {
                anchor: caret.anchor,
                focus: caret.focus,
            })
            .collect()
    }

    pub fn select(&mut self, selections: &[Selection]) {
        let mut carets = selections
            .iter()
            .map(|s| Caret::selection(s.anchor, s.focus));
        if let Some(first) = carets.next() {
            self.show_long_lines();
            self.edit.set_carets(first, carets);
        }
    }

    /// Forgets the steps when something else has changed the text or the selections.
    fn check_steps(&mut self) {
        let same = self.steps.revision == self.edit.content_revision()
            && self.steps.now == self.selections();
        if !same {
            self.steps = Steps::default();
        }
    }

    /// Selects, so that [`Command::UndoSelection`] can go back.
    fn step(&mut self, selections: &[Selection]) {
        self.check_steps();
        let before = self.selections();
        self.select(selections);
        self.steps.before.push(before);
        self.steps.now = self.selections();
        self.steps.revision = self.edit.content_revision();
    }

    fn undo_step(&mut self) {
        self.check_steps();
        if let Some(before) = self.steps.before.pop() {
            self.select(&before);
            self.steps.now = self.selections();
        }
    }

    /// Selects the word at the caret, or else the next place with the selected text. `skip` lets
    /// go of the last one.
    fn select_next(&mut self, skip: bool) {
        self.check_steps();
        let mut all = self.selections();
        let text = &self.edit.text;
        if all[0].range().is_empty() {
            let Some(word) = lines::word_at(text, all[0].focus) else {
                return;
            };
            all[0] = Selection {
                anchor: word.start,
                focus: word.end,
            };
            self.step(&all);
            self.steps.whole = true;
            return;
        }
        let Some(next) = lines::next_occurrence(text, &all, self.steps.whole) else {
            return;
        };
        if skip {
            all[0] = next;
        } else if all.len() < lines::MAX_SELECTIONS {
            all.insert(0, next);
        }
        self.step(&all);
    }

    fn select_all_matches(&mut self) {
        self.check_steps();
        let mut first = self.selections()[0];
        let mut whole = self.steps.whole;
        if first.range().is_empty() {
            let Some(word) = lines::word_at(&self.edit.text, first.focus) else {
                return;
            };
            first.anchor = word.start;
            first.focus = word.end;
            whole = true;
        }
        let all = lines::all_occurrences(&self.edit.text, first, whole);
        self.step(&all);
    }

    fn add_caret(&mut self, down: bool) {
        let mut all = self.selections();
        if let Some(caret) = lines::caret_beside(&self.edit.text, &all, down) {
            all.insert(0, caret);
            self.step(&all);
        }
    }

    /// Makes a change as one undo step.
    pub fn change(&mut self, change: Change) {
        if !change.edits.is_empty() {
            self.show_long_lines();
            self.edit.undo_group(|edit| {
                for (range, text) in change.edits.into_iter().rev() {
                    edit.set_selection(range.start, range.end);
                    edit.insert(&text);
                }
            });
            self.stops = None;
            self.changed();
        }
        self.select(&change.selections);
    }

    fn insert_line_below(&mut self) {
        let mut ends = lines::carets_at_ends(
            &self.edit.text,
            &self
                .selections()
                .iter()
                .map(|s| Selection::caret(s.focus))
                .collect::<Vec<_>>(),
        );
        ends.dedup();
        let indent = self.indent();
        let style = match indent.style {
            IndentStyle::Space => EditorIndent::Spaces(indent.width.into()),
            IndentStyle::Tab => EditorIndent::Tabs,
        };
        self.select(&ends);
        self.edit.undo_group(|edit| auto_indent_enter(edit, style));
        self.stops = None;
        self.changed();
    }

    fn go_to_bracket(&mut self) {
        let caret = self.edit.focus;
        if let Some((open, close)) = match_bracket(&self.edit.text, caret) {
            let at_close = caret == close || caret == close + 1;
            self.edit.set_caret(if at_close { open } else { close });
        }
    }

    fn run_lines(&mut self, command: Command) {
        let text = &self.edit.text;
        let all = &self.selections();
        let indent = self.indent();
        let unit = match indent.style {
            IndentStyle::Space => " ".repeat(indent.width.into()),
            IndentStyle::Tab => "\t".into(),
        };
        let change = match command {
            Command::SelectNext => return self.select_next(false),
            Command::SkipNext => return self.select_next(true),
            Command::SelectAllMatches => return self.select_all_matches(),
            Command::UndoSelection => return self.undo_step(),
            Command::AddCaretAbove => return self.add_caret(false),
            Command::AddCaretBelow => return self.add_caret(true),
            Command::CaretsAtLineEnds => {
                let ends = lines::carets_at_ends(text, all);
                return self.step(&ends);
            }
            Command::SelectLine => {
                let whole = lines::select_lines(text, all);
                return self.step(&whole);
            }
            Command::GoToBracket => return self.go_to_bracket(),
            Command::InsertLineBelow => return self.insert_line_below(),
            Command::InsertLineAbove => lines::insert_line_above(text, all),
            Command::MoveLineUp => lines::move_lines(text, all, false),
            Command::MoveLineDown => lines::move_lines(text, all, true),
            Command::CopyLineUp => lines::copy_lines(text, all, false),
            Command::CopyLineDown => lines::copy_lines(text, all, true),
            Command::DeleteLine => lines::delete_lines(text, all),
            Command::JoinLines => lines::join_lines(text, all),
            Command::IndentLines => lines::indent_lines(text, all, &unit, true),
            Command::OutdentLines => lines::indent_lines(text, all, &unit, false),
            Command::SortLines => lines::tidy_lines(text, all, Tidy::SortAscending),
            Command::SortLinesDown => lines::tidy_lines(text, all, Tidy::SortDescending),
            Command::RemoveDuplicateLines => lines::tidy_lines(text, all, Tidy::RemoveDuplicates),
            Command::TrimLineEnds => lines::tidy_lines(text, all, Tidy::TrimEnds),
            Command::UpperCase => lines::change_case(text, all, Case::Upper),
            Command::LowerCase => lines::change_case(text, all, Case::Lower),
            Command::TitleCase => lines::change_case(text, all, Case::Title),
            _ => return,
        };
        self.change(change);
    }
}

impl App {
    pub fn run_lines(&mut self, command: Command, tx: &mut Tx) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        doc.run_lines(command);
        self.focus_editor(tx);
        self.reveal_caret(tx);
    }

    /// Cuts, copies and pastes the whole line of a caret. With a selection, the editor does it.
    pub fn line_clipboard_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if event.mods.shift || event.mods.alt {
            return false;
        }
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return false;
        };
        let one_caret = !doc.edit.has_extra_carets() && !doc.edit.has_any_selection();
        if doc.viewer.is_some() || !doc.edit.focused || !one_caret {
            return false;
        }
        let cut = event.is_command('x');
        if cut || event.is_command('c') {
            let line = doc.edit.line_range(doc.edit.line_of_byte(doc.edit.focus));
            let line = format!("{}\n", &doc.edit.text[line]);
            tx.copy(line.clone());
            self.copied_line = Some(line);
            if cut {
                self.run_lines(Command::DeleteLine, tx);
            }
            return true;
        }
        if event.is_command('v') && self.copied_line.is_some() {
            tx.read_clipboard(|app: &mut App, content, tx| {
                let text = content.text();
                let whole = app.copied_line.as_deref() == Some(text);
                app.edit_active(tx, |edit| {
                    if whole {
                        let caret = edit.focus;
                        let line = edit.line_range(edit.line_of_byte(caret));
                        edit.undo_group(|edit| {
                            edit.set_caret(line.start);
                            edit.insert(text);
                        });
                        edit.set_caret(caret + text.len());
                    } else if !text.is_empty() {
                        edit.paste(text);
                    }
                });
            });
            return true;
        }
        false
    }
}
