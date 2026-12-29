//! What the lines of a text are in, going by how far they are indented.

use std::ops::Range;

use crate::git::follow_lines;

/// The indentation of every line of a text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Indents(Vec<Line>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Line {
    /// In columns. `None` for a blank line.
    columns: Option<u16>,
    /// It starts with a closing bracket or is only an opening one, so it belongs to a line above
    /// it.
    continues: bool,
}

impl Indents {
    /// A tab goes to the next multiple of `tab` columns.
    pub fn new(text: &str, tab: usize) -> Self {
        let lines = text.split('\n').map(|line| {
            let rest = line.trim_start_matches([' ', '\t']);
            let columns = columns(&line[..line.len() - rest.len()], tab);
            Line {
                columns: (!rest.trim_end().is_empty())
                    .then_some(columns.min(usize::from(u16::MAX)) as u16),
                continues: rest.starts_with([')', ']', '}']) || rest.trim_end() == "{",
            }
        });
        Self(lines.collect())
    }

    /// The lines that start what `line` is in, from the outside in.
    pub fn around(&self, line: usize) -> Vec<usize> {
        let below = self.0.get(line..).unwrap_or_default();
        let Some(mut inside) = below.iter().find_map(|line| line.columns) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (at, line) in self.0[..line].iter().enumerate().rev() {
            if inside == 0 {
                break;
            }
            let Some(columns) = line.columns.filter(|&columns| columns < inside) else {
                continue;
            };
            // `} else {` and `) -> T {` go on to where the statement starts.
            if line.continues {
                inside = columns + 1;
            } else {
                found.push(at);
                inside = columns;
            }
        }
        found.reverse();
        found
    }

    /// What can be folded: a line, and the last of the lines below it that are further in. They are
    /// in the order of their first lines.
    pub fn folds(&self) -> Vec<Range<usize>> {
        let mut folds = Vec::new();
        // The lines that what comes next can be in, with their columns and places in `folds`.
        let mut open: Vec<(u16, usize)> = Vec::new();
        let mut last = 0;
        for (at, line) in self.0.iter().enumerate() {
            let Some(columns) = line.columns else {
                continue;
            };
            while let Some((_, index)) = open.pop_if(|(outer, _)| *outer >= columns) {
                let fold: &mut Range<usize> = &mut folds[index];
                fold.end = last;
            }
            open.push((columns, folds.len()));
            folds.push(at..at);
            last = at;
        }
        for (_, index) in open {
            folds[index].end = last;
        }
        folds.retain(|fold| fold.start < fold.end);
        folds
    }

    /// The lines to keep above the text: those that start what the text below them is in and are
    /// out of view themselves. `shown` tells which line is in view, counted from the top.
    pub fn stuck(&self, shown: impl Fn(usize) -> usize, most: usize) -> Vec<usize> {
        let mut stuck = Vec::new();
        while stuck.len() < most {
            let shown = shown(stuck.len());
            let mut around = self.around(shown);
            if around.get(stuck.len()).is_none_or(|&line| line >= shown) {
                break;
            }
            around.truncate(stuck.len() + 1);
            stuck = around;
        }
        stuck
    }
}

/// Where lines are after a change of the text. Those that are gone are left out.
pub fn follow(old: &str, new: &str, lines: &[usize]) -> Vec<usize> {
    let same = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b);
    let start = old.as_bytes()[..same.count()]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    let (old_rest, new_rest) = (&old[start..], &new[start..]);
    let same = old_rest.bytes().rev().zip(new_rest.bytes().rev());
    let same = same.take_while(|(a, b)| a == b).count();
    // Only whole lines are the same.
    let end = &old_rest.as_bytes()[old_rest.len() - same..];
    let end = end
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(0, |at| end.len() - at - 1);
    let old_part = &old_rest[..old_rest.len() - end];
    let new_part = &new_rest[..new_rest.len() - end];
    let count = |text: &str| text.matches('\n').count();
    let before = count(&old[..start]);
    let (old_count, new_count) = (count(old_part), count(new_part));
    // Without lines that are the same after it, the part goes on to the end.
    let after = if end == 0 && !old_part.ends_with('\n') {
        usize::MAX
    } else {
        before + old_count
    };
    let changed: Vec<_> = lines
        .iter()
        .copied()
        .filter(|line| (before..after).contains(line))
        .collect();
    let within: Vec<_> = changed.iter().map(|line| line - before).collect();
    let within = follow_lines(old_part, new_part, &within)
        .into_iter()
        .flatten();
    let kept = lines.iter().copied().filter(|line| *line < before);
    let moved = lines.iter().filter(|line| **line >= after);
    kept.chain(within.map(|line| before + line))
        .chain(moved.map(|line| line - old_count + new_count))
        .collect()
}

/// How wide `indent` is, which is only spaces and tabs.
pub fn columns(indent: &str, tab: usize) -> usize {
    let tab = tab.max(1);
    indent.bytes().fold(0, |at, byte| match byte {
        b'\t' => (at / tab + 1) * tab,
        _ => at + 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "fn a(\n    b: B,\n) -> C {\n    if x {\n        y\n    } else {\n\n        z\n    }\n}\n\nfn d() {}\n";

    #[test]
    fn finds_what_a_line_is_in() {
        let indents = Indents::new(CODE, 4);
        assert_eq!(indents.around(0), [0; 0]);
        assert_eq!(indents.around(4), [0, 3]);
        assert_eq!(indents.around(7), [0, 3], "through the else");
        assert_eq!(indents.around(6), [0, 3], "a blank line");
        assert_eq!(indents.around(11), [0; 0]);
        assert_eq!(indents.around(99), [0; 0]);
        assert_eq!(Indents::new("int f()\n{\n  x;\n}", 4).around(2), [0]);
        assert_eq!(Indents::new("a\n\tb\n\t\tc", 4).around(2), [0, 1]);
    }

    #[test]
    fn keeps_only_lines_out_of_view() {
        let indents = Indents::new(CODE, 4);
        let stuck = |top: usize, most| indents.stuck(|at| top + at, most);
        assert_eq!(stuck(0, 5), [0; 0]);
        assert_eq!(stuck(1, 5), [0]);
        assert_eq!(stuck(6, 5), [0, 3]);
        assert_eq!(stuck(6, 1), [0]);
        assert_eq!(stuck(10, 5), [0; 0]);
    }

    #[test]
    fn finds_what_can_be_folded() {
        assert_eq!(Indents::new(CODE, 4).folds(), [0..1, 2..8, 3..4, 5..7]);
        assert_eq!(
            Indents::new("a\n  b\n\n    c\n\nd", 4).folds(),
            [0..3, 1..3]
        );
        assert!(Indents::new("a\nb\n\n", 4).folds().is_empty());
    }

    #[test]
    fn lines_are_followed_through_changes() {
        let old = "a\nb\nc\nd\ne";
        let all = [0, 1, 2, 3, 4];
        let after = |new: &str| follow(old, new, &all);
        assert_eq!(after(old), all);
        assert_eq!(after("x\na\nb\nc\nd\ne"), [1, 2, 3, 4, 5]);
        assert_eq!(after("a\nbb\nc\nd\ne"), all);
        assert_eq!(after("a\nb\nd\ne"), [0, 1, 2, 3]);
        assert_eq!(after("a\nb\n\nc\nd\ne\n"), [0, 1, 3, 4, 5]);
        assert_eq!(after("a\nb"), [0, 1]);
        // Two changes at once.
        assert_eq!(after("x\na\nb\nc\ny\nd\ne"), [1, 2, 3, 5, 6]);
        assert_eq!(follow("ğ\nb", "Ğ\nx\nb", &[0, 1]), [0, 2]);
    }
}
