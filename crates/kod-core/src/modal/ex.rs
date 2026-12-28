//! The commands that are typed after a colon.

use std::ops::Range;

use super::motion;
use crate::lines::{Change, Selection};
use crate::search::{Options, Query};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ex {
    Write,
    WriteAll,
    /// With `force`, changes are lost.
    Close {
        force: bool,
    },
    Quit {
        force: bool,
    },
    WriteClose,
    WriteQuit,
    /// Counted from 1.
    Line(usize),
    Open(String),
    Substitute(Substitute),
    Format,
    NextTab,
    PreviousTab,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Substitute {
    lines: Lines,
    pattern: String,
    with: String,
    /// All matches of a line, instead of the first.
    all: bool,
    case: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lines {
    Own,
    All,
    Selected,
    /// Counted from 1.
    Some(usize, usize),
}

/// Before a command for the selected lines.
pub const SELECTED: &str = "'<,'>";

impl Ex {
    pub fn parse(typed: &str) -> Option<Self> {
        let typed = typed.trim();
        if let Ok(line) = typed.parse() {
            return Some(Self::Line(line));
        }
        if let Some(command) = Substitute::parse(typed) {
            return Some(Self::Substitute(command));
        }
        let (name, rest) = typed.split_once(' ').unwrap_or((typed, ""));
        Some(match name {
            "w" | "write" => Self::Write,
            "wa" | "wall" | "write-all" => Self::WriteAll,
            "q" | "quit" | "bd" | "bc" | "close" => Self::Close { force: false },
            "q!" | "quit!" | "bd!" | "bc!" => Self::Close { force: true },
            "qa" | "qall" | "quit-all" => Self::Quit { force: false },
            "qa!" | "qall!" | "quit-all!" => Self::Quit { force: true },
            "wq" | "x" | "write-quit" => Self::WriteClose,
            "wqa" | "xa" | "wqall" | "write-quit-all" => Self::WriteQuit,
            "e" | "edit" | "o" | "open" if !rest.trim().is_empty() => {
                Self::Open(rest.trim().to_owned())
            }
            "fmt" | "format" => Self::Format,
            "bn" | "bnext" | "tabn" | "tabnext" => Self::NextTab,
            "bp" | "bprevious" | "tabp" | "tabprevious" => Self::PreviousTab,
            _ => return None,
        })
    }

    pub fn title(&self) -> String {
        match self {
            Self::Write => "Save".into(),
            Self::WriteAll => "Save all files".into(),
            Self::Close { force: false } => "Close the tab".into(),
            Self::Close { force: true } => "Close the tab and lose its changes".into(),
            Self::Quit { force: false } => "Exit".into(),
            Self::Quit { force: true } => "Exit and lose all changes".into(),
            Self::WriteClose => "Save and close the tab".into(),
            Self::WriteQuit => "Save all files and exit".into(),
            Self::Line(line) => format!("Go to line {line}"),
            Self::Open(path) => format!("Open {path}"),
            Self::Format => "Format the file".into(),
            Self::NextTab => "Next tab".into(),
            Self::PreviousTab => "Previous tab".into(),
            Self::Substitute(command) => {
                let place = match command.lines {
                    Lines::Own => "in this line".to_owned(),
                    Lines::All => "in the file".into(),
                    Lines::Selected => "in the selected lines".into(),
                    Lines::Some(from, to) => format!("in lines {from} to {to}"),
                };
                format!("Replace {} with {} {place}", command.pattern, command.with)
            }
        }
    }
}

impl Substitute {
    /// Reads `%s/pattern/replacement/flags`.
    fn parse(typed: &str) -> Option<Self> {
        let at = typed.find(|c: char| c.is_ascii_alphabetic())?;
        let (lines, rest) = typed.split_at(at);
        let rest = rest.strip_prefix("substitute").or(rest.strip_prefix('s'))?;
        let mark = rest.chars().next().filter(char::is_ascii_punctuation)?;
        let mut parts = vec![String::new()];
        let mut chars = rest[1..].chars();
        while let Some(char) = chars.next() {
            let last = parts.last_mut()?;
            match char {
                '\\' => match chars.next() {
                    Some(next) if next == mark => last.push(next),
                    Some(next) => last.extend(['\\', next]),
                    None => last.push('\\'),
                },
                _ if char == mark => parts.push(String::new()),
                _ => last.push(char),
            }
        }
        let mut parts = parts.into_iter();
        let pattern = parts.next().filter(|pattern| !pattern.is_empty())?;
        let with = replacement(&parts.next().unwrap_or_default());
        let flags = parts.next().unwrap_or_default();
        let lines = match lines.trim() {
            "" => Lines::Own,
            "%" => Lines::All,
            SELECTED => Lines::Selected,
            some => {
                let (from, to) = some.split_once(',')?;
                Lines::Some(from.trim().parse().ok()?, to.trim().parse().ok()?)
            }
        };
        Some(Self {
            lines,
            pattern,
            with,
            all: flags.contains('g'),
            case: !flags.contains('i'),
        })
    }

    /// `None` when nothing matches.
    pub fn change(
        &self,
        text: &str,
        cursor: usize,
        selected: Range<usize>,
    ) -> Result<Option<Change>, String> {
        let options = Options {
            case: self.case,
            regex: true,
            ..Options::default()
        };
        let Some(query) = Query::new(&self.pattern, options)? else {
            return Ok(None);
        };
        let span = |from: usize, to: usize| {
            motion::line_start(text, from)..motion::line_end(text, to.max(from))
        };
        let range = match self.lines {
            Lines::Own => span(cursor, cursor),
            Lines::All => 0..text.len(),
            Lines::Selected => {
                let end = selected.end.max(selected.start + 1);
                span(selected.start, text.floor_char_boundary(end - 1))
            }
            Lines::Some(from, to) => {
                let line = |number: usize| motion::line(text, number.saturating_sub(1));
                span(line(from), line(to))
            }
        };
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        for found in query.find_all(text) {
            if found.start < range.start || found.end > range.end {
                continue;
            }
            let same_line = edits.last().is_some_and(|(last, _)| {
                motion::line_start(text, last.start) == motion::line_start(text, found.start)
            });
            if self.all || !same_line {
                let new = query.replacement(text, &found, &self.with);
                edits.push((found, new));
            }
        }
        let Some((last, _)) = edits.last() else {
            return Ok(None);
        };
        let before = &edits[..edits.len() - 1];
        let grown = before
            .iter()
            .map(|(range, new)| new.len() as isize - range.len() as isize);
        let caret = last.start.saturating_add_signed(grown.sum());
        Ok(Some(Change {
            edits,
            selections: vec![Selection::caret(caret)],
        }))
    }
}

/// Vim writes `\1` and `&` where kod has `$1` and `$&`.
fn replacement(with: &str) -> String {
    let mut out = String::new();
    let mut chars = with.chars();
    while let Some(char) = chars.next() {
        match char {
            '&' => out.push_str("$&"),
            '\\' => match chars.next() {
                Some(digit @ '0'..='9') => out.extend(['$', digit]),
                Some('&') => out.push('&'),
                Some('r') => out.push_str("\\n"),
                Some(other) => out.extend(['\\', other]),
                None => out.push_str("\\\\"),
            },
            _ => out.push(char),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_commands() {
        assert_eq!(Ex::parse(" 12 "), Some(Ex::Line(12)));
        assert_eq!(Ex::parse("w"), Some(Ex::Write));
        assert_eq!(Ex::parse("q!"), Some(Ex::Close { force: true }));
        assert_eq!(Ex::parse("e a b.rs"), Some(Ex::Open("a b.rs".into())));
        assert_eq!(Ex::parse("set x"), None);
        assert_eq!(Ex::parse("s"), None);
    }

    #[test]
    fn substitutes() {
        let text = "a1 a2\nA3 a4\na5";
        let run = |typed: &str, cursor| {
            let Some(Ex::Substitute(command)) = Ex::parse(typed) else {
                panic!("{typed}");
            };
            let Some(change) = command.change(text, cursor, 6..9).unwrap() else {
                return text.to_owned();
            };
            let mut new = text.to_owned();
            for (range, with) in change.edits.into_iter().rev() {
                new.replace_range(range, &with);
            }
            new
        };
        assert_eq!(run(r"s/a(\d)/\1&/", 0), "1a1 a2\nA3 a4\na5");
        assert_eq!(run("%s/a/b/g", 0), "b1 b2\nA3 b4\nb5");
        assert_eq!(run("%s/a/b/gi", 0), "b1 b2\nb3 b4\nb5");
        assert_eq!(run("'<,'>s/a/b", 0), "a1 a2\nA3 b4\na5");
        assert_eq!(run("2,3s#a#/#", 0), "a1 a2\nA3 /4\n/5");
        assert_eq!(run("s/x/y/", 0), text);
        let Some(Ex::Substitute(broken)) = Ex::parse("s/(/x/") else {
            panic!();
        };
        assert!(broken.change(text, 0, 0..0).is_err());
    }
}
