//! What git knows about a folder. It runs the `git` command, inside WSL for files there.

use std::collections::HashMap;
use std::io::Write;
use std::ops::Range;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use imara_diff::{Algorithm, Diff, InternedInput};

use crate::wsl;

const MAX_COMMITS: usize = 500;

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

/// A commit that changed a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub author: String,
    /// Such as `2026-12-28`.
    pub date: String,
    pub title: String,
    /// Where the file was then, from the top of the repository.
    pub path: String,
}

/// The commits that changed a file, the newest first.
pub fn history(file: &Path) -> Option<Vec<Commit>> {
    let name = file.file_name()?.to_str()?;
    let format = "--format=%x1e%H%x1f%an%x1f%as%x1f%s%x1f";
    let count = format!("--max-count={MAX_COMMITS}");
    let args = [
        "-c",
        "core.quotePath=false",
        "log",
        "--follow",
        "--name-only",
        &count,
        format,
        "--",
        name,
    ];
    Some(parse_history(&text(run(file.parent()?, &args)?)))
}

fn parse_history(output: &str) -> Vec<Commit> {
    let commits = output.split('\x1e').filter_map(|commit| {
        let mut fields = commit.split('\x1f').map(|field| field.trim().to_owned());
        Some(Commit {
            id: fields.next().filter(|id| !id.is_empty())?,
            author: fields.next()?,
            date: fields.next()?,
            title: fields.next()?,
            path: fields.next()?,
        })
    });
    commits.collect()
}

/// A file before and after a commit. The text is empty where the file did not exist.
pub fn versions(file: &Path, commit: &Commit) -> Option<[String; 2]> {
    let folder = file.parent()?;
    let at = |id: &str| {
        let bytes = run(
            folder,
            &["cat-file", "blob", &format!("{id}:{}", commit.path)],
        );
        text(bytes.unwrap_or_default()).replace("\r\n", "\n")
    };
    Some([at(&format!("{}^", commit.id)), at(&commit.id)])
}

/// Who last changed a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    /// All zeros for a line that is not committed.
    pub commit: String,
    pub name: String,
    pub date: String,
    pub title: String,
}

/// Who last changed each line of `text`, which is what the file has now or will have.
pub fn authors(file: &Path, content: &str) -> Option<Vec<Arc<Author>>> {
    let name = file.file_name()?.to_str()?;
    let args = [
        "blame",
        "--porcelain",
        "--no-textconv",
        "--contents",
        "-",
        "--",
        name,
    ];
    let output = run_with(file.parent()?, &args, Some(content))?;
    Some(parse_authors(&text(output)))
}

fn parse_authors(output: &str) -> Vec<Arc<Author>> {
    let mut known: HashMap<&str, Arc<Author>> = HashMap::new();
    let mut found = Vec::new();
    let mut lines = output.split('\n');
    while let Some(head) = lines.next().filter(|line| !line.is_empty()) {
        let id = head.split(' ').next().unwrap_or_default();
        let mut author = Author {
            commit: id.to_owned(),
            name: String::new(),
            date: String::new(),
            title: String::new(),
        };
        // The text of the line ends what git says about it.
        for line in lines.by_ref().take_while(|line| !line.starts_with('\t')) {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "author" => value.clone_into(&mut author.name),
                "author-time" => author.date = date(value.parse().unwrap_or(0)),
                "summary" => value.clone_into(&mut author.title),
                _ => {}
            }
        }
        // Only the first line of a commit has all of this.
        found.push(Arc::clone(known.entry(id).or_insert(Arc::new(author))));
    }
    found
}

/// The page of a file on the site of its remote, such as GitHub. The lines count from 1.
pub fn web_page(file: &Path, lines: Range<usize>) -> Option<String> {
    let folder = file.parent()?;
    let ask = |args: &[&str]| Some(text(run(folder, args)?).trim().to_owned());
    let remote = ask(&["remote", "get-url", "origin"]).or_else(|| {
        let first = ask(&["remote"])?.lines().next()?.to_owned();
        ask(&["remote", "get-url", &first])
    })?;
    let mut version = ask(&["rev-parse", "--abbrev-ref", "HEAD"])?;
    if version == "HEAD" {
        version = ask(&["rev-parse", "HEAD"])?;
    }
    let prefix = ask(&["rev-parse", "--show-prefix"])?;
    let path = format!("{prefix}{}", file.file_name()?.to_str()?);
    page_url(&remote, &version, &path, lines)
}

fn page_url(remote: &str, version: &str, path: &str, lines: Range<usize>) -> Option<String> {
    let remote = remote.trim_end_matches('/');
    let remote = remote.strip_suffix(".git").unwrap_or(remote);
    let (host, project) = match remote.split_once("://") {
        Some((scheme, rest)) if matches!(scheme, "https" | "http" | "ssh" | "git") => {
            let (host, project) = rest.split_once('/')?;
            let host = host.rsplit('@').next()?;
            // A port of SSH says nothing about the site.
            let host = match scheme {
                "ssh" | "git" => host.split(':').next()?,
                _ => host,
            };
            (host, project)
        }
        Some(_) => return None,
        None => {
            let (host, project) = remote.split_once(':')?;
            (host.rsplit('@').next()?, project)
        }
    };
    // A path on Windows looks like a host too.
    if !host.contains('.') {
        return None;
    }
    let (folder, last) = if host.contains("gitlab") {
        ("-/blob", format!("-{}", lines.end))
    } else if host.contains("bitbucket") {
        ("src", format!(":{}", lines.end))
    } else {
        ("blob", format!("-L{}", lines.end))
    };
    let first = if host.contains("bitbucket") {
        "lines-"
    } else {
        "L"
    };
    let last = if lines.end > lines.start {
        last
    } else {
        String::new()
    };
    let (version, path) = (escaped(version), escaped(path));
    Some(format!(
        "https://{host}/{project}/{folder}/{version}/{path}#{first}{}{last}",
        lines.start
    ))
}

fn escaped(path: &str) -> String {
    let mut escaped = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            escaped += &format!("%{byte:02X}");
        }
    }
    escaped
}

/// The day of a time in seconds since 1970, in UTC.
fn date(seconds: i64) -> String {
    // From "chrono-Compatible Low-Level Date Algorithms" by Howard Hinnant.
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (day, month) = (
        day - (153 * month + 2) / 5 + 1,
        if month < 10 { month + 3 } else { month - 9 },
    );
    let year = year + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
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
    run_with(folder, args, None)
}

fn run_with(folder: &Path, args: &[&str], input: Option<&str>) -> Option<Vec<u8>> {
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
    command.args(args).stdin(match input {
        Some(_) => Stdio::piped(),
        None => Stdio::null(),
    });
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = match input {
        None => command.output().ok()?,
        Some(input) => {
            command.stdout(Stdio::piped()).stderr(Stdio::null());
            let mut child = command.spawn().ok()?;
            let mut pipe = child.stdin.take()?;
            std::thread::scope(|scope| {
                // git may write before it has read everything.
                scope.spawn(move || pipe.write_all(input.as_bytes()));
                child.wait_with_output().ok()
            })?
        }
    };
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
    fn finds_the_page_on_the_web() {
        let of = |remote| page_url(remote, "main", "a b/c.rs", 3..3);
        let page = Some("https://github.com/x/y/blob/main/a%20b/c.rs#L3".to_owned());
        assert_eq!(of("git@github.com:x/y.git"), page);
        assert_eq!(of("https://me:secret@github.com/x/y"), page);
        assert_eq!(of("ssh://git@github.com:22/x/y.git"), page);
        assert_eq!(of("C:\\x\\y"), None);
        assert_eq!(of("/srv/y.git"), None);
        let several = page_url("https://gitlab.com/x/y", "v/1", "c", 3..5);
        let page = "https://gitlab.com/x/y/-/blob/v/1/c#L3-5";
        assert_eq!(several.as_deref(), Some(page));
    }

    #[test]
    fn knows_who_changed_what() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_798_464_995), "2026-12-28");
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let who = ["-c", "user.name=Ada", "-c", "user.email=a@b.c"];
            let args: Vec<_> = who.iter().chain(args).copied().collect();
            assert!(run(dir.path(), &args).is_some(), "{args:?}");
        };
        let file = dir.path().join("a.txt");
        git(&["init", "-q"]);
        for (text, title) in [("one\n", "First"), ("one\ntwo\n", "Second")] {
            std::fs::write(&file, text).unwrap();
            git(&["add", "."]);
            git(&["commit", "-q", "-m", title]);
        }
        let history = history(&file).unwrap();
        let titles: Vec<_> = history.iter().map(|commit| commit.title.as_str()).collect();
        assert_eq!(titles, ["Second", "First"]);
        assert_eq!((&*history[0].author, &*history[0].path), ("Ada", "a.txt"));
        let versions = |at: usize| versions(&file, &history[at]).unwrap();
        assert_eq!(versions(0), ["one\n", "one\ntwo\n"]);
        assert_eq!(versions(1), ["", "one\n"]);
        let authors = authors(&file, "one\nnew\ntwo\n").unwrap();
        let titles: Vec<_> = authors.iter().map(|author| author.title.as_str()).collect();
        assert_eq!((titles[0], titles[2]), ("First", "Second"));
        assert!(authors[1].commit.starts_with("0000"));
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
