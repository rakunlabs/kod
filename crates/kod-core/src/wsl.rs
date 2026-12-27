//! Folders inside WSL, as Windows sees them: `\\wsl.localhost\<distro>\...`.

use std::path::Path;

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
    }
}
