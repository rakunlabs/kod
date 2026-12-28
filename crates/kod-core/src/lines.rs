//! Commands that work on whole lines, on words and with many selections at once.

use std::collections::HashSet;
use std::ops::Range;

/// More selections than this make every key slow.
pub const MAX_SELECTIONS: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    /// Where the caret is.
    pub focus: usize,
}

impl Selection {
    pub fn caret(at: usize) -> Self {
        Self {
            anchor: at,
            focus: at,
        }
    }

    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.focus)..self.anchor.max(self.focus)
    }

    fn map(self, place: impl Fn(usize) -> usize) -> Self {
        Self {
            anchor: place(self.anchor),
            focus: place(self.focus),
        }
    }
}

/// What a command does to a text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// In order, without overlaps, in bytes of the text before the change.
    pub edits: Vec<(Range<usize>, String)>,
    /// In the order they were given, in bytes of the text after the change.
    pub selections: Vec<Selection>,
}

/// Where the lines of a text are.
struct Lines<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        let breaks = text.match_indices('\n').map(|(at, _)| at + 1);
        Self {
            text,
            starts: std::iter::once(0).chain(breaks).collect(),
        }
    }

    fn count(&self) -> usize {
        self.starts.len()
    }

    fn of(&self, byte: usize) -> usize {
        self.starts.partition_point(|&start| start <= byte) - 1
    }

    /// The bytes of a line without its line break.
    fn range(&self, line: usize) -> Range<usize> {
        let end = match self.starts.get(line + 1) {
            Some(next) => next - 1,
            None => self.text.len(),
        };
        self.starts[line]..end
    }

    fn get(&self, line: usize) -> &'a str {
        &self.text[self.range(line)]
    }

    /// The bytes from the start of `lines` to the end of the last one.
    fn span(&self, lines: &Range<usize>) -> Range<usize> {
        self.starts[lines.start]..self.range(lines.end - 1).end
    }

    /// The lines a selection is in. One that ends at the start of a line leaves that line out.
    fn touched(&self, selection: Selection) -> Range<usize> {
        let range = selection.range();
        let first = self.of(range.start);
        let last = self.of(range.end);
        let leaves_out = last > first && self.starts[last] == range.end;
        first..last + usize::from(!leaves_out)
    }

    /// The lines of all selections. Neighbours are together.
    fn blocks(&self, selections: &[Selection]) -> Vec<Range<usize>> {
        let mut all: Vec<_> = selections.iter().map(|&s| self.touched(s)).collect();
        all.sort_by_key(|lines| lines.start);
        let mut blocks: Vec<Range<usize>> = Vec::new();
        for lines in all {
            match blocks.last_mut() {
                Some(last) if lines.start <= last.end => last.end = last.end.max(lines.end),
                _ => blocks.push(lines),
            }
        }
        blocks
    }
}

/// Where a byte is after an edit.
type Place<'a> = Box<dyn Fn(usize) -> usize + 'a>;
/// An edit for some lines, and where the bytes in them are after it.
type Edited<'a> = (Range<usize>, String, Place<'a>);

/// Changes each block of selected lines on its own.
fn each_block<'a>(
    lines: &'a Lines,
    selections: &[Selection],
    edit: impl Fn(&Range<usize>) -> Option<Edited<'a>>,
) -> Change {
    let blocks = lines.blocks(selections);
    let mut edits = Vec::new();
    let mut places: Vec<(isize, Option<Place<'a>>)> = Vec::new();
    let mut grown = 0;
    for block in &blocks {
        match edit(block) {
            Some((range, text, place)) => {
                places.push((grown, Some(place)));
                grown += text.len() as isize - range.len() as isize;
                edits.push((range, text));
            }
            None => places.push((grown, None)),
        }
    }
    let selections = selections.iter().map(|&selection| {
        let line = lines.touched(selection).start;
        let block = blocks.partition_point(|block| block.end <= line);
        let (before, place) = &places[block];
        selection.map(|at| {
            let at = place.as_ref().map_or(at, |place| place(at));
            at.saturating_add_signed(*before)
        })
    });
    Change {
        selections: selections.collect(),
        edits,
    }
}

/// Swaps the selected lines with the line above or below them.
pub fn move_lines(text: &str, selections: &[Selection], down: bool) -> Change {
    let lines = &Lines::new(text);
    each_block(lines, selections, |block| {
        let own = &text[lines.span(block)];
        if down {
            let next = (block.end < lines.count()).then(|| lines.get(block.end))?;
            let range = lines.starts[block.start]..lines.range(block.end).end;
            let by = next.len() + 1;
            let last = text.len();
            let place = move |at: usize| (at + by).min(last);
            Some((range, format!("{next}\n{own}"), Box::new(place)))
        } else {
            let above = block.start.checked_sub(1)?;
            let other = lines.get(above);
            let range = lines.starts[above]..lines.span(block).end;
            let by = other.len() + 1;
            Some((
                range,
                format!("{own}\n{other}"),
                Box::new(move |at| at - by),
            ))
        }
    })
}

/// Repeats the selected lines. The selections go to the copy above or below.
pub fn copy_lines(text: &str, selections: &[Selection], down: bool) -> Change {
    let lines = &Lines::new(text);
    each_block(lines, selections, |block| {
        let span = lines.span(block);
        let copy = format!("\n{}", &text[span.clone()]);
        let by = if down { copy.len() } else { 0 };
        Some((span.end..span.end, copy, Box::new(move |at| at + by)))
    })
}

pub fn delete_lines(text: &str, selections: &[Selection]) -> Change {
    let lines = &Lines::new(text);
    let mut change = each_block(lines, selections, |block| {
        let span = lines.span(block);
        let is_last = block.end == lines.count();
        // The line that takes the place of the deleted ones.
        let (range, next, start) = match (is_last, block.start.checked_sub(1)) {
            (false, _) => (
                span.start..lines.starts[block.end],
                lines.get(block.end),
                span.start,
            ),
            (true, Some(above)) => (
                span.start - 1..span.end,
                lines.get(above),
                lines.starts[above],
            ),
            (true, None) => (span, "", 0),
        };
        let place = move |at: usize| {
            let column = at - lines.starts[lines.of(at)];
            start + next.floor_char_boundary(column)
        };
        Some((range, String::new(), Box::new(place)))
    });
    for selection in &mut change.selections {
        *selection = Selection::caret(selection.focus);
    }
    change
}

/// Puts the selected lines, or a line and the next one, on one line.
pub fn join_lines(text: &str, selections: &[Selection]) -> Change {
    let lines = &Lines::new(text);
    each_block(lines, selections, |block| {
        let end = if block.len() == 1 {
            block.end + 1
        } else {
            block.end
        };
        if end > lines.count() {
            return None;
        }
        let start = lines.starts[block.start];
        let mut joined = lines.get(block.start).trim_end().to_owned();
        let mut seam = joined.len();
        for line in block.start + 1..end {
            let line = lines.get(line).trim();
            seam = joined.len();
            if !joined.is_empty() && !line.is_empty() {
                joined.push(' ');
            }
            joined.push_str(line);
        }
        let range = lines.span(&(block.start..end));
        Some((range, joined, Box::new(move |_| start + seam)))
    })
}

/// Adds `unit` to the start of the selected lines, or takes one level away.
pub fn indent_lines(text: &str, selections: &[Selection], unit: &str, add: bool) -> Change {
    let lines = &Lines::new(text);
    each_block(lines, selections, |block| {
        let mut result = String::new();
        // For each line, where it started and starts now, and how much longer it is.
        let mut moved = Vec::new();
        let start = lines.starts[block.start];
        for line in block.clone() {
            let old = lines.get(line);
            if line > block.start {
                result.push('\n');
            }
            let at = start + result.len();
            if !add {
                let spaces = old.len() - old.trim_start_matches(' ').len();
                let width = if unit == "\t" { 4 } else { unit.len() };
                let cut = if old.starts_with('\t') {
                    1
                } else {
                    spaces.min(width)
                };
                result.push_str(&old[cut..]);
                moved.push((lines.starts[line], at, -(cut as isize)));
            } else if old.trim().is_empty() && block.len() > 1 {
                result.push_str(old);
                moved.push((lines.starts[line], at, 0));
            } else {
                result.push_str(unit);
                result.push_str(old);
                moved.push((lines.starts[line], at, unit.len() as isize));
            }
        }
        let span = lines.span(block);
        let (old_end, new_end) = (span.end, start + result.len());
        let place = move |at: usize| {
            if at > old_end {
                return new_end + (at - old_end);
            }
            let line = moved.partition_point(|&(old, ..)| old <= at) - 1;
            let (old, new, grown) = moved[line];
            new + (at - old).saturating_add_signed(grown)
        };
        Some((span, result, Box::new(place)))
    })
}

/// Adds an empty line above each caret's line, as far in as that line, and goes there.
pub fn insert_line_above(text: &str, selections: &[Selection]) -> Change {
    let lines = &Lines::new(text);
    let carets: Vec<_> = selections
        .iter()
        .map(|s| Selection::caret(s.focus))
        .collect();
    let mut wanted: Vec<_> = carets.iter().map(|caret| lines.of(caret.focus)).collect();
    wanted.sort_unstable();
    wanted.dedup();
    let mut change = Change::default();
    let mut grown = 0;
    for line in wanted {
        let line_text = lines.get(line);
        let indent = &line_text[..line_text.len() - line_text.trim_start().len()];
        let start = lines.starts[line];
        change.edits.push((start..start, format!("{indent}\n")));
        change
            .selections
            .push(Selection::caret(start + grown + indent.len()));
        grown += indent.len() + 1;
    }
    change
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tidy {
    SortAscending,
    SortDescending,
    /// Keeps the first of equal lines.
    RemoveDuplicates,
    TrimEnds,
}

/// Rearranges the selected lines, or all of them when no more than one is selected.
pub fn tidy_lines(text: &str, selections: &[Selection], how: Tidy) -> Change {
    let lines = &Lines::new(text);
    let mut blocks = lines.blocks(selections);
    blocks.retain(|block| block.len() > 1);
    let everything = blocks.is_empty();
    if everything {
        // An empty line at the end is only the last line break.
        let last = lines.count() - usize::from(lines.count() > 1 && text.ends_with('\n'));
        blocks.push(0..last);
    }
    let mut change = Change::default();
    let mut grown = 0;
    for block in blocks {
        let mut kept: Vec<_> = block.clone().map(|line| lines.get(line)).collect();
        match how {
            Tidy::SortAscending => kept.sort(),
            Tidy::SortDescending => kept.sort_by(|a, b| b.cmp(a)),
            Tidy::RemoveDuplicates => {
                let mut seen = HashSet::new();
                kept.retain(|line| seen.insert(*line));
            }
            Tidy::TrimEnds => {
                for line in &mut kept {
                    *line = line.trim_end();
                }
            }
        }
        let result = kept.join("\n");
        let span = lines.span(&block);
        let start = span.start.saturating_add_signed(grown);
        change.selections.push(Selection {
            anchor: start,
            focus: start + result.len(),
        });
        grown += result.len() as isize - span.len() as isize;
        if text[span.clone()] != result {
            change.edits.push((span, result));
        }
    }
    if everything {
        let new = text.len().saturating_add_signed(grown);
        let caret = selections.first().map_or(0, |selection| selection.focus);
        change.selections = vec![Selection::caret(caret.min(new))];
    }
    change
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Upper,
    Lower,
    Title,
}

/// Changes the case of the selected text, or of the word at each caret.
pub fn change_case(text: &str, selections: &[Selection], case: Case) -> Change {
    let mut order: Vec<_> = (0..selections.len()).collect();
    order.sort_by_key(|&index| selections[index].range().start);
    let mut change = Change {
        edits: Vec::new(),
        selections: selections.to_vec(),
    };
    let mut grown = 0;
    let mut end = 0;
    for index in order {
        let selection = selections[index];
        let mut range = selection.range();
        if range.is_empty() {
            range = word_at(text, selection.focus).unwrap_or(range);
        }
        // Two carets can be in the same word.
        if range.start < end {
            change.selections[index] = Selection::caret(end.saturating_add_signed(grown));
            continue;
        }
        end = range.end;
        let old = &text[range.clone()];
        let new = match case {
            Case::Upper => old.to_uppercase(),
            Case::Lower => old.to_lowercase(),
            Case::Title => title_case(old),
        };
        let start = range.start.saturating_add_signed(grown);
        let whole = Selection {
            anchor: start,
            focus: start + new.len(),
        };
        change.selections[index] = if selection.range().is_empty() {
            Selection::caret(whole.focus)
        } else if selection.anchor > selection.focus {
            Selection {
                anchor: whole.focus,
                focus: whole.anchor,
            }
        } else {
            whole
        };
        grown += new.len() as isize - old.len() as isize;
        if new != old {
            change.edits.push((range, new));
        }
    }
    change
}

fn title_case(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut in_word = false;
    for c in text.chars() {
        if in_word {
            result.extend(c.to_lowercase());
        } else {
            result.extend(c.to_uppercase());
        }
        in_word = c.is_alphanumeric() || c == '\'';
    }
    result
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The word that `at` is in or next to.
pub fn word_at(text: &str, at: usize) -> Option<Range<usize>> {
    let (before, after) = text.split_at(text.floor_char_boundary(at));
    let start = before.trim_end_matches(is_word_char).len();
    let end = text.len() - after.trim_start_matches(is_word_char).len();
    (start < end).then_some(start..end)
}

fn is_whole_word(text: &str, range: &Range<usize>) -> bool {
    !text[..range.start].ends_with(is_word_char) && !text[range.end..].starts_with(is_word_char)
}

fn occurrences<'a>(
    text: &'a str,
    needle: &'a str,
    whole: bool,
) -> impl Iterator<Item = Range<usize>> + 'a {
    text.match_indices(needle)
        .map(|(at, found)| at..at + found.len())
        .filter(move |range| !whole || is_whole_word(text, range))
}

fn like(first: Selection, range: Range<usize>) -> Selection {
    if first.anchor <= first.focus {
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
}

/// The next place with the text of the first selection that is not selected yet. `whole` leaves
/// out places inside a longer word.
pub fn next_occurrence(text: &str, selections: &[Selection], whole: bool) -> Option<Selection> {
    let first = *selections.first()?;
    let own = first.range();
    let needle = text.get(own.clone()).filter(|needle| !needle.is_empty())?;
    let mut taken: Vec<_> = selections.iter().map(|s| s.range()).collect();
    taken.sort_by_key(|range| range.start);
    let is_free = |range: &Range<usize>| {
        let at = taken.partition_point(|taken| taken.end <= range.start);
        taken.get(at).is_none_or(|taken| range.end <= taken.start)
    };
    let mut before = None;
    for range in occurrences(text, needle, whole).filter(is_free) {
        if range.start >= own.end {
            return Some(like(first, range));
        }
        before.get_or_insert(range);
    }
    before.map(|range| like(first, range))
}

/// Every place with the text of the first selection, at most [`MAX_SELECTIONS`]. The first
/// selection stays the first.
pub fn all_occurrences(text: &str, first: Selection, whole: bool) -> Vec<Selection> {
    let own = first.range();
    let mut all = vec![first];
    if !own.is_empty() {
        let others = occurrences(text, &text[own.clone()], whole)
            .filter(|range| range.end <= own.start || own.end <= range.start);
        all.extend(
            others
                .map(|range| like(first, range))
                .take(MAX_SELECTIONS - 1),
        );
    }
    all
}

/// Another caret in the line above or below all others, in the column of the first one.
pub fn caret_beside(text: &str, selections: &[Selection], down: bool) -> Option<Selection> {
    let lines = Lines::new(text);
    let first = selections.first()?.focus;
    let own = lines.of(first);
    let column = text[lines.starts[own]..first].chars().count();
    let used = selections.iter().map(|s| lines.of(s.focus));
    let line = if down {
        used.max()? + 1
    } else {
        used.min()?.checked_sub(1)?
    };
    let line_text = (line < lines.count()).then(|| lines.get(line))?;
    let byte = line_text.char_indices().nth(column);
    let byte = byte.map_or(line_text.trim_end_matches('\r').len(), |(byte, _)| byte);
    Some(Selection::caret(lines.starts[line] + byte))
}

/// A caret at the end of every selected line.
pub fn carets_at_ends(text: &str, selections: &[Selection]) -> Vec<Selection> {
    let lines = Lines::new(text);
    let blocks = lines.blocks(selections).into_iter().flatten();
    blocks
        .take(MAX_SELECTIONS)
        .map(|line| {
            let end = lines.starts[line] + lines.get(line).trim_end_matches('\r').len();
            Selection::caret(end)
        })
        .collect()
}

/// Makes selections cover their lines, with the line break. Doing it again adds the next line.
pub fn select_lines(text: &str, selections: &[Selection]) -> Vec<Selection> {
    let lines = Lines::new(text);
    let whole = selections.iter().map(|selection| {
        let range = selection.range();
        let next = lines.starts.get(lines.of(range.end) + 1);
        Selection {
            anchor: lines.starts[lines.of(range.start)],
            focus: next.copied().unwrap_or(text.len()),
        }
    });
    whole.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a text where `|` is a caret, and `[` and `]` are around a selection.
    fn read(marked: &str) -> (String, Vec<Selection>) {
        let mut text = String::new();
        let mut selections = Vec::new();
        let mut anchor = 0;
        for c in marked.chars() {
            match c {
                '|' => selections.push(Selection::caret(text.len())),
                '[' => anchor = text.len(),
                ']' => selections.push(Selection {
                    anchor,
                    focus: text.len(),
                }),
                _ => text.push(c),
            }
        }
        (text, selections)
    }

    fn write(text: &str, selections: &[Selection]) -> String {
        let mut marks = Vec::new();
        for selection in selections {
            let range = selection.range();
            if range.is_empty() {
                marks.push((range.start, '|'));
            } else {
                marks.push((range.start, '['));
                marks.push((range.end, ']'));
            }
        }
        marks.sort_by_key(|&(at, _)| std::cmp::Reverse(at));
        let mut text = text.to_owned();
        for (at, mark) in marks {
            text.insert(at, mark);
        }
        text
    }

    #[track_caller]
    fn check(from: &str, to: &str, run: impl Fn(&str, &[Selection]) -> Change) {
        let (mut text, selections) = read(from);
        let mut change = run(&text, &selections);
        for (range, new) in change.edits.into_iter().rev() {
            text.replace_range(range, &new);
        }
        change.selections.dedup();
        assert_eq!(write(&text, &change.selections), to);
    }

    #[test]
    fn moves_lines() {
        let up = |t: &str, s: &[Selection]| move_lines(t, s, false);
        let down = |t: &str, s: &[Selection]| move_lines(t, s, true);
        check("a\nb|b\nc", "b|b\na\nc", up);
        check("a\nb|b\nc", "a\nc\nb|b", down);
        check("a|\nb", "a|\nb", up);
        check("a\nb|", "a\nb|", down);
        check("x\n[a\nb]\ny\nz|\nw", "[a\nb]\nx\nz|\ny\nw", up);
        check("[a\n]b\nc", "b\n[a\n]c", down);
        check("[a\n]b", "b\n[a]", down);
    }

    #[test]
    fn copies_and_deletes_lines() {
        let up = |t: &str, s: &[Selection]| copy_lines(t, s, false);
        let down = |t: &str, s: &[Selection]| copy_lines(t, s, true);
        check("a|b\nc|", "ab\nc\na|b\nc|", down);
        check("a|b\nc\nd|", "ab\na|b\nc\nd\nd|", down);
        check("a|b\nc", "a|b\nab\nc", up);
        check("ab\nc|d\nğğ", "ab\n|ğğ", delete_lines);
        check("ab\nc|d", "a|b", delete_lines);
        check("a|\nb\nc|\nd", "b|\nd|", delete_lines);
        check("[a\nb]", "|", delete_lines);
        check("a|", "|", delete_lines);
    }

    #[test]
    fn joins_lines() {
        check("a|  \n   b\nc", "a| b\nc", join_lines);
        check("[a\n\n b\nc]\nd", "a b| c\nd", |t, s| {
            let mut change = join_lines(t, s);
            change.selections.truncate(1);
            change
        });
        check("a|", "a|", join_lines);
        check("a|\nb\nc|\nd", "a| b\nc| d", join_lines);
    }

    #[test]
    fn indents_lines() {
        let add = |t: &str, s: &[Selection]| indent_lines(t, s, "  ", true);
        let cut = |t: &str, s: &[Selection]| indent_lines(t, s, "  ", false);
        check("a|b\nc", "  a|b\nc", add);
        check("[a\n\nb]\nc", "  [a\n\n  b]\nc", add);
        check("[a\n]b", "  [a\n]b", add);
        check("  a|b\n   c|", "a|b\n c|", cut);
        check(" | a", "|a", cut);
        check("\t\ta|", "\ta|", cut);
    }

    #[test]
    fn inserts_a_line_above() {
        check("a\n  b|b|\nc|", "a\n  |\n  bb\n|\nc", insert_line_above);
    }

    #[test]
    fn tidies_lines() {
        let tidy = |how| move |t: &str, s: &[Selection]| tidy_lines(t, s, how);
        check("b|\na\nc\n", "a|\nb\nc\n", tidy(Tidy::SortAscending));
        check("x\n[a\nb]\ny", "x\n[b\na]\ny", tidy(Tidy::SortDescending));
        check("[a\nb\na]\nb", "[a\nb]\nb", tidy(Tidy::RemoveDuplicates));
        check("a  \n\t\nb |", "a\n\nb|", tidy(Tidy::TrimEnds));
    }

    #[test]
    fn changes_case() {
        let case = |case| move |t: &str, s: &[Selection]| change_case(t, s, case);
        check("a_b| c", "A_B| c", case(Case::Upper));
        check("[ß] [x]", "[SS] [X]", case(Case::Upper));
        check("[don't STOP]", "[Don't Stop]", case(Case::Title));
        check(" | ", " | ", case(Case::Lower));
    }

    #[test]
    fn finds_occurrences() {
        let (text, mut all) = read("fo foo [fo] x fo.fo");
        let mut found = Vec::new();
        while let Some(next) = next_occurrence(&text, &all, true) {
            found.push(next.range().start);
            all.insert(0, next);
        }
        assert_eq!(found, [12, 15, 0]);
        let (text, one) = read("fo foo [fo]");
        assert_eq!(next_occurrence(&text, &one, false).unwrap().focus, 2);
        assert_eq!(all_occurrences(&text, one[0], false).len(), 3);
        assert_eq!(all_occurrences(&text, one[0], true).len(), 2);
        assert_eq!(next_occurrence("a", &[Selection::caret(0)], false), None);
    }

    #[test]
    fn places_carets() {
        let (text, mut all) = read("ğbc|d\n\nabcd");
        all.push(caret_beside(&text, &all, true).unwrap());
        all.push(caret_beside(&text, &all, true).unwrap());
        assert_eq!(caret_beside(&text, &all, true), None);
        assert_eq!(caret_beside(&text, &all, false), None);
        assert_eq!(write(&text, &all), "ğbc|d\n|\nabc|d");
        let (text, all) = read("a[b\nc]d\ne");
        assert_eq!(write(&text, &carets_at_ends(&text, &all)), "ab|\ncd|\ne");
        let (text, all) = read("a|b\ncd\ne");
        let once = select_lines(&text, &all);
        assert_eq!(write(&text, &once), "[ab\n]cd\ne");
        assert_eq!(write(&text, &select_lines(&text, &once)), "[ab\ncd\n]e");
    }
}
