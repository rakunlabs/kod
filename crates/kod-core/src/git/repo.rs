//! Changing a repository: what is in the next commit, commits, branches and remotes.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use std::fs;
use std::io;

use super::graph::{Touched, details};
use super::{Entry, FileState, ask, text, try_run, with_change};
use crate::file::{BOM, Format, encode};
use crate::{conflict, wsl};

type Done = Result<(), String>;

/// Runs git on some paths, which count from the top of the repository.
fn on_paths(top: &Path, args: &[&str], paths: &[String]) -> Done {
    if paths.is_empty() {
        return Ok(());
    }
    // There can be more of them than fit in a command.
    let from_input = ["--pathspec-from-file=-", "--pathspec-file-nul"];
    // Otherwise a name such as `[id].ts` would be a pattern.
    let args: Vec<_> = ["--literal-pathspecs"]
        .iter()
        .chain(args)
        .chain(&from_input)
        .copied()
        .collect();
    try_run(top, &args, Some(&paths.join("\0"))).map(drop)
}

fn paths_of(entries: &[Entry]) -> Vec<String> {
    let paths = entries.iter().flat_map(|entry| {
        let old = entry.from.clone();
        old.into_iter().chain([entry.path.clone()])
    });
    paths.collect()
}

/// Puts files as they are now in the next commit. That also says that their conflicts are
/// resolved, so it fails when some are left.
pub fn stage(top: &Path, entries: &[Entry]) -> Done {
    for entry in entries.iter().filter(|e| e.state == FileState::Conflict) {
        let bytes = match fs::read(top.join(&entry.path)) {
            // One side has deleted it, and that is what stays.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            bytes => bytes.map_err(|e| format!("Could not read {}: {e}", entry.path))?,
        };
        if !conflict::find(&text(bytes)).is_empty() {
            return Err(format!("{} still has conflicts", entry.path));
        }
    }
    on_paths(top, &["add", "-A"], &paths_of(entries))
}

/// Takes files out of the next commit. The files stay as they are.
pub fn unstage(top: &Path, entries: &[Entry]) -> Done {
    on_paths(top, &["reset", "-q"], &paths_of(entries))
}

/// Makes files as they are in the next commit, which loses their other changes.
pub fn discard(top: &Path, entries: &[Entry]) -> Done {
    // git knows only the names of new ones that were added with `add -N`. It would empty them, so
    // this makes them untracked again.
    let (new, known): (Vec<_>, Vec<_>) = entries
        .iter()
        .cloned()
        .partition(|entry| entry.state == FileState::Added);
    on_paths(top, &["reset", "-q"], &paths_of(&new))?;
    let paths: Vec<_> = known.into_iter().map(|entry| entry.path).collect();
    on_paths(top, &["checkout", "-q"], &paths)
}

fn has_conflicts(top: &Path) -> bool {
    ask(top, &["ls-files", "--unmerged"]).is_some_and(|left| !left.is_empty())
}

/// `all` takes everything if nothing is staged. `amend` replaces the last commit.
pub fn commit(top: &Path, message: &str, all: bool, amend: bool) -> Done {
    if has_conflicts(top) {
        return Err("Resolve the conflicts and stage them first".into());
    }
    let staged = || try_run(top, &["diff", "--cached", "--quiet", "--no-ext-diff"], None).is_err();
    if all && !staged() {
        try_run(top, &["add", "-A"], None)?;
    }
    let mut args = vec!["commit", "-q", "-F", "-"];
    if amend {
        args.push("--amend");
    }
    try_run(top, &args, Some(message)).map(drop)
}

/// The whole message of the last commit.
pub fn last_message(top: &Path) -> Option<String> {
    ask(top, &["log", "-1", "--format=%B"])
}

pub fn fetch(top: &Path) -> Done {
    try_run(top, &["fetch", "--all", "--prune", "-q"], None).map(drop)
}

pub fn pull(top: &Path) -> Done {
    or_conflicts(top, &["pull", "--no-edit", "-q"], None)
}

/// Something that git goes on with after conflicts are resolved.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Operation {
    Merge,
    CherryPick,
    Revert,
    /// The commit it is at, and how many there are.
    Rebase(Option<(usize, usize)>),
}

impl Operation {
    /// Looks in the folder where git keeps the repository.
    pub(super) fn of(dir: &Path) -> Option<Self> {
        let number = |name: &str| {
            let text = fs::read_to_string(dir.join(name)).ok()?;
            text.trim().parse().ok()
        };
        let has = |name: &str| dir.join(name).exists();
        // A rebase uses some of the others.
        if has("rebase-merge") {
            let done = number("rebase-merge/msgnum").zip(number("rebase-merge/end"));
            Some(Self::Rebase(done))
        } else if has("rebase-apply/rebasing") {
            let done = number("rebase-apply/next").zip(number("rebase-apply/last"));
            Some(Self::Rebase(done))
        } else if has("CHERRY_PICK_HEAD") {
            Some(Self::CherryPick)
        } else if has("REVERT_HEAD") {
            Some(Self::Revert)
        } else {
            has("MERGE_HEAD").then_some(Self::Merge)
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
            Self::Rebase(_) => "rebase",
        }
    }

    pub fn title(self) -> String {
        match self {
            Self::Merge => "Merging".into(),
            Self::CherryPick => "Cherry-picking".into(),
            Self::Revert => "Reverting".into(),
            Self::Rebase(None) => "Rebasing".into(),
            Self::Rebase(Some((at, count))) => format!("Rebasing, {at} of {count}"),
        }
    }

    /// Whether it can go on without the commit it is at.
    pub fn can_skip(self) -> bool {
        self != Self::Merge
    }

    pub fn go_on(self, top: &Path) -> Done {
        let args = [self.name(), "--continue"];
        // If it was started somewhere else, its message has the usual comments.
        let file = ask(top, &["rev-parse", "--git-path", "MERGE_MSG"]).unwrap_or_default();
        let file = top.join(wsl::from_program(top, &file));
        let message = fs::read_to_string(file).unwrap_or_default();
        let is_foreign = |line: &str| line.ends_with(" Conflicts:") && !line.starts_with(COMMENT);
        if message.lines().any(is_foreign) {
            return or_left(top, try_run(top, &args, None));
        }
        or_conflicts(top, &args, None)
    }

    pub fn skip(self, top: &Path) -> Done {
        or_conflicts(top, &[self.name(), "--skip"], None)
    }

    /// Makes everything as it was before.
    pub fn abort(self, top: &Path) -> Done {
        try_run(top, &[self.name(), "--abort"], None).map(drop)
    }
}

/// Starts the comments that git writes in messages. With `#`, lines such as `#12 Fix it` would be
/// comments too, and git leaves them out.
const COMMENT: char = '\u{1}';

/// Runs git, and says it in a simple way if there are conflicts.
pub(super) fn or_conflicts(top: &Path, args: &[&str], input: Option<&str>) -> Done {
    let comment = format!("core.commentChar={COMMENT}");
    let args: Vec<_> = ["-c", &comment].iter().chain(args).copied().collect();
    or_left(top, try_run(top, &args, input))
}

fn or_left(top: &Path, result: Result<Vec<u8>, String>) -> Done {
    result.map(drop).map_err(|e| {
        if has_conflicts(top) {
            "Some files have conflicts. Resolve and stage them first.".into()
        } else {
            e
        }
    })
}

/// Brings the commits of another branch into the current one.
pub fn merge(top: &Path, branch: &str) -> Done {
    or_conflicts(top, &["merge", "--no-edit", "-q", branch], None)
}

/// Puts the commits that only the current branch has on top of `onto`, a branch or a commit.
pub fn rebase(top: &Path, onto: &str) -> Done {
    or_conflicts(top, &["rebase", "-q", onto], None)
}

/// Makes the change of a commit again on the current branch, or if `undo`, takes it back. That of a
/// merge is what it brought into its first parent.
pub fn pick(top: &Path, id: &str, is_merge: bool, undo: bool) -> Done {
    let mut args = if undo {
        vec!["revert", "--no-edit"]
    } else {
        vec!["cherry-pick"]
    };
    if is_merge {
        args.extend(["-m", "1"]);
    }
    args.push(id);
    or_conflicts(top, &args, None)
}

/// Changes that were put aside.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Stash {
    /// The commit that has them.
    pub id: String,
    /// Such as `stash@{0}`. It changes when another one goes.
    name: String,
    /// Such as `2026-12-28 14:05`.
    pub date: String,
    /// The message, or the commit that they were made on.
    pub title: String,
}

/// The newest first.
pub fn stashes(top: &Path) -> Vec<Stash> {
    let format = "--format=%H%x1f%gd%x1f%cd%x1f%gs%x1e";
    let date = "--date=format-local:%Y-%m-%d %H:%M";
    // With a date, `%gd` would have that in place of the number.
    let args = ["stash", "list", format, date];
    let output = ask(top, &args).unwrap_or_default();
    let stashes = output.split('\x1e').enumerate().filter_map(|(at, stash)| {
        let mut fields = stash.trim_start().splitn(4, '\x1f');
        let id = fields.next().filter(|id| !id.is_empty())?.to_owned();
        let date = fields.nth(1)?.to_owned();
        let title = fields.next()?;
        // `On main: the message`
        let message = title.strip_prefix("On ").and_then(|t| t.split_once(": "));
        Some(Stash {
            id,
            name: format!("stash@{{{at}}}"),
            date,
            title: message.map_or(title, |(_, message)| message).to_owned(),
        })
    });
    stashes.collect()
}

/// Puts all changes aside, also new files.
pub fn stash(top: &Path, message: &str) -> Done {
    let mut args = vec!["stash", "push", "-q", "--include-untracked"];
    if !message.is_empty() {
        args.extend(["-m", message]);
    }
    try_run(top, &args, None).map(drop)
}

impl Stash {
    /// Brings the changes back and keeps the stash.
    pub fn apply(&self, top: &Path) -> Done {
        or_conflicts(top, &["stash", "apply", "-q", &self.id], None)
    }

    /// Brings the changes back. The stash stays if there are conflicts.
    pub fn pop(&self, top: &Path) -> Done {
        self.apply(top)?;
        self.delete(top)
    }

    pub fn delete(&self, top: &Path) -> Done {
        if ask(top, &["rev-parse", &self.name]).as_ref() != Some(&self.id) {
            return Err("The stashes have changed. Try again.".into());
        }
        try_run(top, &["stash", "drop", "-q", &self.name], None).map(drop)
    }

    /// The files in it, each with the commit that has it.
    pub fn files(&self, top: &Path) -> Vec<(String, Touched)> {
        let of = |id: String| {
            let files = details(top, &id).map(|details| details.files);
            let files = files.unwrap_or_default().into_iter();
            files.map(move |file| (id.clone(), file))
        };
        // New files are in a commit of their own.
        let new = ask(
            top,
            &["rev-parse", "--verify", "-q", &format!("{}^3", self.id)],
        );
        let new = new.into_iter().flat_map(of);
        of(self.id.clone()).chain(new).collect()
    }
}

/// Pushes the branch. The first time, it goes to the first remote under the same name.
pub fn push(top: &Path) -> Done {
    if ask(top, &["rev-parse", "--abbrev-ref", "@{upstream}"]).is_some() {
        return try_run(top, &["push", "-q"], None).map(drop);
    }
    let remotes = ask(top, &["remote"]).unwrap_or_default();
    let mut names = remotes.lines();
    let remote = names.clone().find(|name| *name == "origin");
    let remote = remote
        .or_else(|| names.next())
        .ok_or("This repository has no remote to push to")?;
    try_run(top, &["push", "-q", "-u", remote, "HEAD"], None).map(drop)
}

/// Replaces the branch on its remote, unless that has commits that were never fetched.
pub fn force_push(top: &Path) -> Done {
    try_run(top, &["push", "-q", "--force-with-lease"], None).map(drop)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// Such as `main`, or `origin/main` for one that is only on a remote.
    pub name: String,
    pub remote: bool,
    pub current: bool,
}

/// The branches, those with the newest commits first. Remote ones that are here too are left out,
/// unless `all` is set.
pub fn branches(top: &Path, all: bool) -> Vec<Branch> {
    let args = [
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(HEAD)%(refname)",
        "refs/heads",
        "refs/remotes",
    ];
    parse_branches(&ask(top, &args).unwrap_or_default(), all)
}

fn parse_branches(output: &str, all: bool) -> Vec<Branch> {
    let own = |line: &str| {
        let line = line.trim_start_matches([' ', '*']);
        line.strip_prefix("refs/heads/").map(str::to_owned)
    };
    let here: Vec<_> = output.lines().filter_map(own).collect();
    let branches = output.lines().filter_map(|line| {
        if let Some(name) = own(line) {
            return Some(Branch {
                name,
                remote: false,
                current: line.starts_with('*'),
            });
        }
        let name = line.trim_start().strip_prefix("refs/remotes/")?;
        let (_, short) = name.split_once('/')?;
        let shown = short != "HEAD" && (all || !here.iter().any(|own| own == short));
        shown.then(|| Branch {
            name: name.to_owned(),
            remote: true,
            current: false,
        })
    });
    branches.collect()
}

pub fn switch(top: &Path, branch: &Branch) -> Done {
    let args = if branch.remote {
        vec!["switch", "-q", "--track", &branch.name]
    } else {
        vec!["switch", "-q", &branch.name]
    };
    try_run(top, &args, None).map(drop)
}

/// Makes a branch at the current commit, or at `from`, and goes to it.
pub fn create_branch(top: &Path, name: &str, from: Option<&str>) -> Done {
    if name.starts_with('-') {
        return Err("A branch can't start with -".into());
    }
    let mut args = vec!["switch", "-q", "-c", name];
    args.extend(from);
    try_run(top, &args, None).map(drop)
}

pub fn init(folder: &Path) -> Done {
    try_run(folder, &["init", "-q"], None).map(drop)
}

/// Puts the change of a file at one line in the next commit. `content` is what the editor has.
pub fn stage_change(file: &Path, content: &str, line: usize) -> Done {
    // Something else may have been staged since the editor has asked git.
    let base = super::base(file).ok_or("Git has no version of this file")?;
    match with_change(&base, content, line, false) {
        Some(new) => stage_text(file, &new),
        None => Err("Nothing has changed at the cursor".into()),
    }
}

/// Puts one text of a file in the next commit, whatever the file has now.
fn stage_text(file: &Path, content: &str) -> Done {
    let failed = || "Git has no version of this file".to_owned();
    let folder = file.parent().ok_or_else(failed)?;
    let name = file.file_name().and_then(|name| name.to_str());
    let name = name.ok_or_else(failed)?;
    let old = try_run(folder, &["cat-file", "blob", &format!(":./{name}")], None)?;
    let old = text(old);
    let format = Format {
        crlf: old.contains("\r\n"),
        bom: old.starts_with(BOM),
    };
    let content = encode(content, format);
    let prefix = ask(folder, &["rev-parse", "--show-prefix"]).ok_or_else(failed)?;
    let args = ["--literal-pathspecs", "ls-files", "-s", "-z", "--", name];
    let mode = ask(folder, &args).ok_or_else(failed)?;
    let mode = mode.split(' ').next().unwrap_or("100644");
    if !mode.starts_with("100") {
        return Err("This is a link, so only all of it can be staged".into());
    }
    let args = ["hash-object", "-w", "--stdin", "--no-filters"];
    let id = text(try_run(folder, &args, Some(&content))?);
    let info = format!("{mode},{},{prefix}{name}", id.trim());
    try_run(folder, &["update-index", "--cacheinfo", &info], None).map(drop)
}

/// The folder at the top of the repository that `folder` is in.
pub fn top(folder: &Path, prefix: &str) -> PathBuf {
    let depth = prefix.split('/').filter(|part| !part.is_empty()).count();
    folder.ancestors().nth(depth).unwrap_or(folder).to_owned()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::{FileState, run, status};
    use super::*;

    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        for (key, value) in [("user.name", "Ada"), ("user.email", "a@b.c")] {
            run(dir.path(), &["config", key, value]).unwrap();
        }
        dir
    }

    #[test]
    fn stages_commits_and_discards() {
        let dir = repository();
        let top = dir.path();
        fs::create_dir(top.join("in")).unwrap();
        for name in ["[a].txt", "a", "in/ç d.txt"] {
            fs::write(top.join(name), "one\ntwo\nthree\n").unwrap();
        }
        let entries = |path: &str| {
            let changes = status(top).unwrap().changes;
            let own = |list: &Vec<Entry>| {
                let own = list.iter().filter(|entry| entry.path == path);
                own.cloned().collect::<Vec<_>>()
            };
            [
                own(&changes.staged),
                own(&changes.changed),
                own(&changes.untracked),
            ]
        };
        // The name is not a pattern, so `a` is not staged.
        stage(top, &entries("[a].txt")[2]).unwrap();
        assert_eq!(status(top).unwrap().changes.staged.len(), 1);
        unstage(top, &entries("[a].txt")[0]).unwrap();
        assert_eq!(status(top).unwrap().changes.untracked.len(), 3);
        commit(top, "First\n\nMore about it", true, false).unwrap();
        assert_eq!(last_message(top).unwrap(), "First\n\nMore about it");
        assert_eq!(status(top).unwrap().changes, Default::default());

        let file = top.join("in/ç d.txt");
        fs::write(&file, "ONE\ntwo\nthree\nfour\n").unwrap();
        stage_text(&file, "one\ntwo\nthree\nfour\n").unwrap();
        let [staged, changed, _] = entries("in/ç d.txt");
        assert_eq!((staged.len(), changed.len()), (1, 1));
        discard(top, &changed).unwrap();
        let now = fs::read_to_string(&file).unwrap();
        assert_eq!(now, "one\ntwo\nthree\nfour\n");
        commit(top, "Second", false, true).unwrap();
        assert_eq!(last_message(top).unwrap(), "Second");

        run(top, &["mv", "a", "b"]).unwrap();
        let staged = status(top).unwrap().changes.staged;
        assert_eq!(staged[0].state, FileState::Renamed);
        assert_eq!(staged[0].from.as_deref(), Some("a"));
        unstage(top, &staged).unwrap();
        assert_eq!(status(top).unwrap().changes.staged, []);
        // In a folder inside, paths still count from the top.
        let inside = status(&top.join("in")).unwrap();
        assert_eq!(inside.top, top);
        assert_eq!(inside.changes.untracked[0].path, "b");
        assert!(inside.files.is_empty());
        assert!(commit(top, "", false, false).is_err());
    }

    /// Two branches that change the same line. The current one is `main`.
    fn diverged() -> tempfile::TempDir {
        let dir = repository();
        let top = dir.path();
        run(top, &["switch", "-qc", "main"]).unwrap();
        let write = |text: &str| fs::write(top.join("a"), text).unwrap();
        write("a\n");
        commit(top, "First", true, false).unwrap();
        create_branch(top, "work", None).unwrap();
        write("work\n");
        commit(top, "Work", true, false).unwrap();
        run(top, &["switch", "-q", "main"]).unwrap();
        write("main\n");
        commit(top, "Main", true, false).unwrap();
        dir
    }

    #[test]
    fn goes_on_after_conflicts() {
        type Start = fn(&Path) -> Done;
        let starts: [(Start, Operation); 3] = [
            (|top| merge(top, "work"), Operation::Merge),
            (|top| pick(top, "work", false, false), Operation::CherryPick),
            (|top| rebase(top, "work"), Operation::Rebase(Some((1, 1)))),
        ];
        for (start, operation) in starts {
            let dir = diverged();
            let top = dir.path();
            assert!(start(top).unwrap_err().contains("conflicts"));
            assert!(commit(top, "x", true, false).is_err());
            let now = status(top).unwrap();
            assert_eq!(now.operation, Some(operation));
            let conflicts = now.changes.conflicts;
            assert!(stage(top, &conflicts).unwrap_err().contains("still"));
            assert!(operation.go_on(top).unwrap_err().contains("conflicts"));
            operation.abort(top).unwrap();
            assert_eq!(status(top).unwrap().operation, None);
            assert_eq!(fs::read_to_string(top.join("a")).unwrap(), "main\n");

            start(top).unwrap_err();
            fs::write(top.join("a"), "both\n").unwrap();
            stage(top, &conflicts).unwrap();
            operation.go_on(top).unwrap();
            let now = status(top).unwrap();
            assert_eq!((now.operation, now.changes), (None, Default::default()));
            assert_eq!(fs::read_to_string(top.join("a")).unwrap(), "both\n");
        }
        let dir = diverged();
        rebase(dir.path(), "work").unwrap_err();
        Operation::Rebase(None).skip(dir.path()).unwrap();
        assert_eq!(last_message(dir.path()).unwrap(), "Work");
        pick(dir.path(), "HEAD", false, true).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join("a")).unwrap(), "a\n");
    }

    #[test]
    fn messages_keep_their_signs() {
        let dir = diverged();
        let top = dir.path();
        run(top, &["switch", "-q", "work"]).unwrap();
        commit(top, "#12 Work\n\n# More\n\ntext", false, true).unwrap();
        run(top, &["switch", "-q", "main"]).unwrap();
        // One that kod has started, and one from a terminal.
        for own in [true, false] {
            let conflicts = if own {
                pick(top, "work", false, false).unwrap_err()
            } else {
                try_run(top, &["cherry-pick", "work"], None).unwrap_err()
            };
            assert!(conflicts.contains("conflicts"), "{conflicts}");
            fs::write(top.join("a"), "both\n").unwrap();
            stage(top, &status(top).unwrap().changes.conflicts).unwrap();
            Operation::CherryPick.go_on(top).ok();
            if own {
                assert_eq!(last_message(top).unwrap(), "#12 Work\n\n# More\n\ntext");
                run(top, &["reset", "-q", "--hard", "HEAD^"]).unwrap();
            } else {
                assert!(!last_message(top).unwrap().contains("Conflicts"));
            }
        }
    }

    #[test]
    fn stages_changes_one_after_the_other() {
        let dir = repository();
        let top = dir.path();
        let file = top.join("a");
        fs::write(&file, "\u{feff}one\r\ntwo\r\nthree\r\n").unwrap();
        fs::write(top.join("new"), "text").unwrap();
        run(top, &["add", "a"]).unwrap();
        // As something is staged, the other file stays out.
        commit(top, "First", true, false).unwrap();
        assert_eq!(status(top).unwrap().changes.untracked.len(), 1);
        assert_eq!(super::super::base(&file).unwrap(), "one\ntwo\nthree\n");
        let now = "ONE\ntwo\nTHREE\n";
        stage_change(&file, now, 0).unwrap();
        stage_change(&file, now, 2).unwrap();
        let staged = run(top, &["cat-file", "blob", ":a"]).unwrap();
        assert_eq!(text(staged), "\u{feff}ONE\r\ntwo\r\nTHREE\r\n");
        // Discarding must not empty a file that git knows only by name.
        run(top, &["add", "-N", "new"]).unwrap();
        let changed = status(top).unwrap().changes.changed;
        let new: Vec<_> = changed.into_iter().filter(|e| e.path == "new").collect();
        discard(top, &new).unwrap();
        assert_eq!(fs::read_to_string(top.join("new")).unwrap(), "text");
        assert_eq!(status(top).unwrap().changes.untracked.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn does_not_wait_for_what_a_hook_leaves_running() {
        use std::os::unix::fs::PermissionsExt;
        let dir = repository();
        let hook = dir.path().join(".git/hooks/post-commit");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\nsleep 20 &\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.path().join("a"), "a").unwrap();
        let start = std::time::Instant::now();
        commit(dir.path(), "First", true, false).unwrap();
        assert!(start.elapsed().as_secs() < 10);
    }

    #[test]
    fn puts_changes_aside() {
        let dir = diverged();
        let top = dir.path();
        assert_eq!(status(top).unwrap().stashes, []);
        fs::write(top.join("a"), "x\n").unwrap();
        fs::write(top.join("new"), "n\n").unwrap();
        stash(top, "Some: thing").unwrap();
        fs::write(top.join("a"), "y\n").unwrap();
        stash(top, "").unwrap();
        let now = status(top).unwrap();
        assert_eq!(now.changes, Default::default());
        let [second, first] = &now.stashes[..] else {
            panic!("{:?}", now.stashes);
        };
        assert_eq!(first.title, "Some: thing");
        assert!(second.title.contains("main"), "{second:?}");
        let files = first.files(top);
        let names: Vec<_> = files.iter().map(|(_, file)| &*file.path).collect();
        assert_eq!(names, ["a", "new"]);
        second.delete(top).unwrap();
        // It has another number now.
        assert!(first.delete(top).is_err());
        let first = &status(top).unwrap().stashes[0];
        first.pop(top).unwrap();
        assert_eq!(fs::read_to_string(top.join("new")).unwrap(), "n\n");
        let now = status(top).unwrap();
        assert_eq!((now.stashes.len(), now.changes.changed.len()), (0, 1));
    }

    #[test]
    fn switches_branches_and_pushes() {
        let dir = repository();
        let top = dir.path();
        fs::write(top.join("a"), "a").unwrap();
        commit(top, "First", true, false).unwrap();
        create_branch(top, "work", None).unwrap();
        assert!(create_branch(top, "--force", None).is_err());
        assert!(push(top).unwrap_err().contains("no remote"));
        let remote = tempfile::tempdir().unwrap();
        run(remote.path(), &["init", "-q", "--bare"]).unwrap();
        let address = remote.path().to_str().unwrap();
        run(top, &["remote", "add", "origin", address]).unwrap();
        push(top).unwrap();
        fs::write(top.join("a"), "b").unwrap();
        commit(top, "Second", true, false).unwrap();
        let now = status(top).unwrap();
        assert_eq!((now.head.as_str(), now.ahead, now.behind), ("work", 1, 0));
        assert_eq!(now.upstream.as_deref(), Some("origin/work"));
        push(top).unwrap();
        assert_eq!(status(top).unwrap().ahead, 0);
        // Another clone changes the branch, and then both have commits of their own.
        let other = tempfile::tempdir().unwrap();
        let other = other.path();
        run(other, &["clone", "-q", "-b", "work", address, "."]).unwrap();
        for (key, value) in [("user.name", "Bob"), ("user.email", "b@b.c")] {
            run(other, &["config", key, value]).unwrap();
        }
        fs::write(other.join("b"), "b").unwrap();
        commit(other, "Third", true, false).unwrap();
        push(other).unwrap();
        fetch(top).unwrap();
        assert_eq!(status(top).unwrap().behind, 1);
        pull(top).unwrap();
        assert_eq!(status(top).unwrap().behind, 0);
        commit(top, "Third again", false, true).unwrap();
        assert!(push(top).is_err());
        force_push(top).unwrap();
        fs::write(other.join("b"), "c").unwrap();
        commit(other, "Fourth", true, true).unwrap();
        // It doesn't know what the first one has pushed.
        assert!(force_push(other).is_err());
        let all = branches(top, false);
        assert!(all.iter().all(|branch| !branch.remote), "{all:?}");
        let other = all.iter().find(|branch| !branch.current).unwrap();
        switch(top, other).unwrap();
        assert_eq!(status(top).unwrap().head, other.name);
    }

    #[test]
    fn lists_remote_branches_that_are_not_here() {
        let output = "*refs/heads/main\n refs/remotes/origin/HEAD\n refs/remotes/origin/main\n refs/remotes/origin/a/b";
        let names: Vec<_> = parse_branches(output, false)
            .into_iter()
            .map(|branch| (branch.name, branch.remote, branch.current))
            .collect();
        let expected = [
            ("main".to_owned(), false, true),
            ("origin/a/b".to_owned(), true, false),
        ];
        assert_eq!(names, expected);
        assert_eq!(parse_branches(output, true)[1].name, "origin/main");
    }
}
