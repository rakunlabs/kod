//! The keys of Vim.

use std::ops::Range;

use super::motion::{self, Find, line_end, line_start, next, on_char, prev};
use super::{
    Ask, Edit, Host, Key, Modal, Mode, Reader, Register, Repeat, Stop, add_to_number, change,
    object, with_case,
};
use crate::command::Command;
use crate::lines::{Case, Change, Selection};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    /// To the first character of a line above or below.
    LineUp,
    LineDown,
    /// Of this line, or of one below with a count.
    ThisLine,
    Start,
    FirstChar,
    End,
    Column,
    Word(bool),
    WordEnd(bool),
    WordBack(bool),
    WordEndBack(bool),
    FirstLine,
    LastLine,
    Paragraph(bool),
    Find(Find),
    FindAgain(bool),
    Bracket,
    /// Down or up, by a half page or a whole one.
    Page(bool, bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
    Indent(bool),
    Case(Option<Case>),
    Comment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Motion(Motion),
    Object(char, bool),
    Lines,
    Selected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Before,
    After,
    FirstChar,
    End,
    Below,
    Above,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Move(Motion),
    Operate(Op, Target),
    Insert(Place),
    /// After the cursor or before it.
    Paste(bool),
    Replace(char),
    SwapCase,
    Join,
    Add(bool),
    Undo,
    Redo,
    Repeat,
    Visual(Mode),
    Reselect,
    SwapEnds,
    Select(char, bool),
    Run(Command),
    Ask(Asked),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Command,
    Search(bool),
    Next(bool),
    Word(bool),
    Hover,
    SaveAndClose,
    CloseWithoutSaving,
}

struct Parsed {
    register: Option<char>,
    count: Option<usize>,
    action: Action,
}

fn parse(keys: &[Key], visual: bool) -> Result<Parsed, Stop> {
    let mut reader = Reader { keys };
    let first = reader.count();
    let register = reader.register()?;
    let mut count = match (first, reader.count()) {
        (Some(a), Some(b)) => Some(a.saturating_mul(b)),
        (a, b) => a.or(b),
    };
    let key = reader.next()?;
    let action = if let Some(op) = operator(key, &mut reader, visual)? {
        if visual {
            Action::Operate(op, Target::Selected)
        } else {
            let more = reader.count();
            count = match (count, more) {
                (Some(a), Some(b)) => Some(a.saturating_mul(b)),
                (a, b) => a.or(b),
            };
            Action::Operate(op, target(op, &mut reader)?)
        }
    } else if visual {
        visual_action(key, &mut reader)?
    } else {
        normal_action(key, &mut reader)?
    };
    Ok(Parsed {
        register,
        count,
        action,
    })
}

fn operator(key: Key, reader: &mut Reader, visual: bool) -> Result<Option<Op>, Stop> {
    let op = match key {
        Key::Char('d') => Op::Delete,
        Key::Char('c') => Op::Change,
        Key::Char('y') => Op::Yank,
        Key::Char('>') => Op::Indent(true),
        Key::Char('<') => Op::Indent(false),
        Key::Char('x') | Key::Delete if visual => Op::Delete,
        Key::Char('s') if visual => Op::Change,
        Key::Char('u') if visual => Op::Case(Some(Case::Lower)),
        Key::Char('U') if visual => Op::Case(Some(Case::Upper)),
        Key::Char('~') if visual => Op::Case(None),
        Key::Char('g') => {
            let op = match reader.keys.first().ok_or(Stop::More)? {
                Key::Char('u') => Op::Case(Some(Case::Lower)),
                Key::Char('U') => Op::Case(Some(Case::Upper)),
                Key::Char('~') => Op::Case(None),
                Key::Char('c') => Op::Comment,
                _ => return Ok(None),
            };
            reader.next()?;
            op
        }
        _ => return Ok(None),
    };
    Ok(Some(op))
}

fn target(op: Op, reader: &mut Reader) -> Result<Target, Stop> {
    let key = reader.next()?;
    let twice = match op {
        Op::Delete => 'd',
        Op::Change => 'c',
        Op::Yank => 'y',
        Op::Indent(true) => '>',
        Op::Indent(false) => '<',
        Op::Case(Some(Case::Upper)) => 'U',
        Op::Case(Some(_)) => 'u',
        Op::Case(None) => '~',
        Op::Comment => 'c',
    };
    match key {
        Key::Char(char) if char == twice => Ok(Target::Lines),
        Key::Char(char @ ('i' | 'a')) => Ok(Target::Object(reader.char()?, char == 'a')),
        _ => motion(key, reader)?
            .map(Target::Motion)
            .ok_or(Stop::Unknown),
    }
}

fn motion(key: Key, reader: &mut Reader) -> Result<Option<Motion>, Stop> {
    Ok(Some(match key {
        Key::Char('h') | Key::Left | Key::Backspace => Motion::Left,
        Key::Char('l' | ' ') | Key::Right => Motion::Right,
        Key::Char('j') | Key::Down => Motion::Down,
        Key::Char('k') | Key::Up => Motion::Up,
        Key::Char('+') | Key::Enter => Motion::LineDown,
        Key::Char('-') => Motion::LineUp,
        Key::Char('_') => Motion::ThisLine,
        Key::Char('0') | Key::Home => Motion::Start,
        Key::Char('^') => Motion::FirstChar,
        Key::Char('$') | Key::End => Motion::End,
        Key::Char('|') => Motion::Column,
        Key::Char(char @ ('w' | 'W')) => Motion::Word(char == 'W'),
        Key::Char(char @ ('e' | 'E')) => Motion::WordEnd(char == 'E'),
        Key::Char(char @ ('b' | 'B')) => Motion::WordBack(char == 'B'),
        Key::Char('G') => Motion::LastLine,
        Key::Char('{') => Motion::Paragraph(false),
        Key::Char('}') => Motion::Paragraph(true),
        Key::Char('%') => Motion::Bracket,
        Key::Char(';') => Motion::FindAgain(false),
        Key::Char(',') => Motion::FindAgain(true),
        Key::Char(how @ ('f' | 'F' | 't' | 'T')) => Motion::Find(Find {
            char: reader.char()?,
            forward: how.is_lowercase(),
            till: how.eq_ignore_ascii_case(&'t'),
        }),
        Key::Ctrl('d') => Motion::Page(true, false),
        Key::Ctrl('u') => Motion::Page(false, false),
        Key::Ctrl('f') | Key::PageDown => Motion::Page(true, true),
        Key::Ctrl('b') | Key::PageUp => Motion::Page(false, true),
        Key::Char('g') => match reader.next()? {
            Key::Char('g') => Motion::FirstLine,
            Key::Char('_') => Motion::End,
            Key::Char('j') => Motion::Down,
            Key::Char('k') => Motion::Up,
            Key::Char(char @ ('e' | 'E')) => Motion::WordEndBack(char == 'E'),
            _ => return Err(Stop::Unknown),
        },
        _ => return Ok(None),
    }))
}

fn normal_action(key: Key, reader: &mut Reader) -> Result<Action, Stop> {
    let to = |op, motion| Action::Operate(op, Target::Motion(motion));
    Ok(match key {
        Key::Char('i') => Action::Insert(Place::Before),
        Key::Char('a') => Action::Insert(Place::After),
        Key::Char('I') => Action::Insert(Place::FirstChar),
        Key::Char('A') => Action::Insert(Place::End),
        Key::Char('o') => Action::Insert(Place::Below),
        Key::Char('O') => Action::Insert(Place::Above),
        Key::Char('x') | Key::Delete => to(Op::Delete, Motion::Right),
        Key::Char('X') => to(Op::Delete, Motion::Left),
        Key::Char('D') => to(Op::Delete, Motion::End),
        Key::Char('C') => to(Op::Change, Motion::End),
        Key::Char('Y') => Action::Operate(Op::Yank, Target::Lines),
        Key::Char('S') => Action::Operate(Op::Change, Target::Lines),
        Key::Char('s') => to(Op::Change, Motion::Right),
        Key::Char('r') => Action::Replace(reader.char()?),
        Key::Char('~') => Action::SwapCase,
        _ => return both_action(key, reader),
    })
}

fn visual_action(key: Key, reader: &mut Reader) -> Result<Action, Stop> {
    Ok(match key {
        Key::Char('o' | 'O') => Action::SwapEnds,
        Key::Char(char @ ('i' | 'a')) => Action::Select(reader.char()?, char == 'a'),
        Key::Char('I') => Action::Insert(Place::Before),
        Key::Char('A') => Action::Insert(Place::After),
        Key::Char('r') => Action::Replace(reader.char()?),
        _ => return both_action(key, reader),
    })
}

fn both_action(key: Key, reader: &mut Reader) -> Result<Action, Stop> {
    Ok(match key {
        Key::Char('p') => Action::Paste(true),
        Key::Char('P') => Action::Paste(false),
        Key::Char('J') => Action::Join,
        Key::Char('u') => Action::Undo,
        Key::Ctrl('r') => Action::Redo,
        Key::Char('.') => Action::Repeat,
        Key::Ctrl('a') => Action::Add(true),
        Key::Ctrl('x') => Action::Add(false),
        Key::Char('v') => Action::Visual(Mode::Visual),
        Key::Char('V') => Action::Visual(Mode::VisualLine),
        Key::Ctrl('v') => Action::Visual(Mode::VisualBlock),
        Key::Char(':') => Action::Ask(Asked::Command),
        Key::Char('/') => Action::Ask(Asked::Search(false)),
        Key::Char('?') => Action::Ask(Asked::Search(true)),
        Key::Char('n') => Action::Ask(Asked::Next(false)),
        Key::Char('N') => Action::Ask(Asked::Next(true)),
        Key::Char('*') => Action::Ask(Asked::Word(false)),
        Key::Char('#') => Action::Ask(Asked::Word(true)),
        Key::Char('K') => Action::Ask(Asked::Hover),
        Key::Ctrl('o') => Action::Run(Command::GoBack),
        Key::Ctrl('i') => Action::Run(Command::GoForward),
        Key::Char('z') => Action::Run(match reader.next()? {
            Key::Char('a') => Command::ToggleFold,
            Key::Char('c') => Command::Fold,
            Key::Char('o') => Command::Unfold,
            Key::Char('M') => Command::FoldAll,
            Key::Char('R') => Command::UnfoldAll,
            _ => return Err(Stop::Unknown),
        }),
        Key::Char('Z') => match reader.next()? {
            Key::Char('Z') => Action::Ask(Asked::SaveAndClose),
            Key::Char('Q') => Action::Ask(Asked::CloseWithoutSaving),
            _ => return Err(Stop::Unknown),
        },
        Key::Char(']') => match reader.next()? {
            Key::Char('d') => Action::Run(Command::NextProblem),
            _ => return Err(Stop::Unknown),
        },
        Key::Char('g') => match reader.keys.first().ok_or(Stop::More)? {
            Key::Char('d') => Action::Run(Command::GoToDefinition),
            Key::Char('t') => Action::Run(Command::NextTab),
            Key::Char('T') => Action::Run(Command::PreviousTab),
            Key::Char('v') => Action::Reselect,
            Key::Char('r') => {
                reader.next()?;
                match reader.next()? {
                    Key::Char('n') => Action::Run(Command::Rename),
                    Key::Char('a') => Action::Run(Command::FixProblem),
                    Key::Char('r') => Action::Run(Command::FindReferences),
                    _ => return Err(Stop::Unknown),
                }
            }
            _ => Action::Move(motion(key, reader)?.ok_or(Stop::Unknown)?),
        },
        _ => Action::Move(motion(key, reader)?.ok_or(Stop::Unknown)?),
    })
}

/// What a motion covers when an operator is before it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Exclusive,
    Inclusive,
    Lines,
}

impl Motion {
    fn kind(self) -> Kind {
        match self {
            Self::Up
            | Self::Down
            | Self::LineUp
            | Self::LineDown
            | Self::ThisLine
            | Self::FirstLine
            | Self::LastLine
            | Self::Page(..) => Kind::Lines,
            Self::End | Self::WordEnd(_) | Self::WordEndBack(_) | Self::Bracket => Kind::Inclusive,
            Self::Find(find) if find.forward => Kind::Inclusive,
            _ => Kind::Exclusive,
        }
    }
}

/// Some text for an operator. With `lines`, it is whole lines without the last line break.
struct Part {
    range: Range<usize>,
    lines: bool,
}

fn whole_lines(text: &str, from: usize, to: usize) -> Part {
    Part {
        range: line_start(text, from.min(to))..line_end(text, from.max(to)),
        lines: true,
    }
}

impl Modal {
    pub(super) fn vim_key(&mut self, key: Key, host: &mut dyn Host) -> bool {
        self.vim_sync(host);
        if matches!(key, Key::Escape | Key::Ctrl('[')) {
            let busy = !self.pending.is_empty() || self.mode != Mode::Normal;
            let many = host.selections().len() > 1;
            self.pending.clear();
            if self.mode != Mode::Normal {
                self.leave_visual(host);
            } else if many {
                let first = host.selections()[0];
                host.select(&[first]);
            }
            return busy || many || key != Key::Escape;
        }
        self.pending.push(key);
        let visual = self.mode != Mode::Normal;
        match parse(&self.pending, visual) {
            Ok(parsed) => {
                let keys = std::mem::take(&mut self.pending);
                self.vim_run(parsed, keys, host);
                true
            }
            Err(Stop::More) => true,
            Err(Stop::Unknown) => {
                let begun = self.pending.len() > 1;
                self.pending.clear();
                // The other keys do what they do elsewhere.
                begun || matches!(key, Key::Char(_) | Key::Enter | Key::Backspace)
            }
        }
    }

    /// Follows what the mouse or a command has selected.
    fn vim_sync(&mut self, host: &mut dyn Host) {
        let all = host.selections();
        if self.mode != Mode::Normal && all == self.shown {
            return;
        }
        if all.iter().any(|selection| !selection.range().is_empty()) {
            self.mode = Mode::Visual;
            self.take_selections(host);
        } else {
            self.mode = Mode::Normal;
            self.visual.clear();
            self.shown.clear();
        }
    }

    fn take_selections(&mut self, host: &dyn Host) {
        let text = host.text();
        let all = host.selections();
        let ends = all.iter().map(|selection| {
            if selection.focus > selection.anchor {
                (selection.anchor, prev(text, selection.focus))
            } else {
                (
                    prev(text, selection.anchor).max(selection.focus),
                    selection.focus,
                )
            }
        });
        self.visual = ends.collect();
        self.shown = all;
    }

    /// Selects what the visual mode covers.
    fn show_visual(&mut self, host: &mut dyn Host) {
        let text = host.text();
        let selections = match self.mode {
            Mode::VisualBlock => block(text, self.visual[0]),
            mode => {
                let each = self.visual.iter().map(|&(anchor, cursor)| {
                    let (first, last) = (anchor.min(cursor), anchor.max(cursor));
                    let range = if mode == Mode::VisualLine {
                        line_start(text, first)..next(text, line_end(text, last))
                    } else {
                        first..next(text, last)
                    };
                    if anchor <= cursor {
                        Selection {
                            anchor: range.start,
                            focus: range.end,
                        }
                    } else {
                        Selection {
                            anchor: range.end,
                            focus: range.start,
                        }
                    }
                });
                each.collect()
            }
        };
        host.select(&selections);
        self.shown = host.selections();
        // Selections that touched each other are one now.
        if self.mode != Mode::VisualBlock && self.shown.len() != self.visual.len() {
            self.take_selections(host);
        }
    }

    fn end_visual(&mut self) {
        if self.mode != Mode::Normal {
            self.last_visual = Some((self.mode, self.visual.clone()));
        }
        self.mode = Mode::Normal;
        self.visual.clear();
        self.shown.clear();
    }

    fn leave_visual(&mut self, host: &mut dyn Host) {
        let cursors: Vec<_> = self.visual.iter().map(|(_, cursor)| *cursor).collect();
        self.end_visual();
        self.put_cursors(cursors, host);
    }

    fn put_cursors(&mut self, cursors: Vec<usize>, host: &mut dyn Host) {
        let text = host.text();
        let carets = cursors
            .into_iter()
            .map(|at| Selection::caret(on_char(text, text.floor_char_boundary(at))));
        let carets: Vec<_> = carets.collect();
        if !carets.is_empty() {
            host.select(&carets);
        }
    }

    pub(super) fn vim_go_to(&mut self, at: usize, host: &mut dyn Host) {
        self.vim_sync(host);
        self.goal = None;
        if self.mode == Mode::Normal {
            return self.put_cursors(vec![at], host);
        }
        if let Some(main) = self.visual.first_mut() {
            main.1 = at;
        }
        self.show_visual(host);
    }

    /// Where a motion leads from `at`. `op` is whether an operator is before it.
    fn go(
        &mut self,
        motion: Motion,
        at: usize,
        count: Option<usize>,
        op: bool,
        host: &dyn Host,
    ) -> Option<usize> {
        let text = host.text();
        let times = count.unwrap_or(1);
        let repeat = |step: &dyn Fn(usize) -> usize| {
            let mut to = at;
            for _ in 0..times {
                let next = step(to);
                if next == to {
                    break;
                }
                to = next;
            }
            to
        };
        let vertical = |down: bool, lines: usize, goal: usize| {
            let line = host.lines_away(at, lines, down);
            motion::at_column(text, line, goal)
        };
        let goal = self.goal.unwrap_or_else(|| motion::column(text, at));
        let to = match motion {
            Motion::Left => repeat(&|at| prev(text, at)).max(line_start(text, at)),
            Motion::Right => repeat(&|at| next(text, at)).min(line_end(text, at)),
            Motion::Up | Motion::Down => {
                let down = motion == Motion::Down;
                let last = motion::lines_away(text, at, 1, down) == line_start(text, at);
                if op && last {
                    return None;
                }
                vertical(down, times, goal)
            }
            Motion::Page(down, whole) => {
                let page = host.page().max(2);
                let lines = if whole { page } else { page / 2 };
                vertical(down, lines * times, goal)
            }
            Motion::LineUp | Motion::LineDown => {
                let down = motion == Motion::LineDown;
                motion::first_nonblank(text, motion::lines_away(text, at, times, down))
            }
            Motion::ThisLine => {
                motion::first_nonblank(text, motion::lines_away(text, at, times - 1, true))
            }
            Motion::Start => line_start(text, at),
            Motion::FirstChar => motion::first_nonblank(text, at),
            Motion::End => {
                let line = motion::lines_away(text, at, times - 1, true);
                on_char(text, line_end(text, line))
            }
            Motion::Column => motion::at_column(text, line_start(text, at), times - 1),
            Motion::Word(big) => repeat(&|at| motion::word_next(text, at, big)),
            Motion::WordEnd(big) => repeat(&|at| motion::word_end(text, at, big)),
            Motion::WordBack(big) => repeat(&|at| motion::word_back(text, at, big)),
            Motion::WordEndBack(big) => repeat(&|at| motion::word_end_back(text, at, big)),
            Motion::FirstLine => motion::first_nonblank(text, motion::line(text, times - 1)),
            Motion::LastLine => {
                let line = count.map_or(line_start(text, text.len()), |count| {
                    motion::line(text, count - 1)
                });
                motion::first_nonblank(text, line)
            }
            Motion::Paragraph(down) => repeat(&|at| motion::paragraph(text, at, down)),
            Motion::Find(find) => {
                self.find = Some(find);
                find.from(text, at, times, false, false)?
            }
            Motion::FindAgain(reversed) => {
                let find = self.find?;
                let find = if reversed { find.reversed() } else { find };
                find.from(text, at, times, true, false)?
            }
            Motion::Bracket => motion::matching_bracket(text, at)?,
        };
        Some(to)
    }

    fn vim_run(&mut self, parsed: Parsed, keys: Vec<Key>, host: &mut dyn Host) {
        let Parsed {
            register,
            count,
            action,
        } = parsed;
        let times = count.unwrap_or(1).max(1);
        let visual = self.mode != Mode::Normal;
        let changes = match action {
            Action::Operate(op, _) => op != Op::Yank,
            Action::Insert(_)
            | Action::Paste(_)
            | Action::Replace(_)
            | Action::SwapCase
            | Action::Join
            | Action::Add(_) => true,
            _ => false,
        };
        if changes && !self.replaying {
            self.repeat = Some(Repeat {
                keys,
                selected: visual.then(|| self.amount(host.text())),
                inserted: None,
            });
        }
        if !matches!(
            action,
            Action::Move(Motion::Up | Motion::Down | Motion::Page(..) | Motion::End)
        ) {
            self.goal = None;
        }
        match action {
            Action::Move(motion) => self.vim_move(motion, count, host),
            Action::Operate(op, target) => {
                if let Some(parts) = self.parts(op, target, count, host) {
                    let times = if visual { times } else { 1 };
                    self.operate(op, parts, register, times, host);
                }
            }
            Action::Insert(place) => self.vim_insert(place, times, host),
            Action::Paste(after) => self.vim_paste(after, register, times, host),
            Action::Replace(char) => self.replace_chars(char, times, host),
            Action::SwapCase => {
                let text = host.text();
                let edits = host.selections().into_iter().map(|selection| {
                    let at = selection.focus;
                    let end = (0..times).fold(at, |at, _| next(text, at));
                    let end = end.min(line_end(text, at));
                    let new = with_case(&text[at..end], None);
                    Edit {
                        range: at..end,
                        select: new.len()..new.len(),
                        text: new,
                    }
                });
                let edits = edits.collect();
                host.change(change(edits));
                self.settle(host);
            }
            Action::Join => {
                if !visual && times > 2 {
                    let text = host.text();
                    let lines = host.selections().into_iter().map(|selection| Selection {
                        anchor: selection.focus,
                        focus: motion::lines_away(text, selection.focus, times - 1, true) + 1,
                    });
                    let lines: Vec<_> = lines.collect();
                    host.select(&lines);
                }
                self.end_visual();
                host.run(Command::JoinLines);
                self.settle(host);
            }
            Action::Add(up) => {
                self.end_visual();
                let by = if up { times as i64 } else { -(times as i64) };
                add(by, host);
                self.settle(host);
            }
            Action::Undo | Action::Redo => {
                self.end_visual();
                for _ in 0..times {
                    if action == Action::Undo {
                        host.undo();
                    } else {
                        host.redo();
                    }
                }
                self.settle(host);
            }
            Action::Repeat => self.replay(times, host),
            Action::Visual(mode) if self.mode == mode => self.leave_visual(host),
            Action::Visual(mode) => {
                if !visual {
                    let carets = host.selections().into_iter().map(|s| (s.focus, s.focus));
                    self.visual = carets.collect();
                }
                self.mode = mode;
                if mode == Mode::VisualBlock {
                    self.visual.truncate(1);
                }
                self.show_visual(host);
            }
            Action::Reselect => {
                if let Some((mode, ends)) = self.last_visual.clone() {
                    let text = host.text();
                    let place = |at: usize| text.floor_char_boundary(at);
                    self.visual = ends.iter().map(|&(a, b)| (place(a), place(b))).collect();
                    self.mode = mode;
                    self.show_visual(host);
                }
            }
            Action::SwapEnds => {
                for (anchor, cursor) in &mut self.visual {
                    std::mem::swap(anchor, cursor);
                }
                self.show_visual(host);
            }
            Action::Select(key, around) => {
                let text = host.text();
                let mut lines = false;
                for (anchor, cursor) in &mut self.visual {
                    if let Some(found) = object::find(text, *cursor, key, around) {
                        lines |= found.lines;
                        *anchor = found.range.start;
                        *cursor = prev(text, found.range.end).max(found.range.start);
                    }
                }
                self.mode = if lines {
                    Mode::VisualLine
                } else {
                    Mode::Visual
                };
                self.show_visual(host);
            }
            Action::Run(command) => host.run(command),
            Action::Ask(asked) => self.vim_ask(asked, times, host),
        }
    }

    fn vim_ask(&mut self, asked: Asked, count: usize, host: &mut dyn Host) {
        let ask = match asked {
            Asked::Command => Ask::Command {
                selected: self.mode != Mode::Normal,
            },
            Asked::Search(backward) => Ask::Search { backward },
            Asked::Next(backward) => Ask::Next { backward, count },
            Asked::Word(backward) => {
                let text = host.text();
                let at = self.cursors(text, &host.selections())[0];
                let end = line_end(text, at);
                let is_word = |c: char| c.is_alphanumeric() || c == '_';
                let Some(offset) = text[at..end].find(is_word) else {
                    return;
                };
                let Some(word) = crate::lines::word_at(text, at + offset) else {
                    return;
                };
                Ask::Word {
                    text: text[word].to_owned(),
                    backward,
                }
            }
            Asked::Hover => Ask::Hover,
            Asked::SaveAndClose => Ask::SaveAndClose,
            Asked::CloseWithoutSaving => Ask::CloseWithoutSaving,
        };
        host.ask(ask);
    }

    /// Puts the cursors on characters after a change.
    fn settle(&mut self, host: &mut dyn Host) {
        let cursors = host.selections().iter().map(|s| s.range().start).collect();
        self.put_cursors(cursors, host);
    }

    fn vim_move(&mut self, motion: Motion, count: Option<usize>, host: &mut dyn Host) {
        let vertical = matches!(motion, Motion::Up | Motion::Down | Motion::Page(..));
        let text_end = motion == Motion::End;
        if self.mode != Mode::Normal {
            let mut ends = self.visual.clone();
            for (_, cursor) in &mut ends {
                if vertical && self.goal.is_none() && self.visual.len() == 1 {
                    self.goal = Some(motion::column(host.text(), *cursor));
                }
                *cursor = self
                    .go(motion, *cursor, count, false, host)
                    .unwrap_or(*cursor);
            }
            self.visual = ends;
            self.goal = if text_end {
                Some(usize::MAX)
            } else {
                self.goal
            };
            return self.show_visual(host);
        }
        let all = host.selections();
        if vertical && self.goal.is_none() && all.len() == 1 {
            self.goal = Some(motion::column(host.text(), all[0].focus));
        }
        let mut cursors = Vec::with_capacity(all.len());
        for selection in all {
            let at = selection.focus;
            cursors.push(self.go(motion, at, count, false, host).unwrap_or(at));
        }
        self.goal = if text_end {
            Some(usize::MAX)
        } else {
            self.goal
        };
        self.put_cursors(cursors, host);
    }

    /// The text that an operator is for.
    fn parts(
        &mut self,
        op: Op,
        target: Target,
        count: Option<usize>,
        host: &dyn Host,
    ) -> Option<Vec<Part>> {
        let text = host.text();
        if target == Target::Selected {
            if self.mode == Mode::VisualLine {
                let ends = self.visual.iter();
                return Some(ends.map(|&(a, b)| whole_lines(text, a, b)).collect());
            }
            let selected = self.shown.iter().map(|selection| Part {
                range: selection.range(),
                lines: false,
            });
            return Some(selected.collect());
        }
        let mut parts = Vec::new();
        for selection in host.selections() {
            let at = selection.focus;
            let part = match target {
                Target::Lines => {
                    let count = count.unwrap_or(1).max(1);
                    whole_lines(text, at, motion::lines_away(text, at, count - 1, true))
                }
                Target::Object(key, around) => {
                    let found = object::find(text, at, key, around)?;
                    Part {
                        range: found.range,
                        lines: found.lines,
                    }
                }
                Target::Motion(motion) => self.motion_part(op, motion, at, count, host)?,
                Target::Selected => return None,
            };
            parts.push(part);
        }
        Some(parts)
    }

    fn motion_part(
        &mut self,
        op: Op,
        motion: Motion,
        at: usize,
        count: Option<usize>,
        host: &dyn Host,
    ) -> Option<Part> {
        let text = host.text();
        let part = |range| Part {
            range,
            lines: false,
        };
        if let Motion::Word(big) = motion {
            let class = |at| motion::char_at(text, at).map(|char| motion::class(char, big));
            // Changing a word leaves the space after it.
            if op == Op::Change && class(at).is_some_and(|c| c != motion::Class::Space) {
                let mut end = at;
                for index in 0..count.unwrap_or(1) {
                    if index > 0 || class(next(text, end)) == class(end) {
                        end = motion::word_end(text, end, big);
                    }
                }
                return Some(part(at..next(text, end)));
            }
            let to = self.go(motion, at, count, true, host)?;
            // The last word of a line doesn't take the line break along.
            let words = text[at..to].trim_end().len();
            let rest = &text[at + words..to];
            let end = rest.find('\n').map_or(to, |newline| at + words + newline);
            return Some(part(at..end));
        }
        let to = self.go(motion, at, count, true, host)?;
        let kind = match motion {
            Motion::FindAgain(reversed) => {
                let forward = self.find.is_some_and(|find| find.forward != reversed);
                Motion::Find(Find {
                    forward,
                    ..self.find?
                })
                .kind()
            }
            motion => motion.kind(),
        };
        let (first, last) = (at.min(to), at.max(to));
        Some(match kind {
            Kind::Lines => whole_lines(text, first, last),
            Kind::Exclusive => part(first..last),
            // An empty line has nothing to include.
            Kind::Inclusive if last == line_end(text, last) => part(first..last),
            Kind::Inclusive => part(first..next(text, last)),
        })
    }

    fn operate(
        &mut self,
        op: Op,
        parts: Vec<Part>,
        register: Option<char>,
        times: usize,
        host: &mut dyn Host,
    ) {
        let block = self.mode == Mode::VisualBlock;
        let visual = self.mode != Mode::Normal;
        let lines = parts.iter().any(|part| part.lines);
        let before: Vec<_> = host.selections().iter().map(|s| s.focus).collect();
        self.end_visual();
        let text = host.text();
        if matches!(op, Op::Delete | Op::Change | Op::Yank) {
            let copied = parts.iter().map(|part| {
                let mut copied = text[part.range.clone()].to_owned();
                if part.lines {
                    copied.push('\n');
                }
                copied
            });
            let copied = Register {
                parts: copied.collect(),
                lines,
            };
            self.store(register, op == Op::Yank, copied, host);
        }
        let text = host.text();
        match op {
            Op::Yank => {
                let places = parts.iter().enumerate().map(|(index, part)| {
                    let own = before.get(index).copied().unwrap_or_default();
                    let same_line = line_start(text, own) == part.range.start;
                    if part.lines && !visual && same_line {
                        own
                    } else {
                        part.range.start
                    }
                });
                let places = places.collect();
                self.put_cursors(places, host);
            }
            Op::Delete => {
                let edits = parts.into_iter().map(|part| {
                    let Range { start, end } = part.range;
                    let range = match part.lines {
                        true if end < text.len() => start..end + 1,
                        // The last line takes the line break before it along.
                        true => start.saturating_sub(1)..end,
                        false => start..end,
                    };
                    Edit {
                        range,
                        text: String::new(),
                        select: 0..0,
                    }
                });
                let edits = edits.collect();
                host.change(change(edits));
                if lines {
                    self.settle_on_text(host);
                } else {
                    self.settle(host);
                }
            }
            Op::Change => {
                let edits = parts.into_iter().map(|part| {
                    let start = part.range.start;
                    let indent = if part.lines {
                        let first = motion::first_nonblank(text, start);
                        text[start..first].to_owned()
                    } else {
                        String::new()
                    };
                    Edit {
                        range: part.range,
                        select: indent.len()..indent.len(),
                        text: indent,
                    }
                });
                let edits = edits.collect();
                host.change(change(edits));
                return self.start_insert(1, false, host);
            }
            Op::Case(case) => {
                let edits = parts.into_iter().map(|part| Edit {
                    text: with_case(&text[part.range.clone()], case),
                    range: part.range,
                    select: 0..0,
                });
                let edits = edits.collect();
                host.change(change(edits));
                self.settle(host);
            }
            Op::Indent(_) | Op::Comment => {
                let ranges: Vec<_> = parts
                    .iter()
                    .map(|part| Selection {
                        anchor: part.range.start,
                        focus: part.range.end,
                    })
                    .collect();
                host.select(&ranges);
                let command = match op {
                    Op::Indent(true) => Command::IndentLines,
                    Op::Indent(false) => Command::OutdentLines,
                    _ => Command::ToggleComment,
                };
                let times = if op == Op::Comment { 1 } else { times };
                for _ in 0..times {
                    host.run(command);
                }
                self.settle_on_text(host);
            }
        }
        if block {
            let first = host.selections().into_iter().min_by_key(|s| s.focus);
            host.select(&first.into_iter().collect::<Vec<_>>());
        }
    }

    fn settle_on_text(&mut self, host: &mut dyn Host) {
        let text = host.text();
        let places = host
            .selections()
            .into_iter()
            .map(|selection| motion::first_nonblank(text, selection.range().start));
        let places = places.collect();
        self.put_cursors(places, host);
    }

    fn vim_insert(&mut self, place: Place, count: usize, host: &mut dyn Host) {
        let visual = self.mode != Mode::Normal;
        let text = host.text();
        let carets = host.selections().into_iter().map(|selection| {
            let at = selection.focus;
            let range = selection.range();
            Selection::caret(match place {
                Place::Before if visual => range.start,
                Place::After if visual => {
                    let end = range.end;
                    // Lines end before their line break.
                    let whole = end > range.start && text[..end].ends_with('\n');
                    if whole { end - 1 } else { end }
                }
                Place::Before | Place::Below | Place::Above => at,
                Place::After => next(text, at).min(line_end(text, at)),
                Place::FirstChar => motion::first_nonblank(text, at),
                Place::End => line_end(text, at),
            })
        });
        let carets: Vec<_> = carets.collect();
        self.end_visual();
        host.select(&carets);
        let count = match place {
            Place::Below | Place::Above => {
                host.run(if place == Place::Below {
                    Command::InsertLineBelow
                } else {
                    Command::InsertLineAbove
                });
                1
            }
            _ => count,
        };
        self.start_insert(count, false, host);
    }

    fn vim_paste(&mut self, after: bool, name: Option<char>, count: usize, host: &mut dyn Host) {
        let Some(register) = self.stored(name).cloned() else {
            return;
        };
        let visual = self.mode != Mode::Normal;
        if visual {
            let Some(parts) = self.parts(Op::Delete, Target::Selected, None, host) else {
                return;
            };
            self.end_visual();
            let text = host.text();
            let total = parts.len();
            let old = Register {
                parts: parts
                    .iter()
                    .map(|part| {
                        let end = if part.lines { "\n" } else { "" };
                        format!("{}{end}", &text[part.range.clone()])
                    })
                    .collect(),
                lines: parts.iter().any(|part| part.lines),
            };
            let edits = parts.into_iter().enumerate().map(|(index, part)| {
                let new = register.part(index, total).repeat(count);
                let new = match (register.lines, part.lines) {
                    (true, true) => new.trim_end_matches('\n').to_owned(),
                    (true, false) => format!("\n{new}"),
                    _ => new,
                };
                let last = prev(&new, new.len());
                Edit {
                    range: part.range,
                    select: last..last,
                    text: new,
                }
            });
            let edits = edits.collect();
            if after {
                self.store(None, false, old, host);
            }
            host.change(change(edits));
            return self.settle(host);
        }
        let text = host.text();
        let all = host.selections();
        let total = all.len();
        let edits = all.into_iter().enumerate().map(|(index, selection)| {
            let at = selection.focus;
            let new = register.part(index, total).repeat(count);
            if register.lines {
                let new = new.strip_suffix('\n').unwrap_or(&new);
                let indent = new.len() - new.trim_start_matches([' ', '\t']).len();
                let (at, new, first) = if after {
                    (line_end(text, at), format!("\n{new}"), indent + 1)
                } else {
                    (line_start(text, at), format!("{new}\n"), indent)
                };
                return Edit {
                    range: at..at,
                    text: new,
                    select: first..first,
                };
            }
            let at = if after {
                next(text, at).min(line_end(text, at))
            } else {
                at
            };
            // On the last character, or on the first when there are several lines.
            let place = if new.contains('\n') {
                0
            } else {
                prev(&new, new.len())
            };
            Edit {
                range: at..at,
                text: new,
                select: place..place,
            }
        });
        let edits = edits.collect();
        host.change(change(edits));
        self.settle(host);
    }

    fn replace_chars(&mut self, char: char, count: usize, host: &mut dyn Host) {
        let visual = self.mode != Mode::Normal;
        let text = host.text();
        let mut edits = Vec::new();
        for selection in host.selections() {
            let range = if visual {
                selection.range()
            } else {
                let at = selection.focus;
                let end = (0..count).fold(at, |at, _| next(text, at));
                if end > line_end(text, at) || at == end {
                    return;
                }
                at..end
            };
            let new: String = if char == '\n' && !visual {
                "\n".into()
            } else {
                let old = text[range.clone()].chars();
                old.map(|old| if old == '\n' { old } else { char })
                    .collect()
            };
            let place = if visual { 0 } else { prev(&new, new.len()) };
            edits.push(Edit {
                range,
                text: new,
                select: place..place,
            });
        }
        self.end_visual();
        host.change(change(edits));
        self.settle(host);
    }

    /// How much is selected, to select as much again.
    fn amount(&self, text: &str) -> (bool, usize) {
        let (anchor, cursor) = self.visual.first().copied().unwrap_or_default();
        let (first, last) = (anchor.min(cursor), anchor.max(cursor));
        if self.mode == Mode::VisualLine {
            (true, text[first..last].matches('\n').count())
        } else {
            (false, text[first..last].chars().count())
        }
    }

    pub(super) fn select_amount(&mut self, lines: bool, amount: usize, host: &mut dyn Host) {
        let text = host.text();
        let carets = host.selections().into_iter().map(|selection| {
            let at = selection.focus;
            let to = if lines {
                motion::lines_away(text, at, amount, true)
            } else {
                (0..amount).fold(at, |at, _| next(text, at))
            };
            (at, to)
        });
        self.visual = carets.collect();
        self.mode = if lines {
            Mode::VisualLine
        } else {
            Mode::Visual
        };
        self.show_visual(host);
    }
}

/// Adds to the number at each cursor.
pub(super) fn add(by: i64, host: &mut dyn Host) {
    let text = host.text();
    let mut edits = Vec::new();
    for selection in host.selections() {
        let Some((range, new)) = add_to_number(text, selection.range().start, by) else {
            continue;
        };
        let last = prev(&new, new.len());
        edits.push(Edit {
            range,
            text: new,
            select: last..last,
        });
    }
    if !edits.is_empty() {
        let change: Change = change(edits);
        host.change(change);
    }
}

/// The part of each line between the columns of two places. The line of the cursor is first.
fn block(text: &str, (anchor, cursor): (usize, usize)) -> Vec<Selection> {
    let (a, b) = (motion::column(text, anchor), motion::column(text, cursor));
    let (from, to) = (a.min(b), a.max(b));
    let last = line_start(text, anchor.max(cursor));
    let mut line = line_start(text, anchor.min(cursor));
    let mut all = Vec::new();
    loop {
        let start = motion::at_column(text, line, from);
        // Shorter lines have nothing in the block.
        if motion::column(text, start) == from {
            let own = line == line_start(text, cursor);
            let selection = Selection {
                anchor: start,
                focus: motion::at_column(text, line, to + 1),
            };
            all.insert(if own { 0 } else { all.len() }, selection);
        }
        if line == last {
            return all;
        }
        line = line_end(text, line) + 1;
    }
}
