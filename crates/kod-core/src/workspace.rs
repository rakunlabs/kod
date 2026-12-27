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
    let walk = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    for entry in walk.flatten().filter(|entry| entry.depth() > 0) {
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        let Some(path) = relative.to_str() else {
            continue;
        };
        if listing.entries.len() == MAX_ENTRIES {
            listing.truncated = true;
            break;
        }
        listing.entries.push(Entry {
            path: path.replace(std::path::MAIN_SEPARATOR, "/"),
            dir: entry.file_type().is_some_and(|kind| kind.is_dir()),
        });
    }
    listing.entries.sort();
    listing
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
