//! Creating, moving and copying files and folders. Nothing here replaces a file that exists.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn exists_error(path: &Path) -> io::Error {
    let name = path.file_name().unwrap_or(path.as_os_str());
    let text = format!("{} already exists", name.display());
    io::Error::new(io::ErrorKind::AlreadyExists, text)
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// The path for a name the user typed. With `/` in it, it is in folders in `folder`.
pub fn named(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let is_separator = |c| c == '/' || (cfg!(windows) && c == '\\');
    let mut path = folder.to_owned();
    for part in name.trim().split(is_separator) {
        if part.is_empty() || part == "." || part == ".." || (cfg!(windows) && part.contains(':')) {
            return Err(format!("{name} can't be a name"));
        }
        path.push(part);
    }
    Ok(path)
}

/// Creates an empty file or a folder, and the folders it is in.
pub fn create(path: &Path, dir: bool) -> io::Result<()> {
    if exists(path) {
        return Err(exists_error(path));
    }
    if dir {
        return fs::create_dir_all(path);
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::File::create_new(path).map(drop)
}

/// Moves or renames a file or a folder.
pub fn relocate(from: &Path, to: &Path) -> io::Result<()> {
    if to != from && to.starts_with(from) {
        return Err(io::Error::other("a folder can't go into itself"));
    }
    // Where case doesn't matter, a name that only differs in it is the same file. A link and the
    // file it leads to are not.
    let same = || {
        let lower = |path: &Path| path.to_string_lossy().to_lowercase();
        let is_link = |path: &Path| path.symlink_metadata().is_ok_and(|meta| meta.is_symlink());
        let found = from.canonicalize().ok().zip(to.canonicalize().ok());
        lower(from) == lower(to)
            && !is_link(from)
            && !is_link(to)
            && found.is_some_and(|(from, to)| from == to)
    };
    if exists(to) && !same() {
        return Err(exists_error(to));
    }
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    match fs::rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy(from, to)?;
            remove(from)
        }
        result => result,
    }
}

/// Copies a file or a folder with what is in it.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let kind = from.symlink_metadata()?.file_type();
    if kind.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
        return Ok(());
    }
    #[cfg(unix)]
    if kind.is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    }
    fs::copy(from, to).map(drop)
}

/// Copies a file or a folder into `folder`, under another name if its own is taken there.
/// Returns the path of the copy.
pub fn copy_into(from: &Path, folder: &Path) -> io::Result<PathBuf> {
    if folder.starts_with(from) {
        return Err(io::Error::other("a folder can't go into itself"));
    }
    let name = from.file_name().unwrap_or_default();
    let mut to = folder.join(name);
    if exists(&to) {
        let whole = from.is_dir();
        let stem = if whole { None } else { from.file_stem() };
        let stem = stem.unwrap_or(name).to_string_lossy().into_owned();
        let end = from.extension().filter(|_| !whole);
        let end = end.map_or(String::new(), |end| format!(".{}", end.display()));
        let mut number = 1;
        while exists(&to) {
            let count = if number == 1 {
                String::new()
            } else {
                format!(" {number}")
            };
            to = folder.join(format!("{stem} copy{count}{end}"));
            number += 1;
        }
    }
    copy(from, &to)?;
    Ok(to)
}

/// Deletes a file, or a folder with what is in it, for good.
pub fn remove(path: &Path) -> io::Result<()> {
    if path.symlink_metadata()?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_replace_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name| dir.path().join(name);
        fs::create_dir(path("real")).unwrap();
        fs::write(path("real/a"), "text").unwrap();
        std::os::unix::fs::symlink("real/a", path("a")).unwrap();
        assert!(relocate(&path("a"), &path("real/a")).is_err());
        assert_eq!(fs::read_to_string(path("real/a")).unwrap(), "text");
    }

    #[test]
    fn never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        create(&at("new/a.txt"), false).unwrap();
        fs::write(at("new/a.txt"), "a").unwrap();
        fs::write(at("b.txt"), "b").unwrap();
        assert!(create(&at("b.txt"), false).is_err());
        assert!(create(&at("b.txt"), true).is_err());
        let error = relocate(&at("new/a.txt"), &at("b.txt")).unwrap_err();
        assert_eq!(error.to_string(), "b.txt already exists");
        relocate(&at("new/a.txt"), &at("c/a.txt")).unwrap();
        assert_eq!(fs::read_to_string(at("c/a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(at("b.txt")).unwrap(), "b");
    }

    #[test]
    fn copies_get_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir_all(at("a.d/in")).unwrap();
        fs::write(at("a.d/in/x.tar"), "x").unwrap();
        let copy = |name: &str| copy_into(&at(name), dir.path()).unwrap();
        assert_eq!(copy("a.d"), at("a.d copy"));
        assert_eq!(fs::read_to_string(at("a.d copy/in/x.tar")).unwrap(), "x");
        assert_eq!(copy("a.d/in/x.tar"), at("x.tar"));
        assert_eq!(copy("x.tar"), at("x copy.tar"));
        assert_eq!(copy("x.tar"), at("x copy 2.tar"));
        fs::write(at(".env"), "").unwrap();
        assert_eq!(copy(".env"), at(".env copy"));
        assert!(copy_into(&at("a.d"), &at("a.d/in")).is_err());
        assert!(relocate(&at("a.d"), &at("a.d/in/b")).is_err());
    }

    #[test]
    fn names_stay_in_the_folder() {
        let folder = Path::new("f");
        assert_eq!(
            named(folder, " a/b.txt "),
            Ok(folder.join("a").join("b.txt"))
        );
        for name in ["", " ", "..", "a/../..", "/etc", "a//b", "a/"] {
            assert!(named(folder, name).is_err(), "{name}");
        }
    }
}
