//! Changing a repository: what is in the next commit, commits, branches and remotes.

use std::path::{Path, PathBuf};

use super::{Entry, ask, text, try_run};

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

/// Puts files as they are now in the next commit.
pub fn stage(top: &Path, entries: &[Entry]) -> Done {
    on_paths(top, &["add", "-A"], &paths_of(entries))
}

/// Takes files out of the next commit. The files stay as they are.
pub fn unstage(top: &Path, entries: &[Entry]) -> Done {
    on_paths(top, &["reset", "-q"], &paths_of(entries))
}

/// Makes files as they are in the next commit, which loses their other changes.
pub fn discard(top: &Path, entries: &[Entry]) -> Done {
    let paths: Vec<_> = entries.iter().map(|entry| entry.path.clone()).collect();
    on_paths(top, &["checkout", "-q"], &paths)
}

/// `all` also takes what is not staged. `amend` replaces the last commit.
pub fn commit(top: &Path, message: &str, all: bool, amend: bool) -> Done {
    if all {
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
    try_run(top, &["pull", "--no-edit", "-q"], None).map(drop)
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// Such as `main`, or `origin/main` for one that is only on a remote.
    pub name: String,
    pub remote: bool,
    pub current: bool,
}

/// The branches, those with the newest commits first. Remote ones that are here too are left out.
pub fn branches(top: &Path) -> Vec<Branch> {
    let args = [
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(HEAD)%(refname)",
        "refs/heads",
        "refs/remotes",
    ];
    parse_branches(&ask(top, &args).unwrap_or_default())
}

fn parse_branches(output: &str) -> Vec<Branch> {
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
        let shown = short != "HEAD" && !here.iter().any(|own| own == short);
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

/// Puts one text of a file in the next commit, whatever the file has now.
pub fn stage_text(file: &Path, content: &str) -> Done {
    let failed = || "Git has no version of this file".to_owned();
    let folder = file.parent().ok_or_else(failed)?;
    let name = file.file_name().and_then(|name| name.to_str());
    let name = name.ok_or_else(failed)?;
    let old = try_run(folder, &["cat-file", "blob", &format!(":./{name}")], None)?;
    let content = if text(old).contains("\r\n") {
        content.replace('\n', "\r\n")
    } else {
        content.to_owned()
    };
    let prefix = ask(folder, &["rev-parse", "--show-prefix"]).ok_or_else(failed)?;
    let args = ["--literal-pathspecs", "ls-files", "-s", "-z", "--", name];
    let mode = ask(folder, &args).ok_or_else(failed)?;
    let mode = mode.split(' ').next().unwrap_or("100644");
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
        let all = branches(top);
        assert!(all.iter().all(|branch| !branch.remote), "{all:?}");
        let other = all.iter().find(|branch| !branch.current).unwrap();
        switch(top, other).unwrap();
        assert_eq!(status(top).unwrap().head, other.name);
    }

    #[test]
    fn lists_remote_branches_that_are_not_here() {
        let output = "*refs/heads/main\n refs/remotes/origin/HEAD\n refs/remotes/origin/main\n refs/remotes/origin/a/b";
        let names: Vec<_> = parse_branches(output)
            .into_iter()
            .map(|branch| (branch.name, branch.remote, branch.current))
            .collect();
        let expected = [
            ("main".to_owned(), false, true),
            ("origin/a/b".to_owned(), true, false),
        ];
        assert_eq!(names, expected);
    }
}
