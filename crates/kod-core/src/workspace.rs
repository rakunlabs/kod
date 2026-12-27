//! The folder open in the editor.

use std::path::Path;

use ignore::WalkBuilder;

/// Listing stops here, so opening `/` by mistake stays usable.
pub const MAX_ENTRIES: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    /// Relative to the root, separated by `/`.
    pub path: String,
    pub dir: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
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

pub(crate) fn walk(root: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(root);
    walk.hidden(false)
        .require_git(false)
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
}
