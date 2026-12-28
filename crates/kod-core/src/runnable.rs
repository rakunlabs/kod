//! Finds the tests and programs in a text that can be run on their own.

use regex::Regex;

/// Patterns, each with a group `name`.
pub struct Finder(Vec<Option<Regex>>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub line: usize,
    pub name: String,
    /// The index of the pattern.
    pub pattern: usize,
}

impl Finder {
    /// Each pattern can come with one that the path has to match. Paths have `/` in them.
    pub fn new<'a>(
        patterns: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
        path: &str,
    ) -> Self {
        let patterns = patterns.into_iter().map(|(pattern, files)| {
            if let Some(files) = files
                && !Regex::new(files).is_ok_and(|files| files.is_match(path))
            {
                return None;
            }
            Regex::new(&format!("(?m){pattern}")).ok()
        });
        Self(patterns.collect())
    }

    /// In the order of the lines, at most one for each.
    pub fn find(&self, text: &str) -> Vec<Found> {
        let mut places = Vec::new();
        for (index, pattern) in self.0.iter().enumerate() {
            let matches = pattern.iter().flat_map(|p| p.captures_iter(text));
            let names = matches.filter_map(|found| found.name("name"));
            places.extend(names.map(|name| (name.start(), name.as_str(), index)));
        }
        places.sort_unstable();
        let (mut line, mut counted) = (0, 0);
        let mut found: Vec<Found> = Vec::new();
        for (at, name, pattern) in places {
            line += text[counted..at].matches('\n').count();
            counted = at;
            if found.last().is_none_or(|last| last.line != line) {
                found.push(Found {
                    line,
                    name: name.to_owned(),
                    pattern,
                });
            }
        }
        found
    }
}

/// A command as it is typed in a shell: one like `sh`, or PowerShell.
pub fn command_line(command: &str, args: &[String], powershell: bool) -> String {
    let mut line = command.to_owned();
    for arg in args {
        let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=".contains(c);
        line.push(' ');
        if !arg.is_empty() && arg.chars().all(plain) {
            line += arg;
        } else {
            let quote = if powershell { "''" } else { r"'\''" };
            line += &format!("'{}'", arg.replace('\'', quote));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_can_run() {
        let patterns = [
            (r"^func (?P<name>Test\w*)\(", Some(r"_test\.go$")),
            (r"^func (?P<name>main)\(\)", None),
            ("(", None),
        ];
        let text = "// é\nfunc TestA(t) {}\n\n func TestB(\nfunc main() {}\n";
        let of = |path| {
            let found = Finder::new(patterns, path).find(text).into_iter();
            found
                .map(|f| (f.line, f.name, f.pattern))
                .collect::<Vec<_>>()
        };
        let main = (4, "main".to_owned(), 1);
        assert_eq!(of("a/b_test.go"), [(1, "TestA".into(), 0), main.clone()]);
        assert_eq!(of("a/b.go"), [main]);
    }

    #[test]
    fn quotes_what_shells_would_change() {
        let args = ["-run".into(), "^A$".into(), "it's".into()];
        assert_eq!(command_line("go", &args, false), r"go -run '^A$' 'it'\''s'");
        assert_eq!(command_line("go", &args, true), "go -run '^A$' 'it''s'");
    }
}
