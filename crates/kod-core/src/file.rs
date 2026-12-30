//! Reading and writing text files without losing what the editor does not show.

use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::wsl;

/// Files larger than this are not opened.
pub const MAX_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) const BOM: &str = "\u{feff}";

/// What the text on screen leaves out of the file, restored on save.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Format {
    /// Every line ends in `\r\n`. A file with mixed endings keeps its `\r`s in the text.
    pub crlf: bool,
    pub bom: bool,
}

/// Identifies a version of a file on disk.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Stamp {
    #[serde(with = "since_epoch")]
    modified: Option<SystemTime>,
    len: u64,
}

impl Stamp {
    fn of(meta: &Metadata) -> Self {
        Self {
            modified: meta.modified().ok(),
            len: meta.len(),
        }
    }
}

/// serde fails for a time before 1970. Such a file only looks changed here.
mod since_epoch {
    use std::time::{Duration, SystemTime};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(time: &Option<SystemTime>, to: S) -> Result<S::Ok, S::Error> {
        let since = time.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok());
        since.serialize(to)
    }

    pub fn deserialize<'a, D: Deserializer<'a>>(from: D) -> Result<Option<SystemTime>, D::Error> {
        let since = Option::<Duration>::deserialize(from)?;
        Ok(since.and_then(|since| SystemTime::UNIX_EPOCH.checked_add(since)))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub text: String,
    pub format: Format,
    /// `None` when the file does not exist yet.
    pub stamp: Option<Stamp>,
}

#[derive(Debug)]
pub enum LoadError {
    Io(io::Error),
    NotAFile,
    UnresolvedLink,
    TooLarge,
    NotText,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::NotAFile => f.write_str("not a regular file"),
            Self::UnresolvedLink => f.write_str("the file this link points to can't be opened"),
            Self::TooLarge => write!(f, "larger than {} MB", MAX_BYTES / 1024 / 1024),
            Self::NotText => f.write_str("not a UTF-8 text file"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<io::Error> for LoadError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug)]
pub enum SaveError {
    Io(io::Error),
    /// The file changed on disk since it was read.
    Changed,
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Changed => f.write_str("the file changed on disk"),
        }
    }
}

impl std::error::Error for SaveError {}

impl From<io::Error> for SaveError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// The version of a file that is on the disk now. `None` if there is no file.
pub fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok().filter(Metadata::is_file)?;
    Some(Stamp::of(&meta))
}

/// Reads `path`. A path that does not exist gives an empty file.
pub fn load(path: &Path) -> Result<Loaded, LoadError> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Windows cannot follow links inside WSL, so there this is not always a broken link.
            if fs::symlink_metadata(path).is_ok() {
                return Err(LoadError::UnresolvedLink);
            }
            return Ok(Loaded {
                text: String::new(),
                format: Format::default(),
                stamp: None,
            });
        }
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() {
        return Err(LoadError::NotAFile);
    }
    if meta.len() > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    if bytes.contains(&0) {
        return Err(LoadError::NotText);
    }
    let text = String::from_utf8(bytes).map_err(|_| LoadError::NotText)?;
    let (text, format) = decode(text);
    Ok(Loaded {
        text,
        format,
        stamp: Some(Stamp::of(&meta)),
    })
}

fn decode(mut text: String) -> (String, Format) {
    let bom = text.starts_with(BOM);
    if bom {
        text.drain(..BOM.len());
    }
    let crlf_count = text.matches("\r\n").count();
    let crlf = crlf_count > 0
        && crlf_count == text.matches('\n').count()
        && crlf_count == text.matches('\r').count();
    if crlf {
        text = text.replace("\r\n", "\n");
    }
    (text, Format { crlf, bom })
}

/// The text as it is in the file.
pub fn encode(text: &str, format: Format) -> String {
    let body = if format.crlf {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.to_owned()
    };
    if format.bom {
        format!("{BOM}{body}")
    } else {
        body
    }
}

/// Writes `text` to `path`, replacing the file in one step so a crash never leaves half of it.
///
/// Fails with [`SaveError::Changed`] when the file on disk is not the version `expected` names,
/// unless `force` is set.
pub fn save(
    path: &Path,
    text: &str,
    format: Format,
    expected: Option<Stamp>,
    force: bool,
) -> Result<Stamp, SaveError> {
    let current = match fs::metadata(path) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if !force && current.as_ref().map(Stamp::of) != expected {
        return Err(SaveError::Changed);
    }

    // Windows cannot see Linux permissions, so a replacement file would lose the executable bit.
    if current.is_some() && wsl::distro(path).is_some() {
        write_in_place(path, &encode(text, format))?;
        return Ok(Stamp::of(&fs::metadata(path)?));
    }

    // Replacing a symlink would turn it into a regular file, so write to what it points at.
    let target = if current.is_some() {
        fs::canonicalize(path)?
    } else {
        path.to_owned()
    };
    let dir = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let bytes = encode(text, format);

    if let Some(meta) = &current {
        // A rename would get around a read-only file, so ask for write access first.
        fs::OpenOptions::new().write(true).open(&target)?;
        match tempfile::Builder::new().prefix(".kod-").tempfile_in(dir) {
            Ok(mut temp) => {
                temp.write_all(bytes.as_bytes())?;
                temp.as_file().set_permissions(meta.permissions())?;
                temp.as_file().sync_all()?;
                temp.persist(&target).map_err(|e| e.error)?;
            }
            // The file is writable but its directory is not.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                write_in_place(&target, &bytes)?
            }
            Err(e) => return Err(e.into()),
        }
    } else {
        fs::create_dir_all(dir)?;
        write_in_place(&target, &bytes)?;
    }
    Ok(Stamp::of(&fs::metadata(&target)?))
}

fn write_in_place(path: &Path, bytes: &str) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(bytes: &[u8]) -> (Loaded, Vec<u8>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, bytes).unwrap();
        let loaded = load(&path).unwrap();
        save(&path, &loaded.text, loaded.format, loaded.stamp, false).unwrap();
        (loaded, fs::read(&path).unwrap())
    }

    #[test]
    fn keeps_line_endings_and_bom() {
        for bytes in [
            &b"a\nb\n"[..],
            b"a\r\nb\r\n",
            b"a\r\nb\nc",
            b"a\rb\r\n",
            b"\xef\xbb\xbfa\r\nb",
            b"",
            "çğış\n".as_bytes(),
        ] {
            assert_eq!(round_trip(bytes).1, bytes);
        }
        assert_eq!(round_trip(b"a\r\nb\r\n").0.text, "a\nb\n");
    }

    #[test]
    fn refuses_binary_files_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        fs::write(&path, b"a\0b").unwrap();
        assert!(matches!(load(&path), Err(LoadError::NotText)));
        fs::write(&path, b"\xff\xfe").unwrap();
        assert!(matches!(load(&path), Err(LoadError::NotText)));
        assert!(matches!(load(dir.path()), Err(LoadError::NotAFile)));
    }

    #[test]
    fn does_not_overwrite_a_file_changed_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "one").unwrap();
        let loaded = load(&path).unwrap();
        fs::write(&path, "changed elsewhere").unwrap();
        let result = save(&path, "mine", loaded.format, loaded.stamp, false);
        assert!(matches!(result, Err(SaveError::Changed)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "changed elsewhere");
        save(&path, "mine", loaded.format, loaded.stamp, true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
    }

    #[test]
    fn creates_a_new_file_but_not_over_one_that_appeared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/new.txt");
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.stamp, None);
        save(&path, "hi", loaded.format, None, false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "hi");
        assert!(matches!(
            save(&path, "x", loaded.format, None, false),
            Err(SaveError::Changed)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn keeps_permissions_and_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.sh");
        let link = dir.path().join("link.sh");
        fs::write(&path, "a").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&path, &link).unwrap();
        let broken = dir.path().join("broken");
        symlink("missing", &broken).unwrap();
        assert!(matches!(load(&broken), Err(LoadError::UnresolvedLink)));
        let loaded = load(&link).unwrap();
        save(&link, "b", loaded.format, loaded.stamp, false).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&path).unwrap(), "b");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
}
