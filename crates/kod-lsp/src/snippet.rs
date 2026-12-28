//! Text with places to fill in, such as `push(${1:value})$0`.

use std::ops::Range;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snippet {
    pub text: String,
    /// The places to fill in, in the order to visit them. The last one is where the caret ends.
    pub stops: Vec<Range<usize>>,
}

impl Snippet {
    pub fn plain(text: String) -> Self {
        let end = text.len();
        Self {
            text,
            stops: std::iter::once(end..end).collect(),
        }
    }

    pub fn parse(source: &str) -> Self {
        let mut parser = Parser {
            rest: source,
            text: String::new(),
            stops: Vec::new(),
        };
        parser.run(false);
        let end = parser.text.len();
        let mut stops = parser.stops;
        if !stops.iter().any(|(number, _)| *number == 0) {
            stops.push((0, end..end));
        }
        // The caret ends at number 0. Of places with the same number, only the first is kept.
        stops.sort_by_key(|(number, _)| (*number == 0, *number));
        stops.dedup_by_key(|(number, _)| *number);
        Self {
            text: parser.text,
            stops: stops.into_iter().map(|(_, range)| range).collect(),
        }
    }
}

struct Parser<'a> {
    rest: &'a str,
    text: String,
    stops: Vec<(u32, Range<usize>)>,
}

impl<'a> Parser<'a> {
    fn next(&mut self) -> Option<char> {
        let next = self.rest.chars().next()?;
        self.rest = &self.rest[next.len_utf8()..];
        Some(next)
    }

    fn take_while(&mut self, matches: impl Fn(char) -> bool) -> &'a str {
        let end = self.rest.find(|c| !matches(c)).unwrap_or(self.rest.len());
        let (taken, rest) = self.rest.split_at(end);
        self.rest = rest;
        taken
    }

    /// Reads to the end, or past the `}` that closes a `nested` part.
    fn run(&mut self, nested: bool) {
        while let Some(c) = self.next() {
            match c {
                '\\' if self.rest.starts_with(['$', '}', '\\']) => {
                    let next = self.next();
                    self.text.extend(next);
                }
                '}' if nested => return,
                '$' => self.place(),
                _ => self.text.push(c),
            }
        }
    }

    /// Reads what follows a `$`.
    fn place(&mut self) {
        let braces = self.rest.starts_with('{');
        let name = &self.rest[usize::from(braces)..];
        if !name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            self.text.push('$');
            return;
        }
        self.rest = name;
        let name = if name.starts_with(|c: char| c.is_ascii_digit()) {
            self.take_while(|c| c.is_ascii_digit())
        } else {
            self.take_while(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        let start = self.text.len();
        if braces {
            match self.next() {
                Some(':') => self.run(true),
                Some('|') => self.choices(),
                Some('/') => {
                    // A change to make to the text, which is not supported.
                    let (length, count) = (self.text.len(), self.stops.len());
                    self.run(true);
                    self.text.truncate(length);
                    self.stops.truncate(count);
                }
                _ => {}
            }
        }
        // Names are variables, such as the name of the file. Without a value they are empty.
        if let Ok(number) = name.parse() {
            let known = self.stops.iter().find(|(known, _)| *known == number);
            if let Some((_, first)) = known
                && self.text.len() == start
            {
                let first = self.text[first.clone()].to_owned();
                self.text.push_str(&first);
            }
            self.stops.push((number, start..self.text.len()));
        }
    }

    /// Reads `a,b|}` and keeps the first.
    fn choices(&mut self) {
        let mut first = true;
        while let Some(c) = self.next() {
            let c = match c {
                '\\' => self.next().unwrap_or(c),
                '|' => {
                    self.next();
                    return;
                }
                ',' => {
                    first = false;
                    continue;
                }
                _ => c,
            };
            if first {
                self.text.push(c);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> (String, Vec<Range<usize>>) {
        let snippet = Snippet::parse(source);
        (snippet.text, snippet.stops)
    }

    #[test]
    fn finds_the_places_to_fill_in() {
        let found = parse("push(${1:value})$0");
        assert_eq!(found, ("push(value)".into(), vec![5..10, 11..11]));
        assert_eq!(parse("Split(${1:})"), ("Split()".into(), vec![6..6, 7..7]));
        assert_eq!(parse("a$0b$1"), ("ab".into(), vec![2..2, 1..1]));
        assert_eq!(Snippet::parse("a"), Snippet::plain("a".into()));
    }

    #[test]
    fn reads_the_rest_of_the_syntax() {
        assert_eq!(
            parse("${1:a ${2:b}}"),
            ("a b".into(), vec![0..3, 2..3, 3..3])
        );
        assert_eq!(parse("${1:x} = $1"), ("x = x".into(), vec![0..1, 5..5]));
        assert_eq!(parse("${1|ğ,b|}!"), ("ğ!".into(), vec![0..2, 3..3]));
        assert_eq!(
            parse("${TM_FILENAME:x}${1/a/b/}$TM_LINE_NUMBER"),
            ("x".into(), vec![1..1, 1..1])
        );
        assert_eq!(parse("${X/(.*)/abc$1/}($1)").0, "()");
        assert_eq!(parse(r"\$1 $ \} \n").0, r"$1 $ } \n");
        for broken in ["${", "${1", "${1:a", "${1|a", "$", "\\", "${1/"] {
            parse(broken);
        }
    }
}
