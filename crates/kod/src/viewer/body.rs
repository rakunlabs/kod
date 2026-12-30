//! What is in a file that is not text. Large ones stay on the disk, and the system reads the parts of
//! them that are looked at.

use std::fs::{self, File};
use std::io::{self, Seek, Write};
use std::path::{Path, PathBuf};

use memmap2::Mmap;
use tempfile::{SpooledData, SpooledTempFile};

/// Larger files are not kept in memory.
pub const IN_MEMORY: usize = 32 * 1024 * 1024;

pub enum Body {
    Memory(Vec<u8>),
    /// A temporary file, which is gone when this is.
    Disk(
        Mmap,
        #[expect(dead_code, reason = "it is deleted when it is closed")] File,
    ),
}

impl AsRef<[u8]> for Body {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Memory(bytes) => bytes,
            Self::Disk(map, _) => map,
        }
    }
}

/// For large files. `/tmp` is in memory on many systems.
fn temp_dir() -> PathBuf {
    let disk = Path::new("/var/tmp");
    match cfg!(target_os = "linux") && disk.is_dir() {
        true => disk.to_owned(),
        false => std::env::temp_dir(),
    }
}

#[allow(unsafe_code)]
fn map(file: File) -> io::Result<Body> {
    // SAFETY: this would be undefined if somebody changed the file, and would end kod if somebody made
    // it shorter. It is a temporary one of this process, which has no name that others could open.
    let map = unsafe { Mmap::map(&file)? };
    Ok(Body::Disk(map, file))
}

impl Body {
    pub fn read(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        if file.metadata()?.len() <= IN_MEMORY as u64 {
            return fs::read(path).map(Self::Memory);
        }
        // Other programs can write to the file itself at any time, such as LaTeX.
        let mut copy = tempfile::tempfile_in(temp_dir())?;
        io::copy(&mut file, &mut copy)?;
        map(copy)
    }

    pub fn into_vec(self) -> Vec<u8> {
        match self {
            Self::Memory(bytes) => bytes,
            Self::Disk(map, _) => map.to_vec(),
        }
    }
}

/// Takes the parts of a file in order.
pub struct Parts {
    file: SpooledTempFile,
    pub len: u64,
}

impl Parts {
    pub fn new() -> Self {
        Self {
            file: tempfile::spooled_tempfile_in(IN_MEMORY, temp_dir()),
            len: 0,
        }
    }

    pub fn push(&mut self, part: &[u8]) -> io::Result<()> {
        self.file.write_all(part)?;
        self.len += part.len() as u64;
        Ok(())
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.file.set_len(0)?;
        self.file.rewind()?;
        self.len = 0;
        Ok(())
    }

    pub fn finish(self) -> io::Result<Body> {
        match self.file.into_inner() {
            SpooledData::InMemory(bytes) => Ok(Body::Memory(bytes.into_inner())),
            SpooledData::OnDisk(file) => map(file),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_files_stay_on_the_disk() {
        for (size, on_disk) in [(0, false), (IN_MEMORY, false), (IN_MEMORY + 1, true)] {
            let bytes: Vec<u8> = (0..size).map(|at| (at % 251) as u8).collect();
            let mut parts = Parts::new();
            parts.push(b"something else").unwrap();
            parts.clear().unwrap();
            for part in bytes.chunks(1 << 20) {
                parts.push(part).unwrap();
            }
            assert_eq!(parts.len, size as u64);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("a");
            fs::write(&path, &bytes).unwrap();
            let read = Body::read(&path).unwrap();
            // Whatever happens to the file doesn't change it.
            fs::write(&path, "").unwrap();
            for body in [read, parts.finish().unwrap()] {
                assert_eq!(matches!(body, Body::Disk(..)), on_disk);
                assert!(body.as_ref() == bytes);
            }
        }
    }
}
