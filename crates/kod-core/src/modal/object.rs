//! What belongs together around a place: words, quotes, brackets, tags and paragraphs.

use std::ops::Range;

use super::motion::{char_at, class, closing, line_end, line_start, next, opening, prev};

/// Some text. With `lines`, it is whole lines, without the last line break.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub range: Range<usize>,
    pub lines: bool,
}

/// The brackets that a key stands for.
pub fn brackets(key: char) -> Option<(char, char)> {
    Some(match key {
        '(' | ')' | 'b' => ('(', ')'),
        '[' | ']' => ('[', ']'),
        '{' | '}' | 'B' => ('{', '}'),
        '<' | '>' => ('<', '>'),
        _ => return None,
    })
}

/// Finds what `key` stands for around `at`. `around` includes the brackets, or the spaces.
pub fn find(text: &str, at: usize, key: char, around: bool) -> Option<Object> {
    let part = |range| {
        Some(Object {
            range,
            lines: false,
        })
    };
    match key {
        'w' | 'W' => part(word(text, at, key == 'W', around)?),
        '"' | '\'' | '`' => {
            let (open, close) = quotes(text, at, key)?;
            part(if around {
                open..close + 1
            } else {
                open + 1..close
            })
        }
        't' => {
            let (whole, inside) = tag(text, at)?;
            part(if around { whole } else { inside })
        }
        'p' => Some(Object {
            range: paragraph(text, at, around),
            lines: true,
        }),
        _ => {
            let (open, close) = pair(text, at, key)?;
            if around {
                return part(open..close + 1);
            }
            let first = &text[open + 1..line_end(text, open)];
            let last = &text[line_start(text, close)..close];
            // Brackets on lines of their own keep them.
            let apart = line_end(text, open) + 1 < line_start(text, close);
            if apart && first.trim().is_empty() && last.trim().is_empty() {
                return Some(Object {
                    range: line_end(text, open) + 1..line_start(text, close) - 1,
                    lines: true,
                });
            }
            part(open + 1..close)
        }
    }
}

/// The places of the brackets around `at`, or of those that it is on.
pub fn pair(text: &str, at: usize, key: char) -> Option<(usize, usize)> {
    let (open, close) = brackets(key)?;
    let start = if char_at(text, at) == Some(open) {
        at
    } else {
        opening(text, at, open, close)?
    };
    Some((start, closing(text, start + 1, open, close)?))
}

fn word(text: &str, at: usize, big: bool, around: bool) -> Option<Range<usize>> {
    let (first, last) = (line_start(text, at), line_end(text, at));
    let own = class(char_at(text, at).filter(|_| at < last)?, big);
    let run = |mut start: usize, mut end: usize, own| {
        let is_own = |at| char_at(text, at).is_some_and(|char| class(char, big) == own);
        while start > first && is_own(prev(text, start)) {
            start = prev(text, start);
        }
        while end < last && is_own(end) {
            end = next(text, end);
        }
        (start, end)
    };
    let (start, end) = run(at, at, own);
    if !around {
        return Some(start..end);
    }
    let Some(char) = char_at(text, end).filter(|_| end < last) else {
        return Some(run(start, start, class(' ', big)).0..end);
    };
    let space = class(' ', big);
    if own == space || class(char, big) == space {
        return Some(start..run(end, end, class(char, big)).1);
    }
    Some(run(start, start, space).0..end)
}

fn quotes(text: &str, at: usize, quote: char) -> Option<(usize, usize)> {
    let start = line_start(text, at);
    let line = &text[start..line_end(text, at)];
    let mut escaped = false;
    let mut places = Vec::new();
    for (offset, char) in line.char_indices() {
        if char == quote && !escaped {
            places.push(start + offset);
        }
        escaped = char == '\\' && !escaped;
    }
    let mut pairs = places.as_chunks::<2>().0.iter().map(|&[a, b]| (a, b));
    pairs.find(|(_, close)| *close >= at)
}

fn paragraph(text: &str, at: usize, around: bool) -> Range<usize> {
    let blank = |line: usize| text[line..line_end(text, line)].trim().is_empty();
    let mut start = line_start(text, at);
    let own = blank(start);
    while start > 0 && blank(line_start(text, start - 1)) == own {
        start = line_start(text, start - 1);
    }
    let run = |from: usize, own: bool| {
        let mut end = line_end(text, from);
        while end < text.len() && blank(end + 1) == own {
            end = line_end(text, end + 1);
        }
        end
    };
    let end = run(at, own);
    if around && end < text.len() {
        return start..run(end + 1, !own);
    }
    start..end
}

/// The innermost element of HTML or XML around `at`, and what is in it.
fn tag(text: &str, at: usize) -> Option<(Range<usize>, Range<usize>)> {
    let mut open: Vec<(&str, usize, usize)> = Vec::new();
    let mut from = 0;
    while let Some(start) = text[from..].find('<').map(|offset| from + offset) {
        from = start + 1;
        let rest = &text[from..];
        let closes = rest.starts_with('/');
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        let is_name = |c: char| c.is_alphanumeric() || "-_:.".contains(c);
        let name = &rest[..rest.find(|c| !is_name(c)).unwrap_or(rest.len())];
        let Some(end) = text[from..].find('>').map(|offset| from + offset + 1) else {
            break;
        };
        if name.is_empty() {
            continue;
        }
        from = end;
        if !closes {
            if !text[..end].ends_with("/>") {
                open.push((name, start, end));
            }
        } else if let Some(index) = open.iter().rposition(|(other, ..)| *other == name) {
            let (_, first, inside) = open[index];
            open.truncate(index);
            if first <= at && at < end {
                return Some((first..end, inside..start));
            }
        }
    }
    None
}
