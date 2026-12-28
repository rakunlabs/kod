//! Text transformations behind editing commands.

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
    fn converts_indentation_but_not_other_tabs() {
        let tabs = "a\n\tb\tc\n\t\t d\n";
        let spaces = "a\n    b\tc\n         d\n";
        assert_eq!(convert_indent(tabs, false, 4), spaces);
        assert_eq!(convert_indent(spaces, true, 4), tabs);
        assert_eq!(convert_indent("  \tx", false, 4), "    x");
    }
}
