//! Finds the two versions of a file that a change of it has.

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{Commit, base, head, history, versions};

/// Where to start in the past of a file.
#[derive(Clone, Debug)]
pub enum Start {
    /// What is not staged, or without that, the last commit.
    Newest,
    Unstaged,
    Staged,
    Commit(Commit),
}

/// Which change of a file it is.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum At {
    Unstaged,
    Staged,
    /// An index in the history.
    Commit(usize),
}

pub struct Comparison {
    pub at: At,
    /// The commits that changed the file.
    pub history: Arc<[Commit]>,
    pub texts: [String; 2],
}

/// `known` is the history if it was read before. `with_current` compares a commit with the file as it
/// is now, which `now` reads, and not with the version before.
pub fn compare(
    path: &Path,
    start: Start,
    with_current: bool,
    known: Option<Arc<[Commit]>>,
    now: impl Fn() -> String,
) -> Comparison {
    let mut history: Arc<[Commit]> =
        known.unwrap_or_else(|| history(path, None).unwrap_or_default().into());
    let find = |history: &[Commit], id: &str| history.iter().position(|c| c.id == id);
    let unstaged = || [base(path).unwrap_or_default(), now()];
    let of_commit = |commit: &Commit| {
        let folder = path.parent().unwrap_or(path);
        let [before, after] = versions(folder, commit);
        if with_current {
            [after, now()]
        } else {
            [before, after]
        }
    };
    let (at, texts) = match start {
        Start::Staged => {
            let of = |text: Option<String>| text.unwrap_or_default();
            (At::Staged, [of(head(path)), of(base(path))])
        }
        Start::Unstaged => (At::Unstaged, unstaged()),
        Start::Newest => match (unstaged(), history.first()) {
            ([old, new], Some(last)) if old == new => (At::Commit(0), of_commit(last)),
            (texts, _) => (At::Unstaged, texts),
        },
        Start::Commit(commit) => {
            if find(&history, &commit.id).is_none() {
                // It is on another branch.
                let found = super::history(path, Some(&commit.id));
                history = found.unwrap_or_default().into();
            }
            if find(&history, &commit.id).is_none() {
                history = [commit.clone()].into();
            }
            let at = find(&history, &commit.id).unwrap_or(0);
            (At::Commit(at), of_commit(&commit))
        }
    };
    Comparison { at, history, texts }
}
