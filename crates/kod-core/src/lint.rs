//! Reads what linters print.

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Level {
    Error,
    Warning,
    Information,
}

/// A problem in a file. Lines and columns count from 0.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// `None` when the linter doesn't name the file.
    pub file: Option<String>,
    pub line: usize,
    /// In characters. `None` for the whole line.
    pub column: Option<usize>,
    pub level: Level,
    pub message: String,
}

/// Finds the problems in `output`. `pattern` is a regular expression for a line, with the groups
/// `line` and `message`, and if the linter has them `file`, `column` and `severity`.
pub fn problems(output: &str, pattern: &str) -> Result<Vec<Problem>, String> {
    let pattern = Regex::new(pattern).map_err(|e| e.to_string())?;
    let read = |line: &str| {
        let found = pattern.captures(line)?;
        let get = |name| found.name(name).map(|part| part.as_str());
        let number = |name| get(name)?.parse::<usize>().ok()?.checked_sub(1);
        let level = match get("severity").unwrap_or_default() {
            "error" | "fatal" => Level::Error,
            "info" | "note" | "style" => Level::Information,
            _ => Level::Warning,
        };
        let words: Vec<_> = get("message")?.split_whitespace().collect();
        Some(Problem {
            file: get("file").map(str::to_owned),
            line: number("line")?,
            column: number("column"),
            level,
            message: words.join(" "),
        })
    };
    Ok(output.lines().filter_map(read).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lines_with_and_without_the_parts() {
        let pattern = r"^(?P<file>.+?):(?P<line>\d+):(?:(?P<column>\d+):)? (?:(?P<severity>error|note): )?(?P<message>.+)$";
        let output = "Checking\nC:\\a.go:3:5: error: bad   thing\nb.go:2: odd\nc.go:0: none\n";
        let found = problems(output, pattern).unwrap();
        let file = |name: &str| Some(name.to_owned());
        assert_eq!(
            found,
            [
                Problem {
                    file: file("C:\\a.go"),
                    line: 2,
                    column: Some(4),
                    level: Level::Error,
                    message: "bad thing".into(),
                },
                Problem {
                    file: file("b.go"),
                    line: 1,
                    column: None,
                    level: Level::Warning,
                    message: "odd".into(),
                },
            ]
        );
        assert!(problems("", "(").is_err());
    }
}
