//! Which rows of the screen the lines of a text take. A folded line takes none, and one that is
//! wrapped takes several.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use rune::text::RichLayoutOptions;
use rune::{Direction, TextStyle};

use crate::app::Doc;
use crate::guides::TAB;

/// Where the rows of a line start after the first one, in bytes from the start of the line.
type Breaks = Rc<[usize]>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Rows {
    /// The first row of each line. A hidden line has that of the one it is folded into. Empty when
    /// every line has one row.
    tops: Vec<u32>,
    count: usize,
    /// Of the lines that have more than one row.
    breaks: HashMap<usize, Breaks>,
}

impl Rows {
    pub fn count(&self) -> usize {
        self.count
    }

    /// The first row of a line.
    pub fn top(&self, line: usize) -> usize {
        match self.tops.get(line) {
            Some(&top) => top as usize,
            None if self.tops.is_empty() => line,
            None => self.count,
        }
    }

    /// How many rows a line has.
    pub fn height(&self, line: usize) -> usize {
        1 + self.breaks.get(&line).map_or(0, |breaks| breaks.len())
    }

    /// The line that a row is of, and which of its rows that is.
    pub fn line_at(&self, row: usize) -> (usize, usize) {
        let row = row.min(self.count.saturating_sub(1));
        if self.tops.is_empty() {
            return (row, 0);
        }
        let after = self.tops.partition_point(|&top| top as usize <= row);
        let top = self.tops[after - 1];
        // Hidden lines have the same row as the one before them.
        let line = self.tops.partition_point(|&other| other < top);
        (line, row - top as usize)
    }

    /// The first line after `line` that is not hidden.
    fn next(&self, line: usize) -> usize {
        match self.tops.get(line) {
            Some(&own) => self.tops.partition_point(|&top| top <= own),
            None => line + 1,
        }
    }

    /// The lines that have some of these rows.
    pub fn lines(&self, rows: Range<usize>) -> Vec<usize> {
        let end = rows.end.min(self.count);
        if rows.start >= end {
            return Vec::new();
        }
        let first = self.line_at(rows.start).0;
        let lines = std::iter::successors(Some(first), |&line| Some(self.next(line)));
        lines.take_while(|&line| self.top(line) < end).collect()
    }

    fn breaks(&self, line: usize) -> &[usize] {
        self.breaks.get(&line).map_or(&[], |breaks| breaks)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Shape {
    revision: u64,
    /// Changes when something is folded.
    folds: u64,
    /// The part of a long line that is drawn.
    near: Option<(usize, usize)>,
    /// `None` when lines are not wrapped.
    wrap: Option<(f32, TextStyle)>,
}

/// What was last found out about a text.
#[derive(Default)]
pub struct Layout {
    pub wraps: Cell<bool>,
    known: RefCell<Option<(Shape, Rc<Rows>)>>,
    /// The breaks of lines by the hash of their text, for one width and style.
    measured: RefCell<Measured>,
}

#[derive(Default)]
struct Measured {
    wrap: Option<(f32, TextStyle)>,
    lines: HashMap<u64, Breaks>,
}

fn measure(text: &str, width: f32, style: TextStyle) -> Breaks {
    let options = RichLayoutOptions::new()
        .direction(Direction::Ltr)
        .wrap_anywhere();
    let rows = rune::text::measure_lines_with(text, style, Some(width), options);
    rows.into_iter()
        .skip(1)
        .map(|(range, _)| range.start)
        .collect()
}

impl Doc {
    pub fn rows(&self, style: TextStyle) -> Rc<Rows> {
        let style = self.style(style);
        let width = self.text_rect().map(|[_, _, width, _]| width);
        let width = width.filter(|&width| self.shape.wraps.get() && width > 0.0);
        let shape = Shape {
            revision: self.edit.content_revision(),
            folds: self.folds.generation(),
            near: self.long.near(),
            wrap: width.map(|width| (width, style)),
        };
        let mut known = self.shape.known.borrow_mut();
        if let Some((old, rows)) = &*known
            && *old == shape
        {
            return Rc::clone(rows);
        }
        let rows = Rc::new(self.find_rows(shape.wrap));
        *known = Some((shape, Rc::clone(&rows)));
        rows
    }

    fn find_rows(&self, wrap: Option<(f32, TextStyle)>) -> Rows {
        let count = self.line_count();
        let hidden = self.hidden_lines();
        let breaks = wrap.map_or_else(HashMap::new, |(width, style)| {
            self.find_breaks(width, style)
        });
        if hidden.is_empty() && breaks.is_empty() {
            return Rows {
                count,
                ..Rows::default()
            };
        }
        let mut hidden = hidden.into_iter().peekable();
        let mut tops = Vec::with_capacity(count);
        let (mut row, mut last) = (0, 0);
        for line in 0..count {
            hidden.next_if(|lines| lines.end <= line);
            if hidden.peek().is_some_and(|lines| lines.contains(&line)) {
                tops.push(last);
                continue;
            }
            last = row;
            tops.push(row);
            row += 1 + breaks.get(&line).map_or(0, |breaks| breaks.len()) as u32;
        }
        Rows {
            tops,
            count: row as usize,
            breaks,
        }
    }

    fn find_breaks(&self, width: f32, style: TextStyle) -> HashMap<usize, Breaks> {
        let mut measured = self.shape.measured.borrow_mut();
        if measured.wrap != Some((width, style)) {
            *measured = Measured {
                wrap: Some((width, style)),
                lines: HashMap::new(),
            };
        }
        let advance = |text| rune::text::advance(text, style);
        let char_width = advance("0");
        let even = ["i", "W", " "]
            .map(advance)
            .iter()
            .all(|w| *w == char_width);
        // Lines that surely fit don't have to be measured.
        let fits = |text: &str| {
            let most = |columns: usize| (columns as f32 + 1.0) * char_width <= width;
            even && text.is_ascii()
                && most(text.len())
                && most(text.len() + (TAB - 1) * text.matches('\t').count())
        };
        let mut used = HashMap::new();
        let mut found = HashMap::new();
        for line in 0..self.line_count() {
            let whole = self.line(line);
            let drawn = self.drawn(whole.clone());
            let text = &self.edit.text[drawn.clone()];
            if fits(text) {
                continue;
            }
            let mut hash = DefaultHasher::new();
            text.hash(&mut hash);
            let hash = hash.finish();
            let old = measured.lines.get(&hash).map(Rc::clone);
            let breaks = old.unwrap_or_else(|| measure(text, width, style));
            if !breaks.is_empty() {
                let hidden = drawn.start - whole.start;
                let own = if hidden == 0 {
                    Rc::clone(&breaks)
                } else {
                    breaks.iter().map(|at| at + hidden).collect()
                };
                found.insert(line, own);
            }
            used.insert(hash, breaks);
        }
        measured.lines = used;
        found
    }

    /// The bytes that a row has.
    pub fn row_range(&self, rows: &Rows, line: usize, part: usize) -> Range<usize> {
        let whole = self.line(line);
        let drawn = self.drawn(whole.clone());
        let breaks = rows.breaks(line);
        let start = part.checked_sub(1).and_then(|at| breaks.get(at));
        let start = start.map_or(drawn.start, |at| whole.start + at);
        let end = breaks.get(part).map_or(drawn.end, |at| whole.start + at);
        start..end.max(start)
    }

    /// The row that a byte is in, and the bytes of that row. A hidden byte is at the end of the
    /// line it is folded into.
    pub fn row_of(&self, rows: &Rows, byte: usize) -> (usize, Range<usize>) {
        let line = self.line_at(byte);
        let top = rows.top(line);
        let (shown, _) = rows.line_at(top);
        let part = if shown == line {
            let at = byte - self.line(line).start;
            rows.breaks(line).partition_point(|&start| start <= at)
        } else {
            rows.height(shown) - 1
        };
        (top + part, self.row_range(rows, shown, part))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_lines_and_rows() {
        // The line 1 has three rows, and 3 and 4 are folded into 2.
        let rows = Rows {
            tops: vec![0, 1, 4, 4, 4, 5],
            count: 6,
            breaks: HashMap::from([(1, [10, 20].into())]),
        };
        let lines: Vec<_> = (0..7).map(|row| rows.line_at(row)).collect();
        assert_eq!(
            lines,
            [(0, 0), (1, 0), (1, 1), (1, 2), (2, 0), (5, 0), (5, 0)]
        );
        assert_eq!(rows.lines(2..99), [1, 2, 5]);
        assert_eq!(rows.lines(5..5), [0; 0]);
        let plain = Rows {
            count: 3,
            ..Rows::default()
        };
        assert_eq!((plain.top(2), plain.line_at(9)), (2, (2, 0)));
        assert_eq!(plain.lines(1..9), [1, 2]);
    }
}
