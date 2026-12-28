//! The marks that git leaves in a file where two versions of it don't fit together.

use std::ops::Range;

/// A place where one of two versions has to be chosen. All ranges are bytes of the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// All of it, with the marks and the last line break.
    pub range: Range<usize>,
    /// The version of the current branch, and the one that comes in.
    pub sides: [Range<usize>; 2],
    /// What git calls them, such as `HEAD` or the name of a branch.
    pub names: [String; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Take {
    Current,
    Incoming,
    Both,
}

impl Conflict {
    /// The text that stays.
    pub fn taken(&self, text: &str, take: Take) -> String {
        let [current, incoming] = self.sides.clone().map(|side| &text[side]);
        match take {
            Take::Current => current.to_owned(),
            Take::Incoming => incoming.to_owned(),
            Take::Both => format!("{current}{incoming}"),
        }
    }
}

/// The name after a mark, if `line` is one.
fn mark(line: &str, sign: &str) -> Option<String> {
    let name = line.strip_prefix(sign)?.trim_end_matches(['\n', '\r']);
    (name.is_empty() || name.starts_with(' ')).then(|| name.trim().to_owned())
}

/// Finds the conflicts that have all of their marks, from the first to the last.
pub fn find(text: &str) -> Vec<Conflict> {
    const START: &str = "<<<<<<<";
    let mut found: Vec<Conflict> = Vec::new();
    let mut from = 0;
    // Most texts have none, so this doesn't look at each line.
    while let Some(at) = text[from..].find(START) {
        let start = from + at;
        from = start + START.len();
        let starts_line = start == 0 || text.as_bytes()[start - 1] == b'\n';
        if let Some(conflict) = starts_line.then(|| read(text, start)).flatten() {
            from = conflict.range.end;
            found.push(conflict);
        }
    }
    found
}

fn read(text: &str, start: usize) -> Option<Conflict> {
    let mut lines = text[start..].split_inclusive('\n');
    let first = lines.next()?;
    let name = mark(first, "<<<<<<<")?;
    let mut at = start + first.len();
    let current = at;
    let (mut current_end, mut incoming) = (None, None);
    for line in lines {
        let end = at + line.len();
        if mark(line, "<<<<<<<").is_some() {
            return None;
        }
        // The version that both come from is not needed.
        if incoming.is_none() && current_end.is_none() && mark(line, "|||||||").is_some() {
            current_end = Some(at);
        } else if incoming.is_none() && line.trim_end_matches(['\n', '\r']) == "=======" {
            current_end.get_or_insert(at);
            incoming = Some(end);
        } else if let (Some(incoming), Some(other)) = (incoming, mark(line, ">>>>>>>")) {
            return Some(Conflict {
                range: start..end,
                sides: [current..current_end?, incoming..at],
                names: [name, other],
            });
        }
        at = end;
    }
    None
}

/// The text without its conflicts.
pub fn take_all(text: &str, conflicts: &[Conflict], take: Take) -> String {
    let (mut result, mut at) = (String::new(), 0);
    for conflict in conflicts {
        result += &text[at..conflict.range.start];
        result += &conflict.taken(text, take);
        at = conflict.range.end;
    }
    result + &text[at..]
}

/// Both versions of a text, and which of their lines are next to each other.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Versions {
    pub texts: [String; 2],
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// The start of a conflict, by its index.
    Title(usize),
    Lines {
        /// The conflict that they are in.
        conflict: Option<usize>,
        /// A line of each version. One has none where the other is longer.
        sides: [Option<Line>; 2],
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Counted from 0, in its version.
    pub number: usize,
    /// Bytes of its version, without the line break.
    pub range: Range<usize>,
}

/// Puts both versions side by side.
pub fn versions(text: &str, conflicts: &[Conflict]) -> Versions {
    let mut all = Versions::default();
    let mut numbers = [0, 0];
    let mut add = |all: &mut Versions, parts: [&str; 2], conflict| {
        let mut lines = parts.map(|part| part.split_inclusive('\n'));
        loop {
            let mut sides = [None, None];
            for side in 0..2 {
                let Some(line) = lines[side].next() else {
                    continue;
                };
                let start = all.texts[side].len();
                all.texts[side] += line;
                let length = line.trim_end_matches(['\n', '\r']).len();
                sides[side] = Some(Line {
                    number: numbers[side],
                    range: start..start + length,
                });
                numbers[side] += 1;
            }
            if sides == [None, None] {
                break;
            }
            all.rows.push(Row::Lines { conflict, sides });
        }
    };
    let mut at = 0;
    for (index, conflict) in conflicts.iter().enumerate() {
        add(&mut all, [&text[at..conflict.range.start]; 2], None);
        all.rows.push(Row::Title(index));
        let parts = conflict.sides.clone().map(|side| &text[side]);
        add(&mut all, parts, Some(index));
        at = conflict.range.end;
    }
    add(&mut all, [&text[at..]; 2], None);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "a\n<<<<<<< HEAD\nb\nc\n=======\nB\n>>>>>>> other\nd\n<<<<<<< HEAD\n||||||| 123\nold\n=======\nnew\n>>>>>>> 456 (Say it)\n";

    #[test]
    fn takes_one_side_or_both() {
        let found = find(TEXT);
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].names, ["HEAD", "456 (Say it)"]);
        let all = |take| take_all(TEXT, &found, take);
        assert_eq!(all(Take::Current), "a\nb\nc\nd\n");
        assert_eq!(all(Take::Incoming), "a\nB\nd\nnew\n");
        assert_eq!(all(Take::Both), "a\nb\nc\nB\nd\nnew\n");
        let crlf = TEXT.replace('\n', "\r\n");
        let found = find(&crlf);
        assert_eq!(
            take_all(&crlf, &found, Take::Current),
            "a\r\nb\r\nc\r\nd\r\n"
        );
        assert_eq!(found[0].names, ["HEAD", "other"]);
    }

    #[test]
    fn needs_all_marks() {
        for text in [
            "",
            "<<<<<<< HEAD\na\n",
            "<<<<<<< HEAD\na\n=======\nb\n",
            "<<<<<<< HEAD\na\n>>>>>>> b\n",
            " <<<<<<< HEAD\na\n=======\nb\n>>>>>>> b\n",
            "<<<<<<<<< a\n=======\n>>>>>>> b\n",
        ] {
            assert_eq!(find(text), [], "{text}");
        }
        // The first one was never finished.
        let text = format!("<<<<<<< x\na\n{TEXT}");
        assert_eq!(find(&text).len(), 2);
        assert_eq!(find("<<<<<<< a\n=======\n>>>>>>> b").len(), 1);
    }

    #[test]
    fn puts_versions_side_by_side() {
        let all = versions(TEXT, &find(TEXT));
        assert_eq!(all.texts, ["a\nb\nc\nd\n", "a\nB\nd\nnew\n"]);
        let shown = |row: &Row| match row {
            Row::Title(index) => format!("#{index}"),
            Row::Lines { sides, .. } => {
                let side = |at: usize| {
                    let line = sides[at].as_ref();
                    line.map_or("-".into(), |line| {
                        format!("{}{}", line.number, &all.texts[at][line.range.clone()])
                    })
                };
                format!("{} {}", side(0), side(1))
            }
        };
        let rows: Vec<_> = all.rows.iter().map(shown).collect();
        assert_eq!(
            rows,
            ["0a 0a", "#0", "1b 1B", "2c -", "3d 2d", "#1", "- 3new"]
        );
    }
}
