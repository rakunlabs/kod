//! Editing with modes, as in Vim and Helix. This decides what keys do. A [`Host`] has the text.

pub mod ex;
mod helix;
pub mod motion;
mod object;
mod vim;

use std::collections::HashMap;
use std::ops::Range;

use crate::command::Command;
use crate::lines::{Case, Change, Selection};
use motion::{Find, next, prev};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// No modes.
    #[default]
    Standard,
    Vim,
    Helix,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    /// Moves extend the selection. Helix calls it select.
    Visual,
    VisualLine,
    VisualBlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Alt(char),
    Escape,
    Enter,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

/// What the host has to ask the user, or do on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// For an [`ex::Ex`]. `selected` is whether it is for the selected lines.
    Command {
        selected: bool,
    },
    Search {
        backward: bool,
    },
    /// Go to another match of the last search.
    Next {
        backward: bool,
        count: usize,
    },
    /// Search for a whole word.
    Word {
        text: String,
        backward: bool,
    },
    /// For a pattern, to answer with [`Modal::select_matches`].
    Pattern {
        split: bool,
    },
    /// Show what is known about the text at the cursor.
    Hover,
    CloseWithoutSaving,
    SaveAndClose,
}

/// What has the text.
pub trait Host {
    fn text(&self) -> &str;
    /// The main one first.
    fn selections(&self) -> Vec<Selection>;
    fn select(&mut self, selections: &[Selection]);
    fn change(&mut self, change: Change);
    fn undo(&mut self);
    fn redo(&mut self);
    fn run(&mut self, command: Command);
    /// Puts a text on the clipboard.
    fn copy(&mut self, text: String);
    /// How many lines fit on the screen.
    fn page(&self) -> usize;
    fn ask(&mut self, ask: Ask);
    /// The start of the line to stop at when going down or up to the line that starts at `at`. It
    /// is another one if that is folded.
    fn unfolded(&self, at: usize, _down: bool) -> usize {
        at
    }
    /// The start of the line `count` lines below or above, without those that are folded.
    fn lines_away(&self, at: usize, count: usize, down: bool) -> usize {
        let mut start = motion::line_start(self.text(), at);
        for _ in 0..count {
            let next = self.unfolded(motion::lines_away(self.text(), start, 1, down), down);
            if next == start {
                break;
            }
            start = next;
        }
        start
    }
}

/// A text that was deleted or copied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Register {
    /// One for each selection.
    parts: Vec<String>,
    /// They are whole lines, each with its line break.
    lines: bool,
}

impl Register {
    fn joined(&self) -> String {
        self.parts.join(if self.lines { "" } else { "\n" })
    }

    /// What the selection with this index, of `count` ones, pastes.
    fn part(&self, index: usize, count: usize) -> String {
        if self.parts.len() == count {
            self.parts[index].clone()
        } else {
            self.joined()
        }
    }
}

/// The last change, to do again.
#[derive(Clone, Debug, Default)]
struct Repeat {
    keys: Vec<Key>,
    /// What was selected: whether it was lines, and how many characters or lines.
    selected: Option<(bool, usize)>,
    /// What was typed after the keys.
    inserted: Option<String>,
}

/// Where typing started, to know later what was typed.
#[derive(Clone, Copy, Debug)]
struct Typing {
    /// The place of the main caret, and how many are before it.
    from: usize,
    before: usize,
    carets: usize,
    len: usize,
    count: usize,
    /// The cursor goes back onto the last character after it.
    back: bool,
}

/// The register for what goes nowhere.
const NOWHERE: char = '_';
/// The one without a name. It is the clipboard too.
const UNNAMED: char = '"';

#[derive(Default)]
pub struct Modal {
    style: Style,
    mode: Mode,
    /// The keys of a command that is not complete.
    pending: Vec<Key>,
    registers: HashMap<char, Register>,
    find: Option<Find>,
    /// The column that moves up and down aim for. `usize::MAX` is the end of the line.
    goal: Option<usize>,
    repeat: Option<Repeat>,
    typing: Option<Typing>,
    replaying: bool,
    /// In Vim's visual modes, where each selection started and where its cursor is, and the
    /// selections that they gave.
    visual: Vec<(usize, usize)>,
    shown: Vec<Selection>,
    last_visual: Option<(Mode, Vec<(usize, usize)>)>,
}

/// Why keys are not a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// More keys have to come.
    More,
    Unknown,
}

/// Reads the keys of a command.
struct Reader<'a> {
    keys: &'a [Key],
}

impl Reader<'_> {
    fn next(&mut self) -> Result<Key, Stop> {
        let (first, rest) = self.keys.split_first().ok_or(Stop::More)?;
        self.keys = rest;
        Ok(*first)
    }

    fn char(&mut self) -> Result<char, Stop> {
        match self.next()? {
            Key::Char(char) => Ok(char),
            Key::Enter => Ok('\n'),
            Key::Tab => Ok('\t'),
            _ => Err(Stop::Unknown),
        }
    }

    fn count(&mut self) -> Option<usize> {
        let mut count = None;
        while let Some(Key::Char(char)) = self.keys.first() {
            let Some(digit) = char.to_digit(10).filter(|d| *d > 0 || count.is_some()) else {
                break;
            };
            let digits = count.unwrap_or(0usize) * 10 + digit as usize;
            count = Some(digits.min(100_000));
            self.keys = &self.keys[1..];
        }
        count
    }

    fn register(&mut self) -> Result<Option<char>, Stop> {
        if self.keys.first() != Some(&Key::Char('"')) {
            return Ok(None);
        }
        self.next()?;
        self.char().map(Some)
    }
}

/// An edit for one selection.
struct Edit {
    range: Range<usize>,
    text: String,
    /// What is selected after it, in bytes of `text`.
    select: Range<usize>,
}

/// One change from an edit for each selection. Where they overlap, the later one gets less.
fn change(edits: Vec<Edit>) -> Change {
    let mut order: Vec<usize> = (0..edits.len()).collect();
    order.sort_by_key(|&index| (edits[index].range.start, edits[index].range.end));
    let mut selections = vec![Selection::caret(0); edits.len()];
    let (mut all, mut end, mut grown) = (Vec::new(), 0, 0isize);
    for index in order {
        let edit = &edits[index];
        let range = edit.range.start.max(end)..edit.range.end.max(end);
        let start = range.start.saturating_add_signed(grown);
        selections[index] = Selection {
            anchor: start + edit.select.start,
            focus: start + edit.select.end,
        };
        end = range.end;
        grown += edit.text.len() as isize - range.len() as isize;
        if !range.is_empty() || !edit.text.is_empty() {
            all.push((range, edit.text.clone()));
        }
    }
    Change {
        edits: all,
        selections,
    }
}

/// The character a selection's cursor is on. One that goes forward ends after its cursor.
fn cursor(text: &str, selection: Selection) -> usize {
    if selection.focus > selection.anchor {
        prev(text, selection.focus)
    } else {
        selection.focus
    }
}

fn swap_case(text: &str) -> String {
    let swapped = text.chars().flat_map(|char| {
        let all: Vec<char> = if char.is_uppercase() {
            char.to_lowercase().collect()
        } else {
            char.to_uppercase().collect()
        };
        all
    });
    swapped.collect()
}

fn with_case(text: &str, case: Option<Case>) -> String {
    match case {
        Some(Case::Upper) => text.to_uppercase(),
        Some(Case::Lower) => text.to_lowercase(),
        _ => swap_case(text),
    }
}

/// The number at or after a place in its line, and what it is with `by` added.
fn add_to_number(text: &str, at: usize, by: i64) -> Option<(Range<usize>, String)> {
    let end = motion::line_end(text, at);
    let is_digit = |c: char| c.is_ascii_digit();
    let mut start = at + text[at..end].find(is_digit)?;
    while text[..start].ends_with(is_digit) {
        start -= 1;
    }
    let digits = text[start..end].find(|c| !is_digit(c));
    let stop = digits.map_or(end, |length| start + length);
    if text[..start].ends_with('-') {
        start -= 1;
    }
    let number: i64 = text[start..stop].parse().ok()?;
    let new = number.checked_add(by)?;
    let sign = if new < 0 { "-" } else { "" };
    let old = text[start..stop].trim_start_matches('-');
    // `007` stays that wide.
    let width = if old.starts_with('0') { old.len() } else { 1 };
    Some((start..stop, format!("{sign}{:0width$}", new.unsigned_abs())))
}

impl Modal {
    pub fn style(&self) -> Style {
        self.style
    }

    /// Changes the style, and goes back to normal mode.
    pub fn set_style(&mut self, style: Style) {
        *self = Self {
            style,
            registers: std::mem::take(&mut self.registers),
            ..Self::default()
        };
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Whether keys type text.
    pub fn types(&self) -> bool {
        self.style == Style::Standard || self.mode == Mode::Insert
    }

    /// What to show the user: the mode, and the keys of a command that is not complete.
    pub fn status(&self) -> Option<(&'static str, String)> {
        let name = match (self.style, self.mode) {
            (Style::Standard, _) => return None,
            (_, Mode::Normal) => "NORMAL",
            (_, Mode::Insert) => "INSERT",
            (Style::Helix, _) => "SELECT",
            (_, Mode::Visual) => "VISUAL",
            (_, Mode::VisualLine) => "VISUAL LINE",
            (_, Mode::VisualBlock) => "VISUAL BLOCK",
        };
        let pending = self.pending.iter().map(|key| match key {
            Key::Char(' ') => "Space".into(),
            Key::Char(char) => char.to_string(),
            Key::Ctrl(char) => format!("Ctrl+{char}"),
            Key::Alt(char) => format!("Alt+{char}"),
            other => format!("{other:?}"),
        });
        Some((name, pending.collect()))
    }

    /// The characters that the cursors are on, the main one first.
    pub fn cursors(&self, text: &str, selections: &[Selection]) -> Vec<usize> {
        if self.style == Style::Vim && !self.shown.is_empty() && self.shown == selections {
            return self.visual.iter().map(|(_, cursor)| *cursor).collect();
        }
        selections.iter().map(|&s| cursor(text, s)).collect()
    }

    /// Whether a key pastes, so that the clipboard has to be read first.
    pub fn pastes(&self, key: Key) -> bool {
        if self.types() {
            return false;
        }
        let paste = matches!(key, Key::Char('p' | 'P')) || {
            self.style == Style::Helix && key == Key::Char('R')
        };
        let after = match self.pending.as_slice() {
            [] | [Key::Char(' ')] => true,
            [.., last] => matches!(last, Key::Char(c) if c.is_ascii_digit()),
        };
        paste && after
    }

    /// Takes what is on the clipboard, if it is not what was put there from here.
    pub fn set_clipboard(&mut self, text: &str) {
        let own = self.registers.entry(UNNAMED).or_default();
        if !text.is_empty() && own.joined() != text {
            *own = Register {
                parts: vec![text.to_owned()],
                lines: text.ends_with('\n'),
            };
        }
    }

    /// Goes back to normal mode, without a command that was begun.
    pub fn reset(&mut self) {
        self.mode = Mode::Normal;
        self.pending.clear();
        self.typing = None;
        self.visual.clear();
        self.shown.clear();
        self.goal = None;
    }

    /// Handles a key. Returns whether it did something, or is waiting for more keys.
    pub fn key(&mut self, key: Key, host: &mut dyn Host) -> bool {
        match (self.style, self.mode) {
            (Style::Standard, _) => false,
            (_, Mode::Insert) => match key {
                Key::Escape | Key::Ctrl('[') => {
                    self.leave_insert(host);
                    true
                }
                Key::Ctrl('w') => {
                    self.delete_word(host);
                    true
                }
                _ => false,
            },
            (Style::Vim, _) => self.vim_key(key, host),
            (Style::Helix, _) => self.helix_key(key, host),
        }
    }

    /// Goes to a match of a search.
    pub fn go_to_match(&mut self, found: Range<usize>, host: &mut dyn Host) {
        match self.style {
            Style::Standard => {}
            Style::Vim => self.vim_go_to(found.start, host),
            Style::Helix => self.helix_go_to(found, host),
        }
    }

    /// Selects what a pattern matches in the selections, or what is between the matches.
    pub fn select_matches(&mut self, matches: &[Range<usize>], split: bool, host: &mut dyn Host) {
        let mut all = Vec::new();
        let forward = |range: Range<usize>| Selection {
            anchor: range.start,
            focus: range.end,
        };
        for selection in host.selections() {
            let whole = selection.range();
            let inside = matches
                .iter()
                .filter(|m| m.start >= whole.start && m.end <= whole.end && !m.is_empty());
            if !split {
                all.extend(inside.cloned().map(forward));
                continue;
            }
            let mut start = whole.start;
            for found in inside {
                all.push(forward(start..found.start));
                start = found.end;
            }
            all.push(forward(start..whole.end));
        }
        all.retain(|selection| !selection.range().is_empty());
        if !all.is_empty() {
            host.select(&all);
        }
    }

    fn store(&mut self, name: Option<char>, yank: bool, register: Register, host: &mut dyn Host) {
        let name = name.unwrap_or(UNNAMED);
        if name == NOWHERE || register.parts.iter().all(String::is_empty) {
            return;
        }
        if yank && name == UNNAMED {
            self.registers.insert('0', register.clone());
        }
        match name {
            UNNAMED | '+' | '*' => {
                host.copy(register.joined());
                self.registers.insert(UNNAMED, register);
            }
            // Upper case letters add to the register.
            'A'..='Z' => {
                let own = self.registers.entry(name.to_ascii_lowercase()).or_default();
                own.lines |= register.lines;
                own.parts.extend(register.parts);
            }
            _ => {
                self.registers.insert(name, register);
            }
        }
    }

    fn stored(&self, name: Option<char>) -> Option<&Register> {
        let name = match name.unwrap_or(UNNAMED) {
            '+' | '*' => UNNAMED,
            name => name.to_ascii_lowercase(),
        };
        self.registers.get(&name)
    }

    fn start_insert(&mut self, count: usize, back: bool, host: &mut dyn Host) {
        self.mode = Mode::Insert;
        self.visual.clear();
        self.shown.clear();
        let all = host.selections();
        let from = all.first().map_or(0, |main| main.focus);
        self.typing = Some(Typing {
            from,
            before: all.iter().filter(|s| s.focus < from).count(),
            carets: all.len().max(1),
            len: host.text().len(),
            count,
            back,
        });
    }

    /// The text that was typed since [`Self::start_insert`].
    fn typed(&self, host: &dyn Host) -> Option<String> {
        let typing = self.typing?;
        let text = host.text();
        let each = text.len().checked_sub(typing.len)? / typing.carets;
        let from = typing.from + typing.before * each;
        // Otherwise the caret has moved, or something else was changed too.
        let only_typed = host.selections().first()?.focus == from + each;
        let typed = text.get(from..from + each).filter(|_| only_typed);
        typed.map(str::to_owned)
    }

    fn insert(text: &str, host: &mut dyn Host) {
        let edits = host.selections().into_iter().map(|selection| Edit {
            range: selection.range(),
            text: text.to_owned(),
            select: text.len()..text.len(),
        });
        let edits = edits.collect();
        host.change(change(edits));
    }

    fn leave_insert(&mut self, host: &mut dyn Host) {
        let typed = self.typed(host);
        let typing = self.typing.take();
        let count = typing.map_or(1, |typing| typing.count);
        let back = typing.is_some_and(|typing| typing.back);
        if let Some(typed) = typed
            .as_ref()
            .filter(|typed| count > 1 && !typed.is_empty())
        {
            Self::insert(&typed.repeat(count - 1), host);
        }
        if let Some(repeat) = self.repeat.as_mut().filter(|_| !self.replaying) {
            repeat.inserted = typed;
        }
        self.mode = Mode::Normal;
        let text = host.text();
        let carets = host.selections().into_iter().map(|selection| {
            let at = selection.focus;
            match self.style {
                Style::Helix => {
                    let start = motion::line_start(text, at);
                    let at = if back { prev(text, at).max(start) } else { at };
                    Selection {
                        anchor: at,
                        focus: next(text, at),
                    }
                }
                _ if motion::line_start(text, at) == at => Selection::caret(at),
                _ => Selection::caret(prev(text, at)),
            }
        });
        let carets: Vec<_> = carets.collect();
        host.select(&carets);
    }

    fn delete_word(&mut self, host: &mut dyn Host) {
        let text = host.text();
        let edits = host.selections().into_iter().map(|selection| {
            let at = selection.range().start;
            let start = motion::word_back(text, at, false).max(motion::line_start(text, at));
            Edit {
                // At the start of a line, it joins the lines.
                range: start.min(prev(text, at))..selection.range().end,
                text: String::new(),
                select: 0..0,
            }
        });
        let edits = edits.collect();
        host.change(change(edits));
    }

    /// Does the last change again.
    fn replay(&mut self, count: usize, host: &mut dyn Host) {
        let Some(repeat) = self.repeat.clone() else {
            return;
        };
        self.replaying = true;
        for _ in 0..count {
            if let Some((lines, amount)) = repeat.selected {
                self.select_amount(lines, amount, host);
            }
            for key in &repeat.keys {
                self.key(*key, host);
            }
            if self.mode == Mode::Insert {
                Self::insert(repeat.inserted.as_deref().unwrap_or_default(), host);
                self.typing = None;
                self.leave_insert(host);
            }
        }
        self.replaying = false;
    }
}

#[cfg(test)]
mod tests;
