//! Text transformations behind editing commands.

use std::ops::Range;

use imara_diff::{Algorithm, Diff, InternedInput};

/// Comments out every line of `block`, or uncomments them when all are commented already.
/// Blank lines stay as they are.
pub fn toggle_comment(block: &str, token: &str) -> String {
    let filled = || block.split('\n').filter(|line| !line.trim().is_empty());
    let has_token = |line: &str| line[indent_len(line)..].starts_with(token);
    let commented = filled().next().is_some() && filled().all(has_token);
    let indent = filled().map(indent_len).min().unwrap_or(0);

    let lines = block.split('\n').map(|line| {
        if line.trim().is_empty() {
            line.to_owned()
        } else if commented {
            let (indent, rest) = line.split_at(indent_len(line));
            let rest = &rest[token.len()..];
            format!("{indent}{}", rest.strip_prefix(' ').unwrap_or(rest))
        } else {
            let (indent, rest) = line.split_at(indent);
            format!("{indent}{token} {rest}")
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn indent_len(line: &str) -> usize {
    line.bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count()
}

/// Rewrites the start of every line with tabs or with spaces. A tab is `width` columns.
pub fn convert_indent(text: &str, tabs: bool, width: usize) -> String {
    let width = width.max(1);
    let lines = text.split('\n').map(|line| {
        let (indent, rest) = line.split_at(indent_len(line));
        let columns = indent.bytes().fold(0, |at, byte| match byte {
            b'\t' => (at / width + 1) * width,
            _ => at + 1,
        });
        if tabs {
            let (tabs, spaces) = (columns / width, columns % width);
            format!("{}{}{rest}", "\t".repeat(tabs), " ".repeat(spaces))
        } else {
            format!("{}{rest}", " ".repeat(columns))
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The lines to replace to turn `old` into `new`, so that the rest stays where it is.
pub fn edits(old: &str, new: &str) -> Vec<(Range<usize>, String)> {
    let starts = |text: &str| {
        let mut at = 0;
        let mut starts = vec![0];
        starts.extend(text.split_inclusive('\n').map(|line| {
            at += line.len();
            at
        }));
        starts
    };
    let (old_starts, new_starts) = (starts(old), starts(new));
    let mut input: InternedInput<&str> = InternedInput::default();
    input.update_before(old.split_inclusive('\n'));
    input.update_after(new.split_inclusive('\n'));
    let diff = Diff::compute(Algorithm::Histogram, &input);
    let edits = diff.hunks().map(|hunk| {
        let bytes = |starts: &[usize], lines: Range<u32>| {
            starts[lines.start as usize]..starts[lines.end as usize]
        };
        let text = &new[bytes(&new_starts, hunk.after)];
        (bytes(&old_starts, hunk.before), text.to_owned())
    });
    edits.collect()
}

/// As [`edits`], but only with what is different in the lines, so that two people can change one line.
pub fn small_edits(old: &str, new: &str) -> Vec<(Range<usize>, String)> {
    let small = edits(old, new).into_iter().map(|(range, new)| {
        let old = &old[range.clone()];
        let same = |(a, b): &(char, char)| a == b;
        let start = old.chars().zip(new.chars()).take_while(same);
        let start: usize = start.map(|(char, _)| char.len_utf8()).sum();
        let ends = old[start..].chars().rev().zip(new[start..].chars().rev());
        let end: usize = ends.take_while(same).map(|(char, _)| char.len_utf8()).sum();
        let part = new[start..new.len() - end].to_owned();
        (range.start + start..range.end - end, part)
    });
    small.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_comments_and_keeps_indentation() {
        let code = "    if a {\n\n        b();\n    }";
        let commented = "    // if a {\n\n    //     b();\n    // }";
        assert_eq!(toggle_comment(code, "//"), commented);
        assert_eq!(toggle_comment(commented, "//"), code);
        // This space is not indentation.
        assert_eq!(toggle_comment("\u{3000}// x", "//"), "// \u{3000}// x");
        assert_eq!(toggle_comment("#a\nb", "#"), "# #a\n# b");
        assert_eq!(toggle_comment("", "#"), "");
    }

    #[test]
    fn edits_lead_to_the_new_text() {
        let texts = ["", "a", "a\n", "a\nb\nc\n", "a\n  b\nc", "x\na\nc\n\n"];
        for old in texts {
            for new in texts {
                let mut result = old.to_owned();
                for (range, text) in edits(old, new).into_iter().rev() {
                    result.replace_range(range, &text);
                }
                assert_eq!(result, new);
                let mut result = old.to_owned();
                for (range, text) in small_edits(old, new).into_iter().rev() {
                    result.replace_range(range, &text);
                }
                assert_eq!(result, new);
            }
        }
        assert_eq!(edits(texts[3], "a\nB\nc\n"), [(2..4, "B\n".into())]);
        assert_eq!(small_edits("a\nxğy\n", "a\nxşy\n"), [(3..5, "ş".into())]);
        assert_eq!(small_edits("aa\n", "aaa\n"), [(2..2, "a".into())]);
    }

    #[test]
    fn converts_indentation_but_not_other_tabs() {
        let tabs = "a\n\tb\tc\n\t\t d\n";
        let spaces = "a\n    b\tc\n         d\n";
        assert_eq!(convert_indent(tabs, false, 4), spaces);
        assert_eq!(convert_indent(spaces, true, 4), tabs);
        assert_eq!(convert_indent("  \tx", false, 4), "    x");
    }
}
