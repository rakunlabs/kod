//! The keys of Helix. A selection always covers at least the character of its cursor.

use std::ops::Range;

use super::motion::{self, Find, line_end, line_start, next, prev};
use super::{
    Ask, Edit, Host, Key, Modal, Mode, NOWHERE, Reader, Register, Repeat, Stop, change, cursor,
    object, vim, with_case,
};
use crate::command::Command;
use crate::lines::{Case, Selection};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    Start,
    FirstChar,
    End,
    FirstLine,
    LastLine,
    Page(bool, bool),
    Paragraph(bool),
    Bracket,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    /// Puts the cursor there.
    Move(Motion),
    /// These select what they go over.
    Word(bool),
    WordEnd(bool),
    WordBack(bool),
    Find(Find),
    Line,
    WholeLines,
    All,
    Collapse,
    Flip,
    KeepFirst,
    DropFirst,
    Rotate(bool),
    CopyDown(bool),
    SplitLines,
    Trim,
    Object(char, bool),
    Surround(char),
    ReplaceSurround(char, char),
    DeleteSurround(char),
    Delete {
        yank: bool,
    },
    Change {
        yank: bool,
    },
    Yank,
    Paste(bool),
    ReplacePaste,
    Replace(char),
    Case(Option<Case>),
    Join,
    Add(bool),
    Insert,
    Append,
    InsertLineStart,
    InsertLineEnd,
    Open(bool),
    Undo,
    Redo,
    Repeat,
    SelectMode,
    Run(Command),
    Command,
    Search(bool),
    Next(bool),
    Star,
    Pattern(bool),
    Hover,
}

fn parse(keys: &[Key]) -> Result<(Option<char>, Option<usize>, Action), Stop> {
    let mut reader = Reader { keys };
    let first = reader.count();
    let register = reader.register()?;
    let count = first.or(reader.count());
    let key = reader.next()?;
    let find = |reader: &mut Reader, forward, till| {
        Ok(Action::Find(Find {
            char: reader.char()?,
            forward,
            till,
        }))
    };
    let action = match key {
        Key::Char('h') | Key::Left => Action::Move(Motion::Left),
        Key::Char('l') | Key::Right => Action::Move(Motion::Right),
        Key::Char('j') | Key::Down => Action::Move(Motion::Down),
        Key::Char('k') | Key::Up => Action::Move(Motion::Up),
        Key::Home => Action::Move(Motion::Start),
        Key::End => Action::Move(Motion::End),
        Key::Char('G') => Action::Move(if count.is_some() {
            Motion::FirstLine
        } else {
            Motion::LastLine
        }),
        Key::Ctrl('d') => Action::Move(Motion::Page(true, false)),
        Key::Ctrl('u') => Action::Move(Motion::Page(false, false)),
        Key::Ctrl('f') | Key::PageDown => Action::Move(Motion::Page(true, true)),
        Key::Ctrl('b') | Key::PageUp => Action::Move(Motion::Page(false, true)),
        Key::Char(char @ ('w' | 'W')) => Action::Word(char == 'W'),
        Key::Char(char @ ('e' | 'E')) => Action::WordEnd(char == 'E'),
        Key::Char(char @ ('b' | 'B')) => Action::WordBack(char == 'B'),
        Key::Char('f') => find(&mut reader, true, false)?,
        Key::Char('t') => find(&mut reader, true, true)?,
        Key::Char('F') => find(&mut reader, false, false)?,
        Key::Char('T') => find(&mut reader, false, true)?,
        Key::Char('x') => Action::Line,
        Key::Char('X') => Action::WholeLines,
        Key::Char('%') => Action::All,
        Key::Char(';') => Action::Collapse,
        Key::Alt(';') => Action::Flip,
        Key::Char(',') => Action::KeepFirst,
        Key::Alt(',') => Action::DropFirst,
        Key::Char('(') => Action::Rotate(false),
        Key::Char(')') => Action::Rotate(true),
        Key::Char('C') => Action::CopyDown(true),
        Key::Alt('C') => Action::CopyDown(false),
        Key::Alt('s') => Action::SplitLines,
        Key::Char('_') => Action::Trim,
        Key::Char('d') | Key::Delete => Action::Delete { yank: true },
        Key::Alt('d') => Action::Delete { yank: false },
        Key::Char('c') => Action::Change { yank: true },
        Key::Alt('c') => Action::Change { yank: false },
        Key::Char('y') => Action::Yank,
        Key::Char('p') => Action::Paste(true),
        Key::Char('P') => Action::Paste(false),
        Key::Char('R') => Action::ReplacePaste,
        Key::Char('r') => Action::Replace(reader.char()?),
        Key::Char('~') => Action::Case(None),
        Key::Char('`') => Action::Case(Some(Case::Lower)),
        Key::Alt('`') => Action::Case(Some(Case::Upper)),
        Key::Char('J') => Action::Join,
        Key::Char('>') => Action::Run(Command::IndentLines),
        Key::Char('<') => Action::Run(Command::OutdentLines),
        Key::Char('=') => Action::Run(Command::Format),
        Key::Ctrl('c') => Action::Run(Command::ToggleComment),
        Key::Ctrl('a') => Action::Add(true),
        Key::Ctrl('x') => Action::Add(false),
        Key::Char('i') => Action::Insert,
        Key::Char('a') => Action::Append,
        Key::Char('I') => Action::InsertLineStart,
        Key::Char('A') => Action::InsertLineEnd,
        Key::Char('o') => Action::Open(true),
        Key::Char('O') => Action::Open(false),
        Key::Char('u') => Action::Undo,
        Key::Char('U') => Action::Redo,
        Key::Char('.') => Action::Repeat,
        Key::Char('v') => Action::SelectMode,
        Key::Char(':') => Action::Command,
        Key::Char('/') => Action::Search(false),
        Key::Char('?') => Action::Search(true),
        Key::Char('n') => Action::Next(false),
        Key::Char('N') => Action::Next(true),
        Key::Char('*') => Action::Star,
        Key::Char('s') => Action::Pattern(false),
        Key::Char('S') => Action::Pattern(true),
        Key::Ctrl('o') => Action::Run(Command::GoBack),
        Key::Ctrl('i') => Action::Run(Command::GoForward),
        Key::Char('g') => match reader.next()? {
            Key::Char('g') => Action::Move(Motion::FirstLine),
            Key::Char('e') => Action::Move(Motion::LastLine),
            Key::Char('h') => Action::Move(Motion::Start),
            Key::Char('l') => Action::Move(Motion::End),
            Key::Char('s') => Action::Move(Motion::FirstChar),
            Key::Char('j') => Action::Move(Motion::Down),
            Key::Char('k') => Action::Move(Motion::Up),
            Key::Char('d') => Action::Run(Command::GoToDefinition),
            Key::Char('r') => Action::Run(Command::FindReferences),
            Key::Char('n') => Action::Run(Command::NextTab),
            Key::Char('p') => Action::Run(Command::PreviousTab),
            _ => return Err(Stop::Unknown),
        },
        Key::Char('m') => match reader.next()? {
            Key::Char('m') => Action::Move(Motion::Bracket),
            Key::Char('i') => Action::Object(reader.char()?, false),
            Key::Char('a') => Action::Object(reader.char()?, true),
            Key::Char('s') => Action::Surround(reader.char()?),
            Key::Char('r') => Action::ReplaceSurround(reader.char()?, reader.char()?),
            Key::Char('d') => Action::DeleteSurround(reader.char()?),
            _ => return Err(Stop::Unknown),
        },
        Key::Char('[') | Key::Char(']') => match reader.next()? {
            Key::Char('p') => Action::Move(Motion::Paragraph(key == Key::Char(']'))),
            Key::Char('d') if key == Key::Char(']') => Action::Run(Command::NextProblem),
            _ => return Err(Stop::Unknown),
        },
        Key::Char(' ') => match reader.next()? {
            Key::Char('f') => Action::Run(Command::GoToFile),
            Key::Char('/') => Action::Run(Command::SearchFolder),
            Key::Char('?') => Action::Run(Command::ShowCommands),
            Key::Char('e') => Action::Run(Command::ToggleSidebar),
            Key::Char('r') => Action::Run(Command::Rename),
            Key::Char('a') => Action::Run(Command::FixProblem),
            Key::Char('h') => Action::Run(Command::FindReferences),
            Key::Char('d') => Action::Run(Command::NextProblem),
            Key::Char('c') => Action::Run(Command::ToggleComment),
            Key::Char('k') => Action::Hover,
            Key::Char('y') => Action::Yank,
            Key::Char('p') => Action::Paste(true),
            Key::Char('P') => Action::Paste(false),
            Key::Char('R') => Action::ReplacePaste,
            _ => return Err(Stop::Unknown),
        },
        _ => return Err(Stop::Unknown),
    };
    Ok((register, count, action))
}

fn forward(range: Range<usize>) -> Selection {
    Selection {
        anchor: range.start,
        focus: range.end,
    }
}

fn on(text: &str, at: usize) -> Selection {
    forward(at..next(text, at))
}

/// Keeps where the selection started and puts its cursor on another character.
fn extend(text: &str, selection: Selection, to: usize) -> Selection {
    let first = if selection.focus < selection.anchor {
        prev(text, selection.anchor)
    } else {
        selection.anchor
    };
    if to >= first {
        forward(first..next(text, to))
    } else {
        Selection {
            anchor: next(text, first),
            focus: to,
        }
    }
}

/// The whole lines of a selection, with the last line break.
fn lines_of(text: &str, selection: Selection) -> Range<usize> {
    let range = selection.range();
    let last = prev(text, range.end).max(range.start);
    line_start(text, range.start)..next(text, line_end(text, last))
}

impl Modal {
    pub(super) fn helix_key(&mut self, key: Key, host: &mut dyn Host) -> bool {
        cover(host);
        if matches!(key, Key::Escape | Key::Ctrl('[')) {
            let busy = !self.pending.is_empty() || self.mode != Mode::Normal;
            self.pending.clear();
            self.mode = Mode::Normal;
            return busy || key != Key::Escape;
        }
        self.pending.push(key);
        match parse(&self.pending) {
            Ok((register, count, action)) => {
                let keys = std::mem::take(&mut self.pending);
                self.helix_run(register, count, action, keys, host);
                true
            }
            Err(Stop::More) => true,
            Err(Stop::Unknown) => {
                let begun = self.pending.len() > 1;
                self.pending.clear();
                begun || matches!(key, Key::Char(_) | Key::Enter | Key::Backspace | Key::Tab)
            }
        }
    }

    pub(super) fn helix_go_to(&mut self, found: Range<usize>, host: &mut dyn Host) {
        let mut all = host.selections();
        if self.mode == Mode::Normal {
            all.truncate(1);
            all[0] = forward(found);
        } else {
            // Each match is another selection then.
            all.insert(0, forward(found));
        }
        host.select(&all);
    }

    fn helix_run(
        &mut self,
        register: Option<char>,
        count: Option<usize>,
        action: Action,
        keys: Vec<Key>,
        host: &mut dyn Host,
    ) {
        let times = count.unwrap_or(1).max(1);
        let changes = matches!(
            action,
            Action::Change { .. }
                | Action::Insert
                | Action::Append
                | Action::InsertLineStart
                | Action::InsertLineEnd
                | Action::Open(_)
        );
        if changes && !self.replaying {
            self.repeat = Some(Repeat {
                keys,
                selected: None,
                inserted: None,
            });
        }
        let vertical = Action::Move(Motion::Up) == action
            || Action::Move(Motion::Down) == action
            || matches!(action, Action::Move(Motion::Page(..)));
        if !vertical {
            self.goal = None;
        }
        match action {
            Action::Move(motion) => self.helix_move(motion, count, host),
            Action::Word(_) | Action::WordEnd(_) | Action::WordBack(_) => {
                self.select_words(action, times, host);
            }
            Action::Find(find) => {
                self.find = Some(find);
                let extends = self.mode != Mode::Normal;
                each(host, |text, selection| {
                    let at = cursor(text, selection);
                    let Some(to) = find.from(text, at, times, true, true) else {
                        return selection;
                    };
                    let from = if extends { selection } else { on(text, at) };
                    extend(text, from, to)
                });
            }
            Action::Line => each(host, |text, selection| {
                let mut range = lines_of(text, selection);
                let mut more = times;
                if range != selection.range() {
                    more -= 1;
                }
                for _ in 0..more {
                    range.end = next(text, line_end(text, range.end));
                }
                forward(range)
            }),
            Action::WholeLines => each(host, |text, selection| forward(lines_of(text, selection))),
            Action::All => {
                let all = forward(0..host.text().len());
                host.select(&[all]);
            }
            Action::Collapse => each(host, |text, selection| on(text, cursor(text, selection))),
            Action::Flip => each(host, |_, selection| Selection {
                anchor: selection.focus,
                focus: selection.anchor,
            }),
            Action::KeepFirst => {
                let first = host.selections()[0];
                host.select(&[first]);
            }
            Action::DropFirst => {
                let all = host.selections();
                if all.len() > 1 {
                    host.select(&all[1..]);
                }
            }
            Action::Rotate(forward) => {
                let mut all = host.selections();
                let main = all[0];
                all.sort_by_key(|selection| selection.range().start);
                let at = all.iter().position(|selection| *selection == main);
                let step = if forward {
                    times
                } else {
                    all.len() - times % all.len()
                };
                let to = (at.unwrap_or(0) + step) % all.len();
                all.swap(0, to);
                host.select(&all);
            }
            Action::CopyDown(down) => copy_selection(down, times, host),
            Action::SplitLines => {
                let text = host.text();
                let mut all = Vec::new();
                for selection in host.selections() {
                    let range = selection.range();
                    let mut start = range.start;
                    for line in text[range].split_inclusive('\n') {
                        let end = start + line.trim_end_matches('\n').len();
                        if end > start {
                            all.push(forward(start..end));
                        }
                        start += line.len();
                    }
                }
                if !all.is_empty() {
                    host.select(&all);
                }
            }
            Action::Trim => each(host, |text, selection| {
                let range = selection.range();
                let inside = &text[range.clone()];
                let start = range.start + inside.len() - inside.trim_start().len();
                let end = range.start + inside.trim_end().len();
                if start < end {
                    forward(start..end)
                } else {
                    selection
                }
            }),
            Action::Object(key, around) => each(host, |text, selection| {
                let found = object::find(text, cursor(text, selection), key, around);
                match found {
                    Some(found) if found.lines => {
                        forward(found.range.start..next(text, found.range.end))
                    }
                    Some(found) if !found.range.is_empty() => forward(found.range),
                    _ => selection,
                }
            }),
            Action::Surround(key) => {
                let (open, close) = object::brackets(key).unwrap_or((key, key));
                replace(host, |text, range| format!("{open}{}{close}", &text[range]));
                self.mode = Mode::Normal;
            }
            Action::ReplaceSurround(old, new) => {
                let (open, close) = object::brackets(new).unwrap_or((new, new));
                surround(old, &open.to_string(), &close.to_string(), host);
            }
            Action::DeleteSurround(old) => surround(old, "", "", host),
            Action::Delete { yank } | Action::Change { yank } => {
                let name = if yank { register } else { Some(NOWHERE) };
                self.yank(name, false, host);
                let whole = host.selections().iter().all(|selection| {
                    let range = selection.range();
                    let text = host.text();
                    range == lines_of(text, *selection) && text[range].ends_with('\n')
                });
                let changes = matches!(action, Action::Change { .. });
                replace(host, |text, range| {
                    if !(changes && whole) {
                        return String::new();
                    }
                    // Changing whole lines leaves an empty one with the indentation.
                    let first = motion::first_nonblank(text, range.start);
                    format!("{}\n", &text[range.start..first])
                });
                self.mode = Mode::Normal;
                if changes {
                    let text = host.text();
                    let carets = host.selections().into_iter().map(|selection| {
                        let end = selection.range().end;
                        Selection::caret(if whole { prev(text, end) } else { end })
                    });
                    let carets: Vec<_> = carets.collect();
                    host.select(&carets);
                    self.start_insert(1, false, host);
                }
            }
            Action::Yank => {
                self.yank(register, true, host);
                self.mode = Mode::Normal;
            }
            Action::Paste(after) => self.helix_paste(after, register, times, host),
            Action::ReplacePaste => {
                if let Some(register) = self.stored(register).cloned() {
                    let total = host.selections().len();
                    let mut index = 0;
                    replace(host, |_, _| {
                        index += 1;
                        register.part(index - 1, total).repeat(times)
                    });
                    self.mode = Mode::Normal;
                }
            }
            Action::Replace(char) => {
                replace(host, |text, range| {
                    let old = text[range].chars();
                    old.map(|old| if old == '\n' { old } else { char })
                        .collect()
                });
                self.mode = Mode::Normal;
            }
            Action::Case(case) => {
                replace(host, |text, range| with_case(&text[range], case));
                self.mode = Mode::Normal;
            }
            Action::Join => host.run(Command::JoinLines),
            Action::Add(up) => {
                let by = if up { times as i64 } else { -(times as i64) };
                each(host, |text, selection| {
                    Selection::caret(cursor(text, selection))
                });
                vim::add(by, host);
            }
            Action::Insert | Action::Append => {
                let append = action == Action::Append;
                each(host, |_, selection| {
                    let range = selection.range();
                    Selection::caret(if append { range.end } else { range.start })
                });
                self.start_insert(1, append, host);
            }
            Action::InsertLineStart | Action::InsertLineEnd => {
                each(host, |text, selection| {
                    let at = cursor(text, selection);
                    Selection::caret(if action == Action::InsertLineEnd {
                        line_end(text, at)
                    } else {
                        motion::first_nonblank(text, at)
                    })
                });
                self.start_insert(1, false, host);
            }
            Action::Open(below) => {
                each(host, |text, selection| {
                    Selection::caret(cursor(text, selection))
                });
                host.run(if below {
                    Command::InsertLineBelow
                } else {
                    Command::InsertLineAbove
                });
                self.start_insert(1, false, host);
            }
            Action::Undo | Action::Redo => {
                for _ in 0..times {
                    if action == Action::Undo {
                        host.undo();
                    } else {
                        host.redo();
                    }
                }
            }
            Action::Repeat => self.replay(times, host),
            Action::SelectMode => {
                self.mode = if self.mode == Mode::Normal {
                    Mode::Visual
                } else {
                    Mode::Normal
                };
            }
            Action::Run(command) => {
                let times = match command {
                    Command::IndentLines | Command::OutdentLines => times,
                    _ => 1,
                };
                for _ in 0..times {
                    host.run(command);
                }
            }
            Action::Command => host.ask(Ask::Command { selected: false }),
            Action::Search(backward) => host.ask(Ask::Search { backward }),
            Action::Next(backward) => host.ask(Ask::Next {
                backward,
                count: times,
            }),
            Action::Star => {
                let text = host.text()[host.selections()[0].range()].to_owned();
                host.ask(Ask::Word {
                    text,
                    backward: false,
                });
            }
            Action::Pattern(split) => host.ask(Ask::Pattern { split }),
            Action::Hover => host.ask(Ask::Hover),
        }
        if self.mode != Mode::Insert {
            cover(host);
        }
    }

    fn helix_move(&mut self, motion: Motion, count: Option<usize>, host: &mut dyn Host) {
        let times = count.unwrap_or(1).max(1);
        let page = host.page().max(2);
        let extends = self.mode != Mode::Normal;
        let all = host.selections();
        let text = host.text();
        let vertical = matches!(motion, Motion::Up | Motion::Down | Motion::Page(..));
        if vertical && self.goal.is_none() && all.len() == 1 {
            self.goal = Some(motion::column(text, cursor(text, all[0])));
        }
        let goal = self.goal;
        let moved = all.into_iter().map(|selection| {
            let at = cursor(text, selection);
            let vertical = |down, lines| {
                let line = motion::lines_away(text, at, lines, down);
                let column = goal.unwrap_or_else(|| motion::column(text, at));
                motion::at_column(text, line, column)
            };
            let repeat = |step: &dyn Fn(usize) -> usize| (0..times).fold(at, |at, _| step(at));
            let to = match motion {
                Motion::Left => repeat(&|at| prev(text, at)),
                Motion::Right => repeat(&|at| next(text, at)),
                Motion::Up => vertical(false, times),
                Motion::Down => vertical(true, times),
                Motion::Page(down, whole) => {
                    vertical(down, times * if whole { page } else { page / 2 })
                }
                Motion::Start => line_start(text, at),
                Motion::FirstChar => motion::first_nonblank(text, at),
                Motion::End => motion::on_char(text, line_end(text, at)),
                Motion::FirstLine => motion::line(text, times - 1),
                Motion::LastLine => line_start(text, text.len()),
                Motion::Paragraph(down) => repeat(&|at| motion::paragraph(text, at, down)),
                Motion::Bracket => motion::matching_bracket(text, at).unwrap_or(at),
            };
            if extends {
                extend(text, selection, to)
            } else {
                on(text, to)
            }
        });
        let moved: Vec<_> = moved.collect();
        host.select(&moved);
    }

    fn select_words(&mut self, action: Action, times: usize, host: &mut dyn Host) {
        let extends = self.mode != Mode::Normal;
        each(host, |text, selection| {
            let mut new = selection;
            for _ in 0..times {
                let at = cursor(text, new);
                let word = word(text, at, action);
                new = if extends {
                    extend(text, selection, cursor(text, word))
                } else {
                    word
                };
            }
            new
        });
    }

    fn yank(&mut self, name: Option<char>, yank: bool, host: &mut dyn Host) {
        let text = host.text();
        let parts: Vec<_> = host
            .selections()
            .iter()
            .map(|selection| text[selection.range()].to_owned())
            .collect();
        let lines = parts.iter().all(|part| part.ends_with('\n'));
        self.store(name, yank, Register { parts, lines }, host);
    }

    fn helix_paste(&mut self, after: bool, name: Option<char>, count: usize, host: &mut dyn Host) {
        let Some(register) = self.stored(name).cloned() else {
            return;
        };
        let text = host.text();
        let all = host.selections();
        let total = all.len();
        let edits = all.into_iter().enumerate().map(|(index, selection)| {
            let mut new = register.part(index, total).repeat(count);
            let range = selection.range();
            let at = match (register.lines, after) {
                (true, true) => lines_of(text, selection).end,
                (true, false) => line_start(text, range.start),
                (false, true) => range.end,
                (false, false) => range.start,
            };
            let mut start = 0;
            // The last line may have no line break to come after.
            if register.lines && after && at == text.len() && !text.ends_with('\n') {
                new = format!("\n{}", new.trim_end_matches('\n'));
                start = 1;
            }
            Edit {
                range: at..at,
                select: start..new.len(),
                text: new,
            }
        });
        let edits = edits.collect();
        host.change(change(edits));
        self.mode = Mode::Normal;
    }
}

/// Selects the character at each caret that selects nothing.
fn cover(host: &mut dyn Host) {
    let all = host.selections();
    if all.iter().any(|selection| selection.range().is_empty()) {
        each(host, |text, selection| {
            if selection.range().is_empty() {
                on(text, selection.focus)
            } else {
                selection
            }
        });
    }
}

fn each(host: &mut dyn Host, new: impl Fn(&str, Selection) -> Selection) {
    let text = host.text();
    let all = host.selections().into_iter();
    let all: Vec<_> = all.map(|selection| new(text, selection)).collect();
    host.select(&all);
}

/// Changes the text of each selection, and selects the new one.
fn replace(host: &mut dyn Host, mut new: impl FnMut(&str, Range<usize>) -> String) {
    let text = host.text();
    let edits = host.selections().into_iter().map(|selection| {
        let range = selection.range();
        let new = new(text, range.clone());
        Edit {
            range,
            select: 0..new.len(),
            text: new,
        }
    });
    let edits = edits.collect();
    host.change(change(edits));
}

fn word(text: &str, at: usize, action: Action) -> Selection {
    let class = |at: usize, big| motion::char_at(text, at).map(|char| motion::class(char, big));
    match action {
        Action::Word(big) => {
            let after = next(text, at);
            let mut start = if motion::word_next(text, at, big) == after {
                after
            } else {
                at
            };
            // Words don't go over the end of a line.
            while text[start..].starts_with('\n') {
                start += 1;
            }
            let end = motion::word_next(text, start, big).min(line_end(text, start));
            forward(start..end.max(next(text, start)))
        }
        Action::WordEnd(big) => {
            let after = next(text, at);
            let ends = class(at, big) != class(after, big);
            let mut start = if ends { after } else { at };
            while text[start..].starts_with('\n') {
                start += 1;
            }
            forward(start..next(text, motion::word_end(text, at, big)).max(start))
        }
        Action::WordBack(big) => {
            let starts = at == 0 || class(prev(text, at), big) != class(at, big);
            Selection {
                anchor: if starts { at } else { next(text, at) },
                focus: motion::word_back(text, at, big),
            }
        }
        _ => on(text, at),
    }
}

/// Adds the same columns of the next line that is long enough to each selection.
fn copy_selection(down: bool, times: usize, host: &mut dyn Host) {
    let text = host.text();
    let mut all = host.selections();
    for selection in all.clone() {
        let range = selection.range();
        let last = prev(text, range.end).max(range.start);
        if line_start(text, range.start) != line_start(text, last) {
            continue;
        }
        let (from, to) = (
            motion::column(text, range.start),
            motion::column(text, last),
        );
        let mut line = line_start(text, range.start);
        let mut left = times;
        while left > 0 {
            let beside = motion::lines_away(text, line, 1, down);
            if beside == line {
                break;
            }
            line = beside;
            let end = motion::at_column(text, line, to);
            if motion::column(text, end) == to {
                let start = motion::at_column(text, line, from);
                all.insert(0, forward(start..next(text, end)));
                left -= 1;
            }
        }
    }
    host.select(&all);
}

/// Puts other text in place of the brackets or quotes around each cursor.
fn surround(key: char, open: &str, close: &str, host: &mut dyn Host) {
    let text = host.text();
    let mut edits = Vec::new();
    for selection in host.selections() {
        let at = cursor(text, selection);
        let found = if object::brackets(key).is_some() {
            object::pair(text, at, key).map(|(open, close)| open..close + 1)
        } else {
            object::find(text, at, key, true).map(|found| found.range)
        };
        let Some(range) = found else { continue };
        let inside = &text[next(text, range.start)..prev(text, range.end)];
        let new = format!("{open}{inside}{close}");
        edits.push(Edit {
            range,
            select: 0..new.len(),
            text: new,
        });
    }
    if !edits.is_empty() {
        host.change(change(edits));
    }
}
