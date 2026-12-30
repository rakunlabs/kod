//! What git knows about a folder. It runs the `git` command, inside WSL for files there.

mod compare;
pub mod graph;
pub mod people;
pub mod plan;
pub mod repo;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use imara_diff::{Algorithm, Diff, InternedInput};
use serde::{Deserialize, Serialize};

use crate::file::{BOM, Format, encode};
use crate::wsl;

pub use compare::{At, Comparison, Start, compare};
pub use people::CoAuthor;
pub use repo::{Operation, Stash};

const MAX_COMMITS: usize = 500;
/// How long to wait for the rest of what git has printed.
const LAST_WORDS: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub enum FileState {
    Untracked,
    Added,
    Renamed,
    Modified,
    Deleted,
    Conflict,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Status {
    /// The id of the current commit.
    pub commit: String,
    /// The branch, or the start of the commit's id when there is none.
    pub head: String,
    /// The changed files, and the folders they are in, relative to the folder asked about.
    pub files: HashMap<String, FileState>,
    /// The top of the repository.
    pub top: PathBuf,
    /// The branch on a remote that this one belongs to.
    pub upstream: Option<String>,
    /// How many commits only this branch has, and how many only the upstream one.
    pub ahead: usize,
    pub behind: usize,
    pub changes: Changes,
    /// What git has started and not finished.
    pub operation: Option<Operation>,
    pub stashes: Vec<Stash>,
}

/// Every changed file of the repository. One can be both staged and changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Changes {
    pub conflicts: Vec<Entry>,
    /// What the next commit has.
    pub staged: Vec<Entry>,
    pub changed: Vec<Entry>,
    pub untracked: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Entry {
    /// From the top of the repository.
    pub path: String,
    pub state: FileState,
    /// The name it had before.
    pub from: Option<String>,
}

fn state_of(code: char) -> FileState {
    match code {
        'A' | 'C' => FileState::Added,
        'D' => FileState::Deleted,
        'R' => FileState::Renamed,
        'U' => FileState::Conflict,
        '?' => FileState::Untracked,
        _ => FileState::Modified,
    }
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
    let about = ["rev-parse", "--show-prefix", "--absolute-git-dir"];
    let about = text(run(folder, &about)?);
    let (prefix, dir) = about.split_once('\n')?;
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "--untracked-files=all",
        "--show-stash",
        "-z",
    ];
    let output = text(run(folder, &args)?);
    let mut status = parse_status(&output, prefix);
    status.operation = Operation::of(&wsl::from_program(folder, dir.trim_end_matches('\n')));
    if output.contains("# stash ") {
        status.stashes = repo::stashes(folder);
    }
    status.top = repo::top(folder, prefix);
    Some(status)
}

/// Where a folder is in its repository, such as `a/b/`. Empty for the top.
pub fn prefix(folder: &Path) -> Option<String> {
    let prefix = text(run(folder, &["rev-parse", "--show-prefix"])?);
    Some(prefix.trim_end_matches('\n').to_owned())
}

/// The staged or committed text of a file. `None` when git doesn't have it.
pub fn base(file: &Path) -> Option<String> {
    version(file, "")
}

/// The committed text of a file.
pub fn head(file: &Path) -> Option<String> {
    version(file, "HEAD")
}

fn version(file: &Path, id: &str) -> Option<String> {
    let (folder, name) = place(file)?;
    let bytes = run(folder, &["cat-file", "blob", &format!("{id}:./{name}")])?;
    Some(shown(&String::from_utf8(bytes).ok()?))
}

/// A text as the editor has it: without what [`crate::file::Format`] remembers.
fn shown(text: &str) -> String {
    text.strip_prefix(BOM).unwrap_or(text).replace("\r\n", "\n")
}

/// The folder to run git in for a file, and the path from there. The file's own folder may be
/// gone.
fn place(file: &Path) -> Option<(&Path, String)> {
    let folder = file.ancestors().skip(1).find(|folder| folder.is_dir())?;
    let path = file.strip_prefix(folder).ok()?;
    let parts = path.iter().map(|part| part.to_str());
    Some((folder, parts.collect::<Option<Vec<_>>>()?.join("/")))
}

/// A commit that changed a file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Commit {
    pub id: String,
    pub author: String,
    /// Such as `2026-12-28`.
    pub date: String,
    pub title: String,
    /// Where the file was then, from the top of the repository.
    pub path: String,
    /// The name before the commit, if that was another one.
    pub from: Option<String>,
}

/// The commits that changed a file, the newest first. They start at the current one, or at `from`.
pub fn history(file: &Path, from: Option<&str>) -> Option<Vec<Commit>> {
    let (folder, name) = place(file)?;
    let format = "--format=%x1e%H%x1f%an%x1f%as%x1f%s%x1f";
    let count = format!("--max-count={MAX_COMMITS}");
    let args = [
        "--literal-pathspecs",
        "-c",
        "core.quotePath=false",
        "log",
        "--follow",
        "--name-status",
        &count,
        format,
        from.unwrap_or("HEAD"),
        "--",
        &name,
    ];
    Some(parse_history(&text(run(folder, &args)?)))
}

fn parse_history(output: &str) -> Vec<Commit> {
    let commits = output.split('\x1e').filter_map(|commit| {
        let mut fields = commit.split('\x1f').map(|field| field.trim().to_owned());
        let id = fields.next().filter(|id| !id.is_empty())?;
        let (author, date, title) = (fields.next()?, fields.next()?, fields.next()?);
        let file = fields.next()?;
        let mut paths = file.lines().next()?.split('\t').skip(1);
        let first = paths.next()?.to_owned();
        let (path, from) = match paths.next() {
            Some(new) => (new.to_owned(), Some(first)),
            None => (first, None),
        };
        Some(Commit {
            id,
            author,
            date,
            title,
            path,
            from,
        })
    });
    commits.collect()
}

/// A file before and after a commit. The text is empty where the file did not exist. `folder` can
/// be any one in the repository.
pub fn versions(folder: &Path, commit: &Commit) -> [String; 2] {
    let folder = folder.ancestors().find(|folder| folder.is_dir());
    let at = |id: &str, path: &str| {
        let args = ["cat-file", "blob", &format!("{id}:{path}")];
        let bytes = folder.and_then(|folder| run(folder, &args));
        shown(&text(bytes.unwrap_or_default()))
    };
    let old = commit.from.as_ref().unwrap_or(&commit.path);
    [
        at(&format!("{}^", commit.id), old),
        at(&commit.id, &commit.path),
    ]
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
pub fn authors(file: &Path, content: &str, format: Format) -> Option<Vec<Arc<Author>>> {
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
    let content = encode(content, format);
    let output = run_with(file.parent()?, &args, Some(&content))?;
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

/// Takes over one change of `text` in `base`, or if `undo`, the other way around. The change is the
/// one at `line`, which counts from 0. Neither text has `\r\n`.
pub fn with_change(base: &str, text: &str, line: usize, undo: bool) -> Option<String> {
    let input = InternedInput::new(base, text);
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    let line = line as u32;
    let hunk = diff.hunks().find(|hunk| {
        let after = &hunk.after;
        // Where lines are missing, both neighbors count.
        after.contains(&line)
            || (after.is_empty() && (after.start == line || after.start == line + 1))
    })?;
    let lines = |text: &str, range: Range<u32>| -> String {
        let lines = text.split_inclusive('\n').skip(range.start as usize);
        lines.take(range.len()).collect()
    };
    let (into, at, from, new) = if undo {
        (text, hunk.after, base, hunk.before)
    } else {
        (base, hunk.before, text, hunk.after)
    };
    let mut result = lines(into, 0..at.start);
    if !result.is_empty() && !result.ends_with('\n') && !new.is_empty() {
        result.push('\n');
    }
    result += &lines(from, new);
    result += &lines(into, at.end..u32::MAX);
    Some(result)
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
    try_run(folder, args, None).ok()
}

fn run_with(folder: &Path, args: &[&str], input: Option<&str>) -> Option<Vec<u8>> {
    try_run(folder, args, input).ok()
}

/// What git prints, without the line break at the end.
fn ask(folder: &Path, args: &[&str]) -> Option<String> {
    let output = text(run(folder, args)?);
    Some(output.trim_end_matches('\n').to_owned())
}

/// What a program prints, read on another thread.
struct Collected {
    bytes: Arc<Mutex<Vec<u8>>>,
    ended: Receiver<()>,
}

fn collect(mut pipe: impl Read + Send + 'static) -> Collected {
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let (end, ended) = channel();
    let own = Arc::clone(&bytes);
    thread::spawn(move || {
        let mut part = vec![0; 64 * 1024];
        while let Ok(count @ 1..) = pipe.read(&mut part) {
            let mut all = own.lock().unwrap_or_else(PoisonError::into_inner);
            all.extend_from_slice(&part[..count]);
        }
        end.send(()).ok();
    });
    Collected { bytes, ended }
}

impl Collected {
    /// For after the program has ended. What a hook has left running may still have the pipe open.
    fn take(self) -> Vec<u8> {
        self.ended.recv_timeout(LAST_WORDS).ok();
        std::mem::take(&mut self.bytes.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Runs git. An error is what git says about it.
fn try_run(folder: &Path, args: &[&str], input: Option<&str>) -> Result<Vec<u8>, String> {
    // Nobody could answer a question about a password.
    // Nor write a message in an editor: git keeps the one it has.
    // The list of an interactive rebase comes from the input.
    // `ssh` would ask in the terminal that kod was started from, which stops kod.
    const QUIET: [(&str, &str); 5] = [
        ("SSH_ASKPASS_REQUIRE", "force"),
        ("SSH_ASKPASS", "false"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_EDITOR", ":"),
        ("GIT_SEQUENCE_EDITOR", "cat>"),
    ];
    let mut command = match wsl::linux_path(folder) {
        Some((distro, path)) => {
            let mut command = Command::new("wsl.exe");
            command.args(["--distribution", distro, "--cd", &path, "--exec", "env"]);
            command.args(QUIET.map(|(name, value)| format!("{name}={value}")));
            command.arg("git");
            command
        }
        None => {
            let mut command = Command::new("git");
            command.current_dir(folder).envs(QUIET);
            // The user's own program for this has a window. On Windows, git brings one.
            if let Some(own) = std::env::var_os("SSH_ASKPASS") {
                command.env("SSH_ASKPASS", own);
            } else if cfg!(windows) {
                command.env_remove("SSH_ASKPASS");
                command.env_remove("SSH_ASKPASS_REQUIRE");
            }
            command
        }
    };
    // The repository's own settings could make `status` run a program.
    command.args(["--no-optional-locks", "-c", "core.fsmonitor=false"]);
    // That would be printed between the commits.
    command.args(["-c", "log.showSignature=false"]);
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
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let failed = |e: std::io::Error| format!("Could not run git: {e}");
    let mut child = command.spawn().map_err(failed)?;
    // git may write before it has read everything.
    if let (Some(mut pipe), Some(input)) = (child.stdin.take(), input) {
        let input = input.to_owned();
        thread::spawn(move || pipe.write_all(input.as_bytes()));
    }
    let output = child.stdout.take().map(collect);
    let errors = child.stderr.take().map(collect);
    let status = child.wait().map_err(failed)?;
    let printed = |part: Option<Collected>| part.map(Collected::take).unwrap_or_default();
    let (output, errors) = (printed(output), printed(errors));
    if status.success() {
        return Ok(output);
    }
    let errors = text(errors);
    let errors = match errors.trim() {
        // `commit` says there that there is nothing to commit.
        "" => text(output),
        errors => errors.to_owned(),
    };
    Err(match errors.trim() {
        "" => "Git has failed".into(),
        errors => errors.to_owned(),
    })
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
                } else if let Some(name) = field.strip_prefix("# branch.upstream ") {
                    status.upstream = Some(name.to_owned());
                } else if let Some(counts) = field.strip_prefix("# branch.ab ") {
                    let mut counts = counts
                        .split(' ')
                        .map(|count| count[1..].parse().unwrap_or(0));
                    status.ahead = counts.next().unwrap_or(0);
                    status.behind = counts.next().unwrap_or(0);
                }
                continue;
            }
            [b'1', ..] => (8, false),
            [b'2', ..] => (9, true),
            [b'u', ..] => (10, false),
            [b'?', ..] => (1, false),
            _ => continue,
        };
        // The old path is a field of its own.
        let from = renamed.then(|| fields.next()).flatten();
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
        let entry = |state| Entry {
            path: path.to_owned(),
            state,
            from: from.map(str::to_owned),
        };
        let changes = &mut status.changes;
        match state {
            FileState::Untracked => changes.untracked.push(entry(state)),
            FileState::Conflict => changes.conflicts.push(entry(state)),
            _ => {
                let mut codes = codes.chars();
                for list in [&mut changes.staged, &mut changes.changed] {
                    if let Some(code) = codes.next().filter(|code| *code != '.') {
                        let state = state_of(code);
                        let renamed = state == FileState::Renamed;
                        list.push(Entry {
                            from: from.filter(|_| renamed).map(str::to_owned),
                            ..entry(state)
                        });
                    }
                }
            }
        }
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
    status.commit = commit.to_owned();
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
    fn takes_over_one_change() {
        let (base, text) = ("a\nb\nc\nd\n", "A\nb\nd\ne");
        let staged = |line| with_change(base, text, line, false);
        assert_eq!(staged(0).as_deref(), Some("A\nb\nc\nd\n"));
        assert_eq!(staged(1).as_deref(), Some("a\nb\nd\n"));
        assert_eq!(staged(3).as_deref(), Some("a\nb\nc\nd\ne"));
        let undone = |line| with_change(base, text, line, true);
        assert_eq!(undone(0).as_deref(), Some("a\nb\nd\ne"));
        assert_eq!(undone(2).as_deref(), Some("A\nb\nc\nd\ne"));
        assert_eq!(undone(3).as_deref(), Some("A\nb\nd\n"));
        assert_eq!(with_change(base, base, 1, false), None);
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
        let history = history(&file, None).unwrap();
        let titles: Vec<_> = history.iter().map(|commit| commit.title.as_str()).collect();
        assert_eq!(titles, ["Second", "First"]);
        assert_eq!((&*history[0].author, &*history[0].path), ("Ada", "a.txt"));
        let versions = |at: usize| versions(dir.path(), &history[at]);
        assert_eq!(versions(0), ["one\n", "one\ntwo\n"]);
        assert_eq!(versions(1), ["", "one\n"]);
        let authors = authors(&file, "one\nnew\ntwo\n", Format::default()).unwrap();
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
            ("deep/new.txt", FileState::Untracked),
            ("moved.txt", FileState::Renamed),
        ];
        assert_eq!(
            files,
            expected.map(|(path, state)| (path.to_owned(), state))
        );
    }
}
