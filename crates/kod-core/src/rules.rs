//! Colors a text by regular expressions, for languages that no highlighter knows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use regex::Regex;

thread_local! {
    /// Making them takes longer than using them. `None` for a mistake.
    static MADE: RefCell<HashMap<String, Option<Regex>>> = RefCell::default();
}

/// What each pattern finds, with its index, in the order of the text. A pattern with a group finds
/// only that group. Earlier patterns win.
pub fn find<'a>(
    text: &str,
    patterns: impl IntoIterator<Item = &'a str>,
) -> Vec<(Range<usize>, usize)> {
    let mut found: Vec<(Range<usize>, usize)> = Vec::new();
    for (index, pattern) in patterns.into_iter().enumerate() {
        let regex = MADE.with_borrow_mut(|made| {
            let make = || Regex::new(&format!("(?m){pattern}")).ok();
            made.entry(pattern.to_owned()).or_insert_with(make).clone()
        });
        let Some(regex) = regex else { continue };
        let ranges = regex.captures_iter(text).filter_map(|captures| {
            let range = captures.get(1).or(captures.get(0))?.range();
            (!range.is_empty()).then_some(range)
        });
        // Those before are in order and don't overlap.
        let mut merged = Vec::with_capacity(found.len());
        let mut old = found.into_iter().peekable();
        for range in ranges {
            while let Some(before) = old.next_if(|(before, _)| before.end <= range.start) {
                merged.push(before);
            }
            if old.peek().is_none_or(|(next, _)| next.start >= range.end) {
                merged.push((range, index));
            }
        }
        merged.extend(old);
        found = merged;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_patterns_win() {
        let text = "go 1.2 // go 1\ngo x";
        let found = find(text, ["//.*", r"^go (\S+)", "(", "go|1"]);
        let shown: Vec<_> = found.iter().map(|(r, i)| (&text[r.clone()], *i)).collect();
        let expected = [("go", 3), ("1.2", 1), ("// go 1", 0), ("go", 3), ("x", 1)];
        assert_eq!(shown, expected);
    }
}
