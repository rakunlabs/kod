//! Text with columns, such as CSV.

use std::ops::Range;

/// Only so much of the text decides what separates its columns.
const SAMPLE_LINES: usize = 20;
const SAMPLE_BYTES: usize = 64 * 1024;

/// The bytes of each field of a row.
pub type Row = Vec<Range<usize>>;

/// Finds which of the `candidates` separates the columns: the one that gives most rows the same
/// number of them, and then the most columns.
pub fn separator(text: &str, candidates: &str) -> Option<char> {
    let end = text.floor_char_boundary(SAMPLE_BYTES);
    let sample = &text[..end];
    let lines = sample.match_indices('\n').nth(SAMPLE_LINES - 1);
    let sample = &sample[..lines.map_or(end, |(at, _)| at)];
    let score = |&separator: &char| {
        let rows = rows(sample, separator);
        let columns = rows.first().map_or(0, Vec::len);
        let same = rows.iter().filter(|row| row.len() == columns).count();
        (columns > 1, same, columns)
    };
    // The first of equal ones wins.
    candidates.chars().rev().max_by_key(score)
}

/// Splits the text. A field in quotes can have separators and line breaks in it, except when tabs
/// separate the columns. Empty lines are no rows.
pub fn rows(text: &str, separator: char) -> Vec<Row> {
    let quotes = separator != '\t';
    let bytes = text.as_bytes();
    let mut separator_bytes = [0; 4];
    let separator = separator.encode_utf8(&mut separator_bytes).as_bytes();
    let (mut rows, mut row) = (Vec::new(), Row::new());
    let (mut start, mut at) = (0, 0);
    loop {
        if quotes {
            let open = at + bytes[at..].iter().take_while(|b| **b == b' ').count();
            if bytes.get(open) == Some(&b'"') {
                // A quote that never ends is only a character.
                at = end_of_quoted(bytes, open).unwrap_or(at);
            }
        }
        while at < bytes.len() && bytes[at] != b'\n' && !bytes[at..].starts_with(separator) {
            at += 1;
        }
        let ends_row = bytes.get(at).is_none_or(|b| *b == b'\n');
        let mut end = at;
        if ends_row && end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        if !ends_row {
            row.push(start..end);
            at += separator.len();
        } else {
            if end > start || !row.is_empty() {
                row.push(start..end);
                rows.push(std::mem::take(&mut row));
            }
            if at >= bytes.len() {
                return rows;
            }
            at += 1;
        }
        start = at;
    }
}

/// Where the quote that opens at `open` ends. Two quotes stand for one in it.
fn end_of_quoted(bytes: &[u8], open: usize) -> Option<usize> {
    let mut at = open + 1;
    while at < bytes.len() {
        if bytes[at] != b'"' {
            at += 1;
        } else if bytes.get(at + 1) == Some(&b'"') {
            at += 2;
        } else {
            return Some(at + 1);
        }
    }
    None
}

/// What a field means, without its quotes.
pub fn value(field: &str) -> String {
    let field = field.trim();
    let inside = field.strip_prefix('"').and_then(|f| f.strip_suffix('"'));
    inside.map_or_else(|| field.to_owned(), |inside| inside.replace("\"\"", "\""))
}

/// The index of the row and the column that a byte is in.
pub fn place(rows: &[Row], byte: usize) -> Option<(usize, usize)> {
    let row = rows.partition_point(|row| row.last().is_some_and(|last| last.end < byte));
    let column = rows.get(row)?.iter().position(|field| field.end >= byte)?;
    (rows[row][column].start <= byte).then_some((row, column))
}

/// Puts another text in place of each field.
fn map(text: &str, rows: &[Row], new: impl Fn(&str, usize, bool) -> String) -> String {
    let (mut out, mut done) = (String::with_capacity(text.len()), 0);
    for row in rows {
        for (column, field) in row.iter().enumerate() {
            out.push_str(&text[done..field.start]);
            let last = column + 1 == row.len();
            out.push_str(&new(&text[field.clone()], column, last));
            done = field.end;
        }
    }
    out.push_str(&text[done..]);
    out
}

/// Makes the columns as wide as their widest field, with spaces.
pub fn align(text: &str, rows: &[Row]) -> String {
    let width = |field: &str| field.trim_end().chars().count();
    let mut widths: Vec<usize> = Vec::new();
    for row in rows {
        widths.resize(widths.len().max(row.len()), 0);
        for (field, widest) in row.iter().zip(&mut widths) {
            let field = &text[field.clone()];
            // One with line breaks can't be aligned.
            if !field.contains('\n') {
                *widest = (*widest).max(width(field));
            }
        }
    }
    map(text, rows, |field, column, last| {
        let spaces = widths[column].saturating_sub(width(field));
        let spaces = if last || field.contains('\n') {
            0
        } else {
            spaces
        };
        format!("{}{}", field.trim_end(), " ".repeat(spaces))
    })
}

/// Removes the spaces around the fields.
pub fn shrink(text: &str, rows: &[Row]) -> String {
    map(text, rows, |field, _, _| field.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str, separator: char) -> Vec<Vec<&str>> {
        let rows = rows(text, separator);
        let fields = |row: Row| row.into_iter().map(|field| &text[field]).collect();
        rows.into_iter().map(fields).collect()
    }

    #[test]
    fn splits_rows() {
        let text = "a,b\r\n\"x, \"\"y\"\"\nz\",ç\n\n,\n";
        let quoted = "\"x, \"\"y\"\"\nz\"";
        assert_eq!(split(text, ','), [["a", "b"], [quoted, "ç"], ["", ""]]);
        assert_eq!(value(quoted), "x, \"y\"\nz");
        assert_eq!(split("a, \"b,c\" ,d", ','), [["a", " \"b,c\" ", "d"]]);
        assert_eq!(split("5\",a\nb,c", ','), [["5\"", "a"], ["b", "c"]]);
        assert_eq!(split("\"a,b\nc,d", ','), [["\"a", "b"], ["c", "d"]]);
        assert_eq!(split("\"a\tb", '\t'), [["\"a", "b"]]);
        assert!(split("", ',').is_empty());
    }

    #[test]
    fn finds_the_separator() {
        let of = |text| separator(text, ",;|\t");
        assert_eq!(of("a;b;c\n1,5;2;3\n1,5;2;3"), Some(';'));
        assert_eq!(of("a,b\n1,2"), Some(','));
        assert_eq!(of("a\tb, c\n1\t2"), Some('\t'));
        assert_eq!(of("one column\n"), Some(','));
    }

    #[test]
    fn aligns_and_shrinks() {
        let text = "a,bb,c\nççç,b,\n\"x\ny\",1,2\n";
        let aligned = align(text, &rows(text, ','));
        assert_eq!(aligned, "a  ,bb,c\nççç,b ,\n\"x\ny\",1 ,2\n");
        assert_eq!(align(&aligned, &rows(&aligned, ',')), aligned);
        assert_eq!(shrink(&aligned, &rows(&aligned, ',')), text);
    }

    #[test]
    fn finds_places() {
        let text = "ab,c\n\nd,\n";
        let rows = rows(text, ',');
        let of = |byte| place(&rows, byte);
        assert_eq!(
            [of(0), of(2), of(3), of(4)],
            [Some((0, 0)), Some((0, 0)), Some((0, 1)), Some((0, 1))]
        );
        assert_eq!(
            [of(5), of(6), of(8), of(9)],
            [None, Some((1, 0)), Some((1, 1)), None]
        );
    }
}
