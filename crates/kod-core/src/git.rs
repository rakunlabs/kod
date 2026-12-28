//! What git knows about a folder. It runs the `git` command, inside WSL for files there.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::process::{Command, Stdio};

use imara_diff::{Algorithm, Diff, InternedInput};

use crate::wsl;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileState {
    Untracked,
    Added,
    Renamed,
    Modified,
    Deleted,
    Conflict,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The branch, or the start of the commit's id when there is none.
    pub head: String,
    /// The changed files, and the folders they are in, relative to the folder asked about.
    pub files: HashMap<String, FileState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    /// Lines are missing before the first line of the range, which is empty.
    Deleted,
}

/// Lines that differ from the version in git, counted from 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    pub lines: Range<usize>,
}

/// `None` when the folder is not in a repository or git is not installed.
pub fn status(folder: &Path) -> Option<Status> {
    let prefix = text(run(folder, &["rev-parse", "--show-prefix"])?);
    let args = ["status", "--porcelain=v2", "--branch", "-z", "--", "."];
    Some(parse_status(&text(run(folder, &args)?), prefix.trim_end()))
}

/// The staged or committed text of a file. `None` when git doesn't have it.
pub fn base(file: &Path) -> Option<String> {
    let name = file.file_name()?.to_str()?;
    let bytes = run(file.parent()?, &["cat-file", "blob", &format!(":./{name}")])?;
    Some(String::from_utf8(bytes).ok()?.replace("\r\n", "\n"))
}

pub fn changes(base: &str, text: &str) -> Vec<Change> {
    let text = text.replace("\r\n", "\n");
    let input = InternedInput::new(base, text.as_str());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    let changes = diff.hunks().map(|hunk| Change {
        kind: if hunk.before.is_empty() {
            ChangeKind::Added
        } else if hunk.after.is_empty() {
            ChangeKind::Deleted
        } else {
            ChangeKind::Modified
        },
        lines: hunk.after.start as usize..hunk.after.end as usize,
    });
    changes.collect()
}

/// Where lines, counted from 0, are after a change of the text. `None` for one that is gone.
pub fn follow_lines(old: &str, new: &str, lines: &[usize]) -> Vec<Option<usize>> {
    let input = InternedInput::new(old, new);
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    let hunks: Vec<_> = diff.hunks().collect();
    let follow = |&line: &usize| {
        let mut grown = 0;
        for hunk in &hunks {
            let (before, after) = (&hunk.before, &hunk.after);
            if line < before.start as usize {
                break;
            }
            if line < before.end as usize {
                let at = after.start as usize + (line - before.start as usize);
                return (at < after.end as usize).then_some(at);
            }
            grown = after.end as isize - before.end as isize;
        }
        Some(line.saturating_add_signed(grown))
    };
    lines.iter().map(follow).collect()
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).into_owned()
}

fn run(folder: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = match wsl::linux_path(folder) {
        Some((distro, path)) => {
            let mut command = Command::new("wsl.exe");
            command.args(["--distribution", distro, "--cd", &path, "--exec", "git"]);
            command
        }
        None => {
            let mut command = Command::new("git");
            command.current_dir(folder);
            command
        }
    };
    // The repository's own settings could make `status` run a program.
    command.args(["--no-optional-locks", "-c", "core.fsmonitor=false"]);
    command.args(args).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().ok()?;
    output.status.success().then_some(output.stdout)
}

fn parse_status(output: &str, prefix: &str) -> Status {
    let mut status = Status::default();
    let mut commit = "";
    let mut fields = output.split('\0');
    while let Some(field) = fields.next() {
        // How many words come before the path.
        let (words, renamed) = match field.as_bytes() {
            [b'#', ..] => {
                if let Some(head) = field.strip_prefix("# branch.head ") {
                    status.head = head.to_owned();
                } else if let Some(id) = field.strip_prefix("# branch.oid ") {
                    commit = id;
                }
                continue;
            }
            [b'1', ..] => (8, false),
            [b'2', ..] => (9, true),
            [b'u', ..] => (10, false),
            [b'?', ..] => (1, false),
            _ => continue,
        };
        if renamed {
            // The old path is a field of its own.
            fields.next();
        }
        let Some(path) = field.splitn(words + 1, ' ').nth(words) else {
            continue;
        };
        let codes = field.get(2..4).unwrap_or_default();
        let state = match field.as_bytes()[0] {
            b'?' => FileState::Untracked,
            b'u' => FileState::Conflict,
            _ if renamed => FileState::Renamed,
            _ if codes.contains('D') => FileState::Deleted,
            _ if codes.contains('A') => FileState::Added,
            _ => FileState::Modified,
        };
        let Some(path) = path.strip_prefix(prefix) else {
            continue;
        };
        let path = path.trim_end_matches('/');
        status.files.insert(path.to_owned(), state);
        for (at, _) in path.match_indices('/') {
            let folder = status.files.entry(path[..at].to_owned()).or_insert(state);
            // A folder with anything but new files counts as modified.
            if *folder != state {
                *folder = FileState::Modified;
            }
        }
    }
    if status.head == "(detached)" {
        status.head = commit.chars().take(7).collect();
    }
    status
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn git(folder: &Path, args: &[&str]) {
        let who = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
        let output = Command::new("git")
            .current_dir(folder)
            .args(who)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[test]
    fn finds_changed_lines() {
        let of = |base, text| {
            let changes = changes(base, text);
            let changes = changes.into_iter().map(|c| (c.kind, c.lines));
            changes.collect::<Vec<_>>()
        };
        assert_eq!(of("a\nb\n", "a\r\nb\r\n"), []);
        assert_eq!(
            of("a\nb\nc\nd\n", "a\nB\nc\nd\ne\n"),
            [(ChangeKind::Modified, 1..2), (ChangeKind::Added, 4..5)]
        );
        assert_eq!(of("a\nb\nc\n", "a\nc\n"), [(ChangeKind::Deleted, 1..1)]);
    }

    #[test]
    fn follows_lines() {
        let of = |new| follow_lines("a\nb\nc\nd\n", new, &[0, 1, 3]);
        assert_eq!(of("a\nb\nc\nd\n"), [Some(0), Some(1), Some(3)]);
        assert_eq!(of("x\na\nB\nc\nd\n"), [Some(1), Some(2), Some(4)]);
        assert_eq!(of("a\nc\nd\n"), [Some(0), None, Some(2)]);
        assert_eq!(of(""), [None, None, None]);
    }

    #[test]
    fn reads_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(status(dir.path()), None);
        let sub = dir.path().join("sub");
        fs::create_dir_all(sub.join("deep")).unwrap();
        fs::write(sub.join("a b.txt"), "one\n").unwrap();
        fs::write(sub.join("old.txt"), "moved\n").unwrap();
        git(dir.path(), &["init", "-q", "-b", "work"]);
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-qm", "x"]);
        fs::write(sub.join("a b.txt"), "two\n").unwrap();
        fs::write(sub.join("deep/new.txt"), "").unwrap();
        fs::write(dir.path().join("outside.txt"), "").unwrap();
        git(dir.path(), &["mv", "sub/old.txt", "sub/moved.txt"]);

        assert_eq!(base(&sub.join("a b.txt")).as_deref(), Some("one\n"));
        assert_eq!(base(&sub.join("deep/new.txt")), None);
        let status = status(&sub).unwrap();
        assert_eq!(status.head, "work");
        let mut files: Vec<_> = status.files.into_iter().collect();
        files.sort();
        let expected = [
            ("a b.txt", FileState::Modified),
            ("deep", FileState::Untracked),
            ("moved.txt", FileState::Renamed),
        ];
        assert_eq!(
            files,
            expected.map(|(path, state)| (path.to_owned(), state))
        );
    }
}
