//! Changing the last commits of a branch: their order, their messages, and which ones become one.

use std::path::Path;

use super::repo::or_conflicts;
use super::{ask, text, try_run};

/// More of them are not changed at once.
const MAX_COMMITS: usize = 300;

/// The commits that can be changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The commit that the branch was at.
    head: String,
    /// The commit before all of them, if there is one.
    base: Option<String>,
    /// The newest first.
    pub commits: Vec<Planned>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub id: String,
    pub author: String,
    /// Such as `2026-12-28 14:05`.
    pub date: String,
    pub message: String,
    /// A remote has it too.
    pub pushed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Action {
    #[default]
    Keep,
    /// Becomes a part of the commit before it, and so does its message.
    Squash,
    /// The same without its message.
    Fixup,
    /// Stops after it, to change it or to add others.
    Stop,
    Drop,
}

/// What becomes of a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    pub action: Action,
    /// A new message.
    pub message: Option<String>,
}

/// Reads the commits from `from` to the current one. Without it, those that are not pushed.
pub fn plan(top: &Path, from: Option<&str>) -> Result<Plan, String> {
    let head = ask(top, &["rev-parse", "--verify", "-q", "HEAD"]).ok_or("There are no commits")?;
    let base = match from {
        Some(from) => {
            if ask(top, &["merge-base", "--is-ancestor", from, "HEAD"]).is_none() {
                return Err("This commit is not on the current branch".into());
            }
            ask(top, &["rev-parse", "--verify", "-q", &format!("{from}^")])
        }
        None => {
            let base = ask(top, &["merge-base", "HEAD", "@{upstream}"]);
            let base = base.filter(|base| *base != head);
            Some(base.ok_or(
                "No commits wait to be pushed. Right click the first commit to change in the Git \
                 Graph.",
            )?)
        }
    };
    let range = match &base {
        Some(base) => format!("{base}..HEAD"),
        None => "HEAD".into(),
    };
    let ids = |more: &[&str]| {
        let args: Vec<_> = ["rev-list", &range].iter().chain(more).copied().collect();
        let ids = ask(top, &args).unwrap_or_default();
        ids.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    if !ids(&["--merges"]).is_empty() {
        return Err("There is a merge among these commits. Start after it.".into());
    }
    let own = ids(&["--not", "--remotes"]);
    let args = [
        "log",
        "--encoding=UTF-8",
        "--date=format-local:%Y-%m-%d %H:%M",
        "--format=%H%x1f%an%x1f%ad%x1f%B%x1e",
        &range,
    ];
    let output = text(try_run(top, &args, None)?);
    let commits = output.split('\x1e').filter_map(|commit| {
        let mut fields = commit.trim_start().splitn(4, '\x1f');
        let id = fields.next().filter(|id| !id.is_empty())?.to_owned();
        Some(Planned {
            pushed: !own.contains(&id),
            id,
            author: fields.next()?.to_owned(),
            date: fields.next()?.to_owned(),
            message: fields.next()?.trim().to_owned(),
        })
    });
    let commits: Vec<_> = commits.collect();
    if commits.len() > MAX_COMMITS {
        return Err(format!("These are more than {MAX_COMMITS} commits"));
    }
    Ok(Plan {
        head,
        base,
        commits,
    })
}

/// Why the steps, the newest first, can't be done.
pub fn problem(steps: &[Step]) -> Option<&'static str> {
    let mut kept = steps
        .iter()
        .rev()
        .filter(|step| step.action != Action::Drop);
    match kept.next().map(|step| step.action) {
        None => Some("Keep at least one commit"),
        Some(Action::Squash | Action::Fixup) => {
            Some("The oldest commit has no other to become a part of")
        }
        _ => {
            let empty = |step: &&Step| step.message.as_ref().is_some_and(|m| m.trim().is_empty());
            let empty = steps.iter().find(empty);
            empty.map(|_| "A commit needs a message")
        }
    }
}

/// Makes the commits again as the steps say, the newest first.
pub fn carry_out(top: &Path, plan: &Plan, steps: &[Step]) -> Result<(), String> {
    if let Some(problem) = problem(steps) {
        return Err(problem.into());
    }
    if ask(top, &["rev-parse", "HEAD"]).as_ref() != Some(&plan.head) {
        return Err("The branch has changed since. Open the rebase again.".into());
    }
    let mut list = String::new();
    for step in steps.iter().rev() {
        let word = match step.action {
            Action::Keep => "pick",
            Action::Squash => "squash",
            Action::Fixup => "fixup",
            Action::Stop => "edit",
            Action::Drop => "drop",
        };
        let id = match &step.message {
            Some(message) if step.action != Action::Drop => with_message(top, &step.id, message)?,
            _ => step.id.clone(),
        };
        list += &format!("{word} {id}\n");
    }
    // One that only has a new message would stay as it is here, without a signature.
    let signs = ask(top, &["config", "--type=bool", "commit.gpgSign"]);
    let signs = signs.as_deref() == Some("true") && steps.iter().any(|step| step.message.is_some());
    let mut args = vec![
        // Those with a new message are other commits to git.
        "-c",
        "rebase.missingCommitsCheck=ignore",
        "rebase",
        "-q",
        "--interactive",
        "--empty=drop",
        "--no-autosquash",
        "--no-rebase-merges",
    ];
    args.extend(signs.then_some("--no-ff"));
    args.push(plan.base.as_deref().unwrap_or("--root"));
    or_conflicts(top, &args, Some(&list))
}

/// Makes a copy of a commit that has another message. No branch has it.
fn with_message(top: &Path, id: &str, message: &str) -> Result<String, String> {
    let format = "--format=tree %T%nparent %P%nauthor %an <%ae> %ad";
    let args = [
        "log",
        "-1",
        "--encoding=UTF-8",
        "--date=raw",
        format,
        id,
        "--",
    ];
    let head = text(try_run(top, &args, None)?);
    // The first commit has no parent.
    let head = head.trim_end().replace("\nparent \n", "\n");
    let me = text(try_run(top, &["var", "GIT_COMMITTER_IDENT"], None)?);
    let commit = format!("{head}\ncommitter {}\n\n{}\n", me.trim(), message.trim());
    let args = ["hash-object", "-t", "commit", "-w", "--stdin"];
    Ok(text(try_run(top, &args, Some(&commit))?).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::repo::{Operation, commit};
    use super::super::{run, status};
    use super::*;

    /// Each commit adds a file with its name.
    fn repository(titles: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q", "-b", "main"]).unwrap();
        for (key, value) in [("user.name", "Ada"), ("user.email", "a@b.c")] {
            run(dir.path(), &["config", key, value]).unwrap();
        }
        for title in titles {
            fs::write(dir.path().join(title), title).unwrap();
            commit(dir.path(), title, true, false).unwrap();
        }
        dir
    }

    /// The messages, the newest first.
    fn messages(top: &Path) -> Vec<String> {
        let log = ask(top, &["log", "--format=%B%x1e"]).unwrap();
        let all = log.split('\x1e').map(|m| m.trim().replace("\n\n", "|"));
        all.filter(|m| !m.is_empty()).collect()
    }

    fn steps(plan: &Plan) -> Vec<Step> {
        let steps = plan.commits.iter().map(|commit| Step {
            id: commit.id.clone(),
            action: Action::Keep,
            message: None,
        });
        steps.collect()
    }

    #[test]
    fn changes_the_last_commits() {
        let dir = repository(&["a", "b", "c", "d", "e"]);
        let top = dir.path();
        let from = ask(top, &["rev-parse", "HEAD~3"]).unwrap();
        let known = plan(top, Some(&from)).unwrap();
        let shown: Vec<_> = known.commits.iter().map(|c| &*c.message).collect();
        assert_eq!(shown, ["e", "d", "c", "b"]);
        let mut steps = steps(&known);
        steps[0].action = Action::Fixup;
        steps[1].action = Action::Drop;
        steps[3].message = Some("B\n\n# \"more\" $about `it`".into());
        steps.swap(2, 3);
        carry_out(top, &known, &steps).unwrap();
        assert_eq!(messages(top), ["B|# \"more\" $about `it`", "c", "a"]);
        assert!(!top.join("d").exists() && top.join("e").exists());
        assert!(
            carry_out(top, &known, &steps)
                .unwrap_err()
                .contains("changed")
        );
        // Nothing is left behind.
        let now = status(top).unwrap();
        assert_eq!((now.operation, &*now.head), (None, "main"));
    }

    #[test]
    fn changes_the_first_commit_and_stops() {
        let dir = repository(&["a", "b", "c"]);
        let top = dir.path();
        let first = ask(top, &["rev-parse", "HEAD~2"]).unwrap();
        let known = plan(top, Some(&first)).unwrap();
        let mut steps = steps(&known);
        steps[1].action = Action::Squash;
        steps[2].message = Some("A".into());
        steps[0].action = Action::Stop;
        carry_out(top, &known, &steps).unwrap();
        let operation = status(top).unwrap().operation;
        assert_eq!(operation, Some(Operation::Rebase(Some((3, 3)))));
        fs::write(top.join("c"), "changed").unwrap();
        commit(top, "C", true, true).unwrap();
        operation.unwrap().go_on(top).unwrap();
        assert_eq!(messages(top), ["C", "A|b"]);
        assert_eq!(status(top).unwrap().operation, None);
    }

    #[test]
    fn says_what_is_wrong() {
        let dir = repository(&["a", "b"]);
        let top = dir.path();
        assert!(plan(top, None).unwrap_err().contains("pushed"));
        let head = ask(top, &["rev-parse", "HEAD"]).unwrap();
        let mut steps = steps(&plan(top, Some(&head)).unwrap());
        assert_eq!(problem(&steps), None);
        for action in [Action::Drop, Action::Squash, Action::Fixup] {
            steps[0].action = action;
            assert!(problem(&steps).is_some());
        }
        steps[0].action = Action::Keep;
        steps[0].message = Some(" \n".into());
        assert!(problem(&steps).is_some());

        run(top, &["switch", "-qc", "other", "HEAD~1"]).unwrap();
        assert!(plan(top, Some(&head)).unwrap_err().contains("branch"));
        fs::write(top.join("x"), "x").unwrap();
        commit(top, "x", true, false).unwrap();
        run(top, &["merge", "-q", "--no-edit", "main"]).unwrap();
        assert!(plan(top, Some(&head)).unwrap_err().contains("merge"));
    }

    #[test]
    fn starts_with_what_is_not_pushed() {
        let dir = repository(&["a", "b"]);
        let remote = tempfile::tempdir().unwrap();
        run(remote.path(), &["init", "-q", "--bare"]).unwrap();
        let top = dir.path();
        let address = remote.path().to_str().unwrap();
        run(top, &["remote", "add", "origin", address]).unwrap();
        super::super::repo::push(top).unwrap();
        fs::write(top.join("c"), "c").unwrap();
        commit(top, "c", true, false).unwrap();
        let own = plan(top, None).unwrap().commits;
        assert_eq!((own.len(), own[0].pushed), (1, false));
        let first = ask(top, &["rev-parse", "HEAD~2"]).unwrap();
        let all = plan(top, Some(&first)).unwrap().commits;
        let pushed: Vec<_> = all.iter().map(|commit| commit.pushed).collect();
        assert_eq!(pushed, [false, true, true]);
    }
}
