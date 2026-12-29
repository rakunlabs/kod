//! Finds a newer kod on GitHub and puts it in place of the one that runs.
//!
//! As `install.sh` does, this uses `curl` and `tar`, which macOS and Windows have too.

use std::fmt::{self, Write as _};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const PROGRAM: &str = if cfg!(windows) { "kod.exe" } else { "kod" };
/// The command for WSL terminals, which is next to `kod.exe`.
const WSL_COMMAND: &str = "kod";
const SUMS: &str = "SHA256SUMS";
/// Windows can't delete a program that runs, so the old one gets a name that starts like this.
const OLD: &str = "kod-old-";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    /// The version of this kod.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Self([0; 3]))
    }

    /// Reads one such as `0.1.2`. Previews such as `0.2.0-rc.1` are not for everyone.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| part.parse().ok());
        let version = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Self(version))
    }

    /// Reads the address that GitHub leads to for the latest release.
    fn from_page(url: &str) -> Option<Self> {
        Self::parse(url.trim().rsplit_once("/releases/tag/v")?.1)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// Asks GitHub for the latest version. `None` when this one is not older.
pub fn find() -> Result<Option<Version>, String> {
    let mut command = curl();
    command.args(["--max-time", "60", "--write-out", "%{url_effective}"]);
    command.args(["--output", if cfg!(windows) { "NUL" } else { "/dev/null" }]);
    command.arg(format!("{REPOSITORY}/releases/latest"));
    let latest = Version::from_page(&run(command)?);
    Ok(latest.filter(|latest| *latest > Version::current()))
}

/// Downloads a version, checks it, and puts it in place of `program`.
pub fn install(version: Version, program: &Path) -> Result<(), String> {
    let archive = archive().ok_or("there is no download for this system")?;
    let folder = program.parent().ok_or("kod is in no folder")?;
    // Next to the program, so that a move is enough to replace it.
    let dir = tempfile::Builder::new()
        .prefix(".kod-update-")
        .tempdir_in(folder)
        .map_err(|e| format!("could not write to {}: {e}", folder.display()))?;
    for name in [archive, SUMS] {
        let mut command = curl();
        // Gives up when nothing comes for a minute.
        command.args(["--speed-limit", "1", "--speed-time", "60"]);
        command.arg("--output").arg(dir.path().join(name));
        command.arg(format!("{REPOSITORY}/releases/download/v{version}/{name}"));
        run(command)?;
    }
    unpack(dir.path(), archive)?;
    check(&dir.path().join(PROGRAM), version)?;
    replace(dir.path(), program, cfg!(windows))
        .map_err(|e| format!("could not replace {}: {e}", program.display()))
}

/// Deletes what earlier updates had to leave behind.
pub fn clean(program: &Path) {
    let entries = program.parent().and_then(|dir| fs::read_dir(dir).ok());
    for entry in entries.into_iter().flatten().flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(OLD) {
            // This fails while a window still runs it.
            fs::remove_file(entry.path()).ok();
        }
    }
}

/// The names are those in `.github/workflows/release.yml`.
fn archive() -> Option<&'static str> {
    use std::env::consts::{ARCH, OS};
    Some(match (OS, ARCH) {
        ("linux", "x86_64") => "kod-linux-x86_64.tar.gz",
        ("linux", "aarch64") => "kod-linux-arm64.tar.gz",
        ("macos", "x86_64") => "kod-macos-x86_64.tar.gz",
        ("macos", "aarch64") => "kod-macos-arm64.tar.gz",
        ("windows", "x86_64") => "kod-windows-x86_64.zip",
        _ => return None,
    })
}

fn unpack(dir: &Path, archive: &str) -> Result<(), String> {
    let read = |name| fs::read(dir.join(name)).map_err(|e| format!("could not read {name}: {e}"));
    let sums = read(SUMS)?;
    if expected(&String::from_utf8_lossy(&sums), archive) != Some(&sum(&read(archive)?)) {
        return Err(format!("the checksum of {archive} does not match"));
    }
    let mut command = tool("tar");
    command.current_dir(dir).args(["-xf", archive, PROGRAM]);
    if cfg!(windows) {
        command.arg(WSL_COMMAND);
    }
    run(command).map(drop)
}

fn expected<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    let mut lines = sums.lines().filter_map(|line| line.split_once("  "));
    lines.find(|(_, file)| *file == name).map(|(sum, _)| sum)
}

fn sum(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in Sha256::digest(bytes) {
        write!(text, "{byte:02x}").ok();
    }
    text
}

/// Runs the new program, as it may need a newer system than this one.
fn check(program: &Path, version: Version) -> Result<(), String> {
    let mut command = Command::new(program);
    command.arg("--version");
    let printed = run(command).map_err(|e| format!("the new version does not run here: {e}"))?;
    if printed.trim() == format!("kod {version}") {
        Ok(())
    } else {
        Err(format!("the download is not kod {version}"))
    }
}

/// `keep_old` is for systems that can't replace a program while it runs, but can rename it.
fn replace(dir: &Path, program: &Path, keep_old: bool) -> io::Result<()> {
    let new = dir.join(PROGRAM);
    if !keep_old {
        return fs::rename(new, program);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let old = format!("{OLD}{}.exe", now.unwrap_or_default().as_nanos());
    let old = program.with_file_name(old);
    fs::rename(program, &old)?;
    if let Err(e) = fs::rename(new, program) {
        fs::rename(old, program)?;
        return Err(e);
    }
    let command = program.with_file_name(WSL_COMMAND);
    if cfg!(windows) && command.exists() {
        // The one that is there still works.
        fs::rename(dir.join(WSL_COMMAND), command).ok();
    }
    Ok(())
}

fn curl() -> Command {
    let mut command = tool("curl");
    command.args(["--proto", "=https", "--fail", "--silent", "--show-error"]);
    command.args(["--location", "--connect-timeout", "20"]);
    command
}

/// On Windows, `PATH` may lead to another `tar`, which can't read zip files.
fn tool(name: &str) -> Command {
    let system = std::env::var_os("SystemRoot").filter(|_| cfg!(windows));
    Command::new(match system {
        Some(root) => PathBuf::from(root)
            .join("System32")
            .join(name)
            .with_extension("exe"),
        None => name.into(),
    })
}

/// Returns what a command prints. An error is what it says about it.
fn run(mut command: Command) -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let name = Path::new(command.get_program()).file_stem();
    let name = name.unwrap_or_default().to_string_lossy().into_owned();
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run {name}: {e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let errors = String::from_utf8_lossy(&output.stderr);
    Err(match errors.trim() {
        "" => format!("{name} failed: {}", output.status),
        errors => errors.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_compares_versions() {
        let of = |text| Version::parse(text);
        assert!(of("0.10.0") > of("0.9.9"));
        assert_eq!(of("1.2.3").unwrap().to_string(), "1.2.3");
        for text in ["1.2", "1.2.3.4", "0.2.0-rc.1", "v1.2.3", ""] {
            assert_eq!(of(text), None, "{text}");
        }
        let page = Version::from_page("https://github.com/rakunlabs/kod/releases/tag/v0.2.0");
        assert_eq!(page, of("0.2.0"));
        // Where GitHub leads to when there is no release.
        let none = Version::from_page("https://github.com/rakunlabs/kod/releases");
        assert_eq!(none, None);
    }

    #[test]
    fn finds_the_checksum_of_a_file() {
        let sums = "aa  kod-linux-x86_64.tar.gz\nbb  kod-linux-arm64.tar.gz\n";
        assert_eq!(expected(sums, "kod-linux-arm64.tar.gz"), Some("bb"));
        assert_eq!(expected(sums, "kod"), None);
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sum(b"abc"), abc);
    }

    #[cfg(unix)]
    #[test]
    fn replaces_the_program_with_a_checked_one() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("kod");
        fs::write(&program, "old").unwrap();
        let dir = tempfile::tempdir_in(folder.path()).unwrap();
        let new = dir.path().join("kod");
        fs::write(&new, "#!/bin/sh\necho kod 9.0.0\n").unwrap();
        fs::set_permissions(&new, fs::Permissions::from_mode(0o755)).unwrap();
        let mut tar = Command::new("tar");
        tar.current_dir(dir.path())
            .args(["-czf", "a.tar.gz", "kod"]);
        run(tar).unwrap();
        fs::remove_file(&new).unwrap();

        fs::write(dir.path().join(SUMS), "00  a.tar.gz\n").unwrap();
        assert!(unpack(dir.path(), "a.tar.gz").is_err());
        assert!(!new.exists());
        let sums = sum(&fs::read(dir.path().join("a.tar.gz")).unwrap());
        fs::write(dir.path().join(SUMS), format!("{sums}  a.tar.gz\n")).unwrap();
        unpack(dir.path(), "a.tar.gz").unwrap();
        assert!(check(&new, Version([8, 0, 0])).is_err());
        check(&new, Version([9, 0, 0])).unwrap();

        replace(dir.path(), &program, false).unwrap();
        check(&program, Version([9, 0, 0])).unwrap();
    }

    #[test]
    fn keeps_a_program_that_runs_until_the_next_start() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join(PROGRAM);
        fs::write(&program, "old").unwrap();
        let dir = tempfile::tempdir_in(folder.path()).unwrap();
        // Without a new one, the old one stays.
        assert!(replace(dir.path(), &program, true).is_err());
        assert_eq!(fs::read_to_string(&program).unwrap(), "old");
        fs::write(dir.path().join(PROGRAM), "new").unwrap();
        replace(dir.path(), &program, true).unwrap();
        assert_eq!(fs::read_to_string(&program).unwrap(), "new");
        let count = || fs::read_dir(folder.path()).unwrap().count();
        assert_eq!(count(), 3);
        clean(&program);
        assert_eq!(count(), 2);
    }
}
