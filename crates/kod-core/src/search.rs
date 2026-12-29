//! Finding text in documents, folders and lists.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use ignore::WalkState;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::{file, workspace};

/// A folder search stops after this many matches.
pub const MAX_MATCHES: usize = 1000;

/// How much of a long line a [`Match`] keeps.
const MAX_LINE_CHARS: usize = 200;

/// A pattern that only matches `text`.
pub fn escape(text: &str) -> String {
    regex::escape(text)
}

/// How to understand the text to search for.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Options {
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

/// Text to search for.
#[derive(Clone, Debug)]
pub struct Query {
    regex: Regex,
    literal: bool,
}

impl Query {
    /// `None` when there is nothing to search for, and an error when the pattern has a mistake.
    pub fn new(text: &str, options: Options) -> Result<Option<Self>, String> {
        if text.is_empty() {
            return Ok(None);
        }
        let mut pattern = if options.regex {
            text.to_owned()
        } else {
            regex::escape(text)
        };
        if options.word {
            pattern = format!(r"\b{{start-half}}(?:{pattern})\b{{end-half}}");
        }
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(!options.case)
            .multi_line(true)
            .crlf(true)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Some(Self {
            regex,
            literal: !options.regex,
        }))
    }

    pub fn find_all(&self, text: &str) -> Vec<Range<usize>> {
        let found = self.regex.find_iter(text);
        found.map(|found| found.range()).collect()
    }

    /// The text with all matches replaced, except empty ones, and how many there were.
    fn replace_all(&self, text: &str, with: &str) -> (String, usize) {
        let (mut new, mut done, mut count) = (String::new(), 0, 0);
        for found in self.regex.find_iter(text).filter(|found| !found.is_empty()) {
            new.push_str(&text[done..found.start()]);
            new.push_str(&self.replacement(text, &found.range(), with));
            done = found.end();
            count += 1;
        }
        new.push_str(&text[done..]);
        (new, count)
    }

    /// What replaces the match at `found`. In the replacement for a pattern, `$1` is what the
    /// first group matched, `$&` the whole match, and `\n` and `\t` a line break and a tab.
    pub fn replacement(&self, text: &str, found: &Range<usize>, with: &str) -> String {
        if self.literal {
            return with.to_owned();
        }
        let groups = self.regex.captures_at(text, found.start);
        let group = |number| {
            let group = groups.as_ref().and_then(|groups| groups.get(number));
            group.map_or("", |group| group.as_str())
        };
        let count = self.regex.captures_len();
        let mut out = String::new();
        let mut rest = with.chars().peekable();
        while let Some(c) = rest.next() {
            let next = rest.peek().copied();
            match (c, next) {
                ('\\', Some('n')) => out.push('\n'),
                ('\\', Some('t')) => out.push('\t'),
                ('\\', Some('\\')) => out.push('\\'),
                ('$', Some('$')) => out.push('$'),
                ('$', Some('&')) => out.push_str(group(0)),
                ('$', Some(digit @ '0'..='9')) => {
                    let mut number = digit as usize - '0' as usize;
                    rest.next();
                    // `$12` is the group 12 only if there are so many.
                    if let Some(digit) = rest.peek().and_then(|c| c.to_digit(10))
                        && number * 10 + (digit as usize) < count
                        && number > 0
                    {
                        number = number * 10 + digit as usize;
                        rest.next();
                    }
                    out.push_str(group(number));
                    continue;
                }
                _ => {
                    out.push(c);
                    continue;
                }
            }
            rest.next();
        }
        out
    }
}

/// A match in a file.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Match {
    /// Relative to the root, separated by `/`.
    pub path: String,
    /// Counted from 0.
    pub line: usize,
    /// The bytes of the match within its line.
    pub columns: Range<usize>,
    /// The line, without its indentation.
    pub preview: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Matches {
    pub matches: Vec<Match>,
    pub truncated: bool,
}

/// Calls `visit` with the path and the text of each file under `root` that [`workspace::list`]
/// would list. `open` has the text of files that may differ from what is on disk.
fn each_text(
    root: &Path,
    open: &HashMap<PathBuf, String>,
    stop: impl Fn() -> bool + Sync,
    visit: impl Fn(&Path, &str) + Sync,
) {
    workspace::walk(root).build_parallel().run(|| {
        Box::new(|entry| {
            if stop() {
                return WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            if entry.file_type().is_some_and(|kind| kind.is_file()) {
                let path = entry.path();
                match open.get(path) {
                    Some(text) => visit(path, text),
                    None => {
                        if let Ok(loaded) = file::load(path) {
                            visit(path, &loaded.text);
                        }
                    }
                }
            }
            WalkState::Continue
        })
    });
}

/// Searches the files under `root` that [`workspace::list`] would list. `unsaved` has the text of
/// files that differ from what is on disk. Gives up early once `cancelled` returns true.
pub fn search_folder(
    root: &Path,
    query: &Query,
    unsaved: &HashMap<PathBuf, String>,
    cancelled: impl Fn() -> bool + Sync,
) -> Matches {
    let found = Mutex::new(Vec::new());
    let count = AtomicUsize::new(0);
    let stop = || cancelled() || count.load(Ordering::Relaxed) > MAX_MATCHES;
    each_text(root, unsaved, stop, |path, text| {
        let Some(path) = workspace::relative(root, path) else {
            return;
        };
        let matches = search_text(&path, text, query);
        count.fetch_add(matches.len(), Ordering::Relaxed);
        let mut found = found.lock().unwrap_or_else(|e| e.into_inner());
        found.extend(matches);
    });
    let mut matches = found.into_inner().unwrap_or_else(|e| e.into_inner());
    matches.sort_by(|a, b| {
        (&a.path, a.line, a.columns.start).cmp(&(&b.path, b.line, b.columns.start))
    });
    let truncated = matches.len() > MAX_MATCHES;
    matches.truncate(MAX_MATCHES);
    Matches { matches, truncated }
}

/// What replacing would do to a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replacement {
    pub path: PathBuf,
    pub old: String,
    pub new: String,
    /// How many matches are replaced.
    pub count: usize,
}

/// Finds what replacing all matches under `root` would do, without a limit. Changes nothing.
/// `open` has the text of the files that are open.
pub fn plan_replace(
    root: &Path,
    query: &Query,
    with: &str,
    open: &HashMap<PathBuf, String>,
    cancelled: impl Fn() -> bool + Sync,
) -> Vec<Replacement> {
    let plan = Mutex::new(Vec::new());
    each_text(root, open, cancelled, |path, text| {
        let (new, count) = query.replace_all(text, with);
        if new != text {
            let mut plan = plan.lock().unwrap_or_else(|e| e.into_inner());
            plan.push(Replacement {
                path: path.to_owned(),
                old: text.to_owned(),
                new,
                count,
            });
        }
    });
    let mut plan = plan.into_inner().unwrap_or_else(|e| e.into_inner());
    plan.sort_by(|a, b| a.path.cmp(&b.path));
    plan
}

/// Changes a file on disk, unless it is no longer what the plan was made for.
pub fn replace_in_file(change: &Replacement) -> Result<(), String> {
    let failed = |e: String| format!("Could not change {}: {e}", change.path.display());
    let loaded = file::load(&change.path).map_err(|e| failed(e.to_string()))?;
    if loaded.stamp.is_none() || loaded.text != change.old {
        return Err(failed("it has just changed on disk".into()));
    }
    let (format, stamp) = (loaded.format, loaded.stamp);
    let saved = file::save(&change.path, &change.new, format, stamp, false);
    saved.map(drop).map_err(|e| failed(e.to_string()))
}

fn search_text(path: &str, text: &str, query: &Query) -> Vec<Match> {
    let mut matches = Vec::new();
    let (mut line, mut line_start) = (0, 0);
    let found = query
        .regex
        .find_iter(text)
        .filter(|found| !found.is_empty());
    for found in found.take(MAX_MATCHES + 1) {
        let before = &text[line_start..found.start()];
        line += before.matches('\n').count();
        if let Some(newline) = before.rfind('\n') {
            line_start += newline + 1;
        }
        let content = text[line_start..].lines().next().unwrap_or_default();
        matches.push(Match {
            path: path.to_owned(),
            line,
            columns: found.start() - line_start..found.end() - line_start,
            preview: content.trim().chars().take(MAX_LINE_CHARS).collect(),
        });
    }
    matches
}

/// The indices of the `items` that fuzzily match `query`, best first, at most `limit` of them.
pub fn fuzzy<T: AsRef<str>>(items: &[T], query: &str, limit: usize) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..items.len().min(limit)).collect();
    }
    let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut buffer = Vec::new();
    let mut scored: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let item = item.as_ref();
            let score = pattern.score(Utf32Str::new(item, &mut buffer), &mut matcher)?;
            Some((Reverse(score), item.len(), index))
        })
        .collect();
    scored.sort_unstable();
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, index)| index)
        .collect()
}

/// Like [`fuzzy`], but items that start with `query` come first, and among equal ones the order
/// they are in stays.
pub fn complete<T: AsRef<str>>(items: &[T], query: &str, limit: usize) -> Vec<usize> {
    let mut found = fuzzy(items, query, items.len());
    if !query.is_empty() {
        let starts = |index: usize| {
            let start = items[index].as_ref().get(..query.len());
            start.is_some_and(|start| start.eq_ignore_ascii_case(query))
        };
        // The best match is not what sets apart items that all start with the query.
        let mut first: Vec<_> = found.iter().copied().filter(|&i| starts(i)).collect();
        first.sort_unstable();
        found.retain(|&index| !starts(index));
        found.splice(..0, first);
    }
    found.truncate(limit);
    found
}

#[cfg(test)]
mod tests {
    #[test]
    fn completions_that_start_with_the_word_come_first() {
        let items = ["iter().sum", "sum_all", "Sum", "as", "x"];
        assert_eq!(complete(&items, "sum", 9), [1, 2, 0]);
        assert_eq!(complete(&items, "su", 1), [1]);
        assert_eq!(complete(&items, "", 2), [0, 1]);
    }

    use std::fs;

    use super::*;

    fn query(text: &str, options: Options) -> Query {
        Query::new(text, options).unwrap().unwrap()
    }

    #[test]
    fn follows_the_options() {
        let none = Options::default();
        let find = |text, options, within| query(text, options).find_all(within);
        assert_eq!(find("App", none, "App app"), [0..3, 4..7]);
        let case = Options { case: true, ..none };
        assert_eq!(find("App", case, "App app"), std::slice::from_ref(&(0..3)));
        assert_eq!(find("a.b", none, "axb a.b"), std::slice::from_ref(&(4..7)));
        assert_eq!(find("ğı", none, "xĞIğı").last(), Some(&(4..8)));
        let word = Options { word: true, ..none };
        assert_eq!(find("a", word, "a ab b.a"), [0..1, 7..8]);
        assert_eq!(find("$a", word, "$a $ab"), std::slice::from_ref(&(0..2)));
        let regex = Options {
            regex: true,
            ..none
        };
        assert_eq!(find(r"^\w+$", regex, "ab\r\nc d\r\ne"), [0..2, 9..10]);
        assert!(Query::new("", none).unwrap().is_none());
        assert!(Query::new("(", regex).is_err());
        assert!(Query::new("(", none).is_ok());
    }

    #[test]
    fn fills_in_the_groups() {
        let regex = Options {
            regex: true,
            ..Options::default()
        };
        let text = "x let ab = 1";
        let replace = |with| query(r"let (\w)(\w)", regex).replacement(text, &(2..8), with);
        assert_eq!(replace("$2$1s"), "bas");
        assert_eq!(replace(r"[$&]$$1\n\t\\$9"), "[let ab]$1\n\t\\");
        assert_eq!(replace("$12"), "a2");
        let plain = query("let", Options::default());
        assert_eq!(plain.replacement(text, &(2..5), r"$1\n"), r"$1\n");
    }

    #[test]
    fn searches_a_folder_with_unsaved_text() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join(".gitignore"), "out\n").unwrap();
        fs::write(root.join("out"), "needle").unwrap();
        fs::write(root.join("a.txt"), "one\n  a needle, a Needle\n").unwrap();
        fs::write(root.join("b.txt"), "nothing").unwrap();
        fs::write(root.join("c.bin"), b"needle\0").unwrap();
        let unsaved = HashMap::from([(root.join("b.txt"), "\n\nneedle".to_owned())]);
        let result = search_folder(root, &query("needle", Options::default()), &unsaved, || {
            false
        });
        let places: Vec<_> = result
            .matches
            .iter()
            .map(|m| (m.path.as_str(), m.line, m.columns.clone()))
            .collect();
        assert_eq!(
            places,
            [
                ("a.txt", 1, 4..10),
                ("a.txt", 1, 14..20),
                ("b.txt", 2, 0..6)
            ]
        );
        assert_eq!(result.matches[0].preview, "a needle, a Needle");
        assert!(!result.truncated);
        let cancelled = search_folder(root, &query("needle", Options::default()), &unsaved, || {
            true
        });
        assert!(cancelled.matches.is_empty());
    }

    #[test]
    fn replaces_only_what_the_plan_was_made_for() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::write(at(".gitignore"), "out\n").unwrap();
        fs::write(at("out"), "ab").unwrap();
        fs::write(at("a"), "\u{feff}ab\r\nab\r\n").unwrap();
        fs::write(at("b"), "ab").unwrap();
        fs::write(at("c"), "ab").unwrap();
        let regex = Options {
            regex: true,
            ..Options::default()
        };
        let query = query("(a)(b)", regex);
        let open = HashMap::from([(at("c"), "x ab".to_owned())]);
        let plan = plan_replace(dir.path(), &query, "$2$1", &open, || false);
        let counts: Vec<_> = plan.iter().map(|c| (c.path.clone(), c.count)).collect();
        assert_eq!(counts, [(at("a"), 2), (at("b"), 1), (at("c"), 1)]);
        assert_eq!(plan[2].new, "x ba");
        fs::write(at("b"), "new ab").unwrap();
        assert_eq!(replace_in_file(&plan[0]), Ok(()));
        assert!(replace_in_file(&plan[1]).is_err());
        let read = |name| fs::read_to_string(at(name)).unwrap();
        assert_eq!(read("a"), "\u{feff}ba\r\nba\r\n");
        assert_eq!(read("b"), "new ab");
        assert_eq!(read("out"), "ab");
    }

    #[test]
    fn stops_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), "x\n".repeat(MAX_MATCHES * 2)).unwrap();
        let result = search_folder(
            dir.path(),
            &query("x", Options::default()),
            &HashMap::new(),
            || false,
        );
        assert_eq!(result.matches.len(), MAX_MATCHES);
        assert!(result.truncated);
    }

    #[test]
    fn fuzzy_puts_the_best_match_first() {
        let paths = [
            "crates/kod/src/view.rs",
            "crates/kod/src/main.rs",
            "README.md",
        ];
        assert_eq!(fuzzy(&paths, "main", 10), [1]);
        assert_eq!(fuzzy(&paths, "kodview", 10), [0]);
        assert_eq!(fuzzy(&paths, "", 2), [0, 1]);
    }
}
