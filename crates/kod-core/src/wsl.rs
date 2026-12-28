//! Folders inside WSL, as Windows sees them: `\\wsl.localhost\<distro>\...`.

use std::path::{Path, PathBuf};

/// The WSL distribution `path` is in, when it is a Windows path to one.
pub fn distro(path: &Path) -> Option<&str> {
    let path = path.to_str()?;
    let path = path
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| path.strip_prefix(r"\\"))
        .or_else(|| path.strip_prefix("//"))?;
    let mut parts = path.split(['\\', '/']);
    let host = parts.next()?;
    if !host.eq_ignore_ascii_case("wsl.localhost") && !host.eq_ignore_ascii_case("wsl$") {
        return None;
    }
    parts.next().filter(|name| !name.is_empty())
}

/// The distribution a Windows path is in, and the path as Linux sees it.
pub fn linux_path(path: &Path) -> Option<(&str, String)> {
    let distro = distro(path)?;
    let text = path.to_str()?.replace('\\', "/");
    // What follows `//wsl.localhost/<distro>`.
    let rest = &text[text.find(distro)? + distro.len()..];
    let rest = if rest.is_empty() { "/" } else { rest };
    Some((distro, rest.to_owned()))
}

/// A path that a program next to `near` gave. One of Linux becomes one that Windows can open.
pub fn from_program(near: &Path, path: &str) -> PathBuf {
    match distro(near) {
        Some(distro) => {
            let path = path.replace('/', r"\");
            format!(r"\\wsl.localhost\{distro}{path}").into()
        }
        None => path.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_wsl_paths() {
        let distro = |path: &'static str| distro(Path::new(path));
        assert_eq!(distro(r"\\wsl.localhost\Ubuntu\home\ray"), Some("Ubuntu"));
        assert_eq!(distro(r"\\WSL$\Debian"), Some("Debian"));
        assert_eq!(
            distro(r"\\?\UNC\wsl.localhost\Ubuntu-24.04\tmp"),
            Some("Ubuntu-24.04")
        );
        assert_eq!(distro("//wsl.localhost/Ubuntu/home"), Some("Ubuntu"));
        assert_eq!(distro(r"\\server\share"), None);
        assert_eq!(distro(r"\\wsl.localhost\"), None);
        assert_eq!(distro(r"C:\Users"), None);
        assert_eq!(distro("/home/ray"), None);
        let path = Path::new(r"\\wsl.localhost\Ubuntu\home\ray");
        assert_eq!(linux_path(path), Some(("Ubuntu", "/home/ray".into())));
        let expected = PathBuf::from(r"\\wsl.localhost\Ubuntu\a\.git");
        assert_eq!(from_program(path, "/a/.git"), expected);
        assert_eq!(
            from_program(Path::new("/x"), "/a/.git"),
            PathBuf::from("/a/.git")
        );
    }
}
