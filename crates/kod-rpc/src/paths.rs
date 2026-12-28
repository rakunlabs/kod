//! File URIs, and paths as a server inside WSL sees them.

use std::path::{Path, PathBuf};

use kod_core::wsl;

/// Translates between the editor's paths and a server's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Paths {
    Local,
    /// The server runs inside this WSL distribution, and the editor on Windows.
    Wsl {
        distro: String,
    },
}

impl Paths {
    /// How a server for files under `root` sees paths.
    pub fn for_root(root: &Path) -> Self {
        match wsl::distro(root) {
            Some(distro) => Self::Wsl {
                distro: distro.to_owned(),
            },
            None => Self::Local,
        }
    }

    /// `path` as the server sees it, separated by `/`.
    pub fn to_server(&self, path: &Path) -> String {
        let text = path.to_string_lossy();
        match self {
            Self::Local if cfg!(windows) => text.replace('\\', "/"),
            Self::Local => text.into_owned(),
            Self::Wsl { distro } => {
                let text = text.replace('\\', "/");
                // What follows `//wsl.localhost/<distro>`.
                match text.find(distro.as_str()) {
                    Some(at) if at + distro.len() < text.len() => {
                        text[at + distro.len()..].to_owned()
                    }
                    _ => "/".to_owned(),
                }
            }
        }
    }

    /// `path` as a program there writes it.
    pub fn to_program(&self, path: &Path) -> String {
        match self {
            Self::Local => path.to_string_lossy().into_owned(),
            Self::Wsl { .. } => self.to_server(path),
        }
    }

    /// The file a program there means by `path`.
    pub fn from_program(&self, path: &str) -> PathBuf {
        match self {
            Self::Local => PathBuf::from(path),
            Self::Wsl { distro } => {
                let path = path.replace('/', "\\");
                PathBuf::from(format!(r"\\wsl.localhost\{distro}{path}"))
            }
        }
    }

    /// Whether both name the same file to the server.
    pub fn same(&self, a: &Path, b: &Path) -> bool {
        let (a, b) = (self.to_server(a), self.to_server(b));
        if cfg!(windows) && *self == Self::Local {
            a.eq_ignore_ascii_case(&b)
        } else {
            a == b
        }
    }

    pub fn to_uri(&self, path: &Path) -> String {
        let path = self.to_server(path);
        let mut uri = String::from(if path.starts_with('/') {
            "file://"
        } else {
            "file:///"
        });
        for byte in path.bytes() {
            match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                    uri.push(byte.into())
                }
                _ => uri.push_str(&format!("%{byte:02X}")),
            }
        }
        uri
    }

    /// `None` when `uri` does not name a file.
    pub fn from_uri(&self, uri: &str) -> Option<PathBuf> {
        let path = decode(uri.strip_prefix("file://")?)?;
        if !path.starts_with('/') {
            return None;
        }
        Some(match self {
            Self::Wsl { .. } => self.from_program(&path),
            Self::Local if cfg!(windows) => {
                let path = path[1..].replace('/', "\\");
                // Servers disagree about the case of the drive letter.
                let drive = path.get(..1)?.to_ascii_uppercase();
                PathBuf::from(drive + &path[1..])
            }
            Self::Local => PathBuf::from(path),
        })
    }
}

fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        if *first == b'%' {
            let digits = std::str::from_utf8(rest.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(digits, 16).ok()?);
            rest = &rest[2..];
        } else {
            bytes.push(*first);
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn local_paths_round_trip() {
        let path = Path::new("/home/ray/a b/ğ#%.rs");
        let uri = Paths::Local.to_uri(path);
        assert_eq!(uri, "file:///home/ray/a%20b/%C4%9F%23%25.rs");
        assert_eq!(Paths::Local.from_uri(&uri).as_deref(), Some(path));
        assert_eq!(Paths::Local.from_uri("https://example.com/a"), None);
        assert_eq!(Paths::Local.from_uri("file:///a%2"), None);
    }

    #[test]
    fn wsl_paths_are_linux_paths_to_the_server() {
        let path = Path::new(r"\\wsl.localhost\Ubuntu\home\ray\main.rs");
        let paths = Paths::for_root(path);
        assert_eq!(
            paths,
            Paths::Wsl {
                distro: "Ubuntu".into()
            }
        );
        assert_eq!(paths.to_uri(path), "file:///home/ray/main.rs");
        assert_eq!(paths.to_program(path), "/home/ray/main.rs");
        assert_eq!(paths.from_program("/home/ray/main.rs"), path);
        assert_eq!(
            paths.from_uri("file:///home/ray/main.rs").as_deref(),
            Some(path)
        );
        assert_eq!(paths.to_server(Path::new(r"\\wsl.localhost\Ubuntu")), "/");
    }
}
