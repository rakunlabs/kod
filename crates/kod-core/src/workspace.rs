//! The folder open in the editor.

use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};

/// Listing stops here, so opening `/` by mistake stays usable.
pub const MAX_ENTRIES: usize = 100_000;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Entry {
    /// Relative to the root, separated by `/`.
    pub path: String,
    pub dir: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

/// Lists the files and folders under `root`, leaving out `.git` and what `.gitignore` excludes.
/// Names that are not UTF-8 are left out too.
pub fn list(root: &Path) -> Listing {
    let mut listing = Listing::default();
    for entry in walk(root)
        .build()
        .flatten()
        .filter(|entry| entry.depth() > 0)
    {
        let Some(path) = relative(root, entry.path()) else {
            continue;
        };
        if listing.entries.len() == MAX_ENTRIES {
            listing.truncated = true;
            break;
        }
        listing.entries.push(Entry {
            path,
            dir: entry.file_type().is_some_and(|kind| kind.is_dir()),
        });
    }
    listing.entries.sort();
    listing
}

/// The directory of the project that the file `path` belongs to: the outermost one in `folder` that
/// has one of the `markers`. A file outside of `folder` belongs to the innermost one.
pub fn project_root(path: &Path, markers: &[String], folder: Option<&Path>) -> PathBuf {
    let has_marker = |dir: &&Path| markers.iter().any(|marker| dir.join(marker).exists());
    let dirs = || path.ancestors().skip(1);
    match folder.filter(|folder| path.starts_with(folder)) {
        Some(folder) => {
            let inside = dirs().take_while(|dir| dir.starts_with(folder));
            inside.filter(has_marker).last().unwrap_or(folder)
        }
        None => dirs().find(has_marker).or(path.parent()).unwrap_or(path),
    }
    .to_owned()
}

pub(crate) fn walk(root: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(root);
    // In a repository, the rules of the folders around it don't count, as for git. Without one,
    // those of the folder still do.
    let in_git = root.ancestors().any(|folder| folder.join(".git").exists());
    walk.hidden(false)
        .require_git(in_git)
        .filter_entry(|entry| entry.file_name() != ".git");
    walk
}

/// The path of an [`Entry`], or `None` when it is not UTF-8.
pub(crate) fn relative(root: &Path, path: &Path) -> Option<String> {
    let path = path.strip_prefix(root).ok()?.to_str()?;
    Some(path.replace(std::path::MAIN_SEPARATOR, "/"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_repository_has_its_own_rules() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        fs::create_dir_all(inner.join(".git")).unwrap();
        fs::write(dir.path().join(".gitignore"), "*").unwrap();
        fs::write(inner.join("a"), "").unwrap();
        assert_eq!(list(&inner).entries.len(), 1);
    }

    #[test]
    fn lists_files_but_not_ignored_ones() {
        let dir = tempfile::tempdir().unwrap();
        for path in [".git/HEAD", "target/out", "src/main.rs", ".env"] {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        fs::write(dir.path().join(".gitignore"), "target\n").unwrap();
        fs::create_dir(dir.path().join("empty")).unwrap();
        let listing = list(dir.path());
        let paths: Vec<_> = listing
            .entries
            .iter()
            .map(|e| (e.path.as_str(), e.dir))
            .collect();
        assert_eq!(
            paths,
            [
                (".env", false),
                (".gitignore", false),
                ("empty", true),
                ("src", true),
                ("src/main.rs", false)
            ]
        );
        assert!(!listing.truncated);
    }

    #[test]
    fn finds_the_project_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("a/crates/b/src")).unwrap();
        fs::write(root.join("a/Cargo.toml"), "").unwrap();
        fs::write(root.join("a/crates/b/Cargo.toml"), "").unwrap();
        let file = root.join("a/crates/b/src/lib.rs");
        let markers = ["Cargo.toml".to_owned()];
        assert_eq!(project_root(&file, &markers, Some(root)), root.join("a"));
        assert_eq!(project_root(&file, &markers, None), root.join("a/crates/b"));
        assert_eq!(project_root(&file, &[], Some(root)), root);
        assert_eq!(project_root(&file, &[], None), root.join("a/crates/b/src"));
    }
}
