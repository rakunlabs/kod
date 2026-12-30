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
    /// The server runs for a room of somebody else, and knows the files by their names there.
    Room {
        /// What stands for the folder of the room here.
        root: PathBuf,
    },
}

const ROOM: &str = "room://";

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
            Self::Room { root } => {
                let inside = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
                format!("/{}", inside.replace('\\', "/"))
            }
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
            Self::Wsl { .. } | Self::Room { .. } => self.to_server(path),
        }
    }

    /// The file a program there means by `path`.
    pub fn from_program(&self, path: &str) -> PathBuf {
        match self {
            Self::Local => PathBuf::from(path),
            Self::Room { root } => root
                .iter()
                .chain(Path::new(path.trim_start_matches('/')))
                .collect(),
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
        let start = match self {
            Self::Room { .. } => ROOM,
            _ if path.starts_with('/') => "file://",
            _ => "file:///",
        };
        start.to_owned() + &encode(&path)
    }

    /// How a file of a room is called. `name` is its path in the folder, separated by `/`.
    pub fn room_uri(name: &str) -> String {
        format!("{ROOM}/{}", encode(name))
    }

    /// The other way around. `None` if it could lead out of the folder.
    pub fn from_room_uri(uri: &str) -> Option<String> {
        let name = decode(uri.strip_prefix(ROOM)?.strip_prefix('/')?)?;
        let is_name = |part: &str| !["", ".", ".."].contains(&part) && !part.contains('\\');
        name.split('/').all(is_name).then_some(name)
    }

    /// `None` when `uri` does not name a file.
    pub fn from_uri(&self, uri: &str) -> Option<PathBuf> {
        if let Self::Room { .. } = self {
            return Self::from_room_uri(uri).map(|name| self.from_program(&name));
        }
        let path = decode(uri.strip_prefix("file://")?)?;
        if !path.starts_with('/') {
            return None;
        }
        Some(match self {
            Self::Wsl { .. } | Self::Room { .. } => self.from_program(&path),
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

fn encode(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte.into())
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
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
    fn files_of_a_room_have_names_of_their_own() {
        let root = Path::new("nowhere").join("shop");
        let paths = Paths::Room { root: root.clone() };
        let file = root.join("a b").join("ğ.rs");
        let uri = paths.to_uri(&file);
        assert_eq!(uri, "room:///a%20b/%C4%9F.rs");
        assert_eq!(uri, Paths::room_uri("a b/ğ.rs"));
        assert_eq!(paths.from_uri(&uri), Some(file));
        for bad in [
            "file:///a",
            "outside:",
            "room:///../a",
            "room:///a//b",
            "room:///%2e%2e/a",
        ] {
            assert_eq!(paths.from_uri(bad), None, "{bad}");
        }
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
