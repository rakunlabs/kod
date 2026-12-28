//! Where moves lead. All places are bytes, at the start of a character.

pub fn char_at(text: &str, at: usize) -> Option<char> {
    text[at..].chars().next()
}

pub fn next(text: &str, at: usize) -> usize {
    at + char_at(text, at).map_or(0, char::len_utf8)
}

pub fn prev(text: &str, at: usize) -> usize {
    let char = text[..at].chars().next_back();
    at - char.map_or(0, char::len_utf8)
}

pub fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |newline| newline + 1)
}

/// The place of the line break, or the end of the text.
pub fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |end| at + end)
}

pub fn first_nonblank(text: &str, at: usize) -> usize {
    let line = &text[line_start(text, at)..line_end(text, at)];
    line_start(text, at) + line.len() - line.trim_start().len()
}

/// The nearest place where a cursor that is on a character can be.
pub fn on_char(text: &str, at: usize) -> usize {
    let (start, end) = (line_start(text, at), line_end(text, at));
    if at == end && end > start {
        prev(text, end)
    } else {
        at
    }
}

pub fn column(text: &str, at: usize) -> usize {
    text[line_start(text, at)..at].chars().count()
}

pub fn at_column(text: &str, line: usize, column: usize) -> usize {
    let line = &text[line..line_end(text, line)];
    let start = line.as_ptr() as usize - text.as_ptr() as usize;
    let byte = line.char_indices().nth(column);
    start + byte.map_or(line.len(), |(byte, _)| byte)
}

/// The start of the line `count` lines below or above, or as far as there are lines.
pub fn lines_away(text: &str, at: usize, count: usize, down: bool) -> usize {
    let mut start = line_start(text, at);
    for _ in 0..count {
        if down {
            let end = line_end(text, start);
            if end == text.len() {
                break;
            }
            start = end + 1;
        } else if start == 0 {
            break;
        } else {
            start = line_start(text, start - 1);
        }
    }
    start
}

/// The start of a line, counted from 0.
pub fn line(text: &str, number: usize) -> usize {
    lines_away(text, 0, number, true)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Space,
    Word,
    Sign,
}

/// With `big`, everything between spaces is one word.
pub fn class(char: char, big: bool) -> Class {
    if char.is_whitespace() {
        Class::Space
    } else if big || char.is_alphanumeric() || char == '_' {
        Class::Word
    } else {
        Class::Sign
    }
}

fn class_at(text: &str, at: usize, big: bool) -> Option<Class> {
    char_at(text, at).map(|char| class(char, big))
}

fn class_before(text: &str, at: usize, big: bool) -> Option<Class> {
    let char = text[..at].chars().next_back();
    char.map(|char| class(char, big))
}

/// An empty line counts as a word.
fn on_empty_line(text: &str, at: usize) -> bool {
    char_at(text, at) == Some('\n') && line_start(text, at) == at
}

pub fn word_next(text: &str, from: usize, big: bool) -> usize {
    let mut at = from;
    let own = class_at(text, at, big);
    while own != Some(Class::Space) && own.is_some() && class_at(text, at, big) == own {
        at = next(text, at);
    }
    while class_at(text, at, big) == Some(Class::Space) {
        if at > from && on_empty_line(text, at) {
            break;
        }
        at = next(text, at);
    }
    at
}

pub fn word_end(text: &str, from: usize, big: bool) -> usize {
    let mut at = next(text, from);
    while class_at(text, at, big) == Some(Class::Space) {
        at = next(text, at);
    }
    let own = class_at(text, at, big);
    if own.is_none() {
        return prev(text, at).max(from);
    }
    while class_at(text, next(text, at), big) == own {
        at = next(text, at);
    }
    at
}

pub fn word_back(text: &str, from: usize, big: bool) -> usize {
    let mut at = from;
    while class_before(text, at, big) == Some(Class::Space) {
        at = prev(text, at);
        if on_empty_line(text, at) {
            return at;
        }
    }
    let own = class_before(text, at, big);
    while own.is_some() && class_before(text, at, big) == own {
        at = prev(text, at);
    }
    at
}

pub fn word_end_back(text: &str, from: usize, big: bool) -> usize {
    let mut at = from;
    let own = class_at(text, at, big).filter(|class| *class != Class::Space);
    while own.is_some() && class_before(text, at, big) == own {
        at = prev(text, at);
    }
    at = prev(text, at);
    while at > 0 && class_at(text, at, big) == Some(Class::Space) && !on_empty_line(text, at) {
        at = prev(text, at);
    }
    at
}

/// The next empty line after some text, or the end.
pub fn paragraph(text: &str, from: usize, down: bool) -> usize {
    let empty = |line: usize| line_end(text, line) == line;
    let mut line = line_start(text, from);
    let mut in_text = false;
    loop {
        if empty(line) && in_text {
            return line;
        }
        in_text |= !empty(line);
        let to = lines_away(text, line, 1, down);
        if to == line {
            return if down { text.len() } else { 0 };
        }
        line = to;
    }
}

/// How to look for a character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Find {
    pub char: char,
    pub forward: bool,
    /// Stop next to it.
    pub till: bool,
}

impl Find {
    pub fn reversed(self) -> Self {
        Self {
            forward: !self.forward,
            ..self
        }
    }

    /// The place of the character, or next to it. With `again`, the one that is next to `from`
    /// doesn't count. Only looks in the line unless `lines`.
    pub fn from(
        self,
        text: &str,
        from: usize,
        count: usize,
        again: bool,
        lines: bool,
    ) -> Option<usize> {
        let skip = self.till && again;
        let nth = count.checked_sub(1)?;
        if self.forward {
            let mut start = next(text, from);
            if skip {
                start = next(text, start);
            }
            let end = if lines {
                text.len()
            } else {
                line_end(text, from)
            };
            let (at, _) = text.get(start..end)?.match_indices(self.char).nth(nth)?;
            let at = start + at;
            Some(if self.till { prev(text, at) } else { at })
        } else {
            let end = if skip { prev(text, from) } else { from };
            let start = if lines { 0 } else { line_start(text, from) };
            let (at, _) = text.get(start..end)?.rmatch_indices(self.char).nth(nth)?;
            let at = start + at;
            Some(if self.till { next(text, at) } else { at })
        }
    }
}

const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// The other one of the pair of the first bracket from `at` on in the line.
pub fn matching_bracket(text: &str, at: usize) -> Option<usize> {
    let line = &text[at..line_end(text, at)];
    let found = line.char_indices().find_map(|(offset, char)| {
        let pair = BRACKETS.iter().find(|(a, b)| char == *a || char == *b)?;
        Some((at + offset, char, *pair))
    });
    let (at, char, (open, close)) = found?;
    if char == open {
        closing(text, next(text, at), open, close)
    } else {
        opening(text, at, open, close)
    }
}

/// The bracket that closes what is open at `from`.
pub fn closing(text: &str, from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    for (offset, char) in text[from..].char_indices() {
        if char == close {
            if depth == 0 {
                return Some(from + offset);
            }
            depth -= 1;
        } else if char == open {
            depth += 1;
        }
    }
    None
}

/// The bracket that opened what `from` is in.
pub fn opening(text: &str, from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    for (at, char) in text[..from].char_indices().rev() {
        if char == open {
            if depth == 0 {
                return Some(at);
            }
            depth -= 1;
        } else if char == close {
            depth += 1;
        }
    }
    None
}
