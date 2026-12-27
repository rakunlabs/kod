//! Text transformations behind editing commands.

/// Comments out every line of `block`, or uncomments them when all are commented already.
/// Blank lines stay as they are.
pub fn toggle_comment(block: &str, token: &str) -> String {
    let filled = || block.split('\n').filter(|line| !line.trim().is_empty());
    let commented =
        filled().next().is_some() && filled().all(|line| line.trim_start().starts_with(token));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_comments_and_keeps_indentation() {
        let code = "    if a {\n\n        b();\n    }";
        let commented = "    // if a {\n\n    //     b();\n    // }";
        assert_eq!(toggle_comment(code, "//"), commented);
        assert_eq!(toggle_comment(commented, "//"), code);
        assert_eq!(toggle_comment("#a\nb", "#"), "# #a\n# b");
        assert_eq!(toggle_comment("", "#"), "");
    }
}
