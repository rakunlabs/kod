//! Downloads with `curl`, which macOS and Windows have too.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// In bytes.
const MAX_SIZE: &str = "33554432";

/// Downloads something small. Only `https` addresses work.
pub fn get(url: &str) -> Result<Vec<u8>, String> {
    let mut command = curl();
    command.args(["--globoff", "--max-time", "60", "--max-filesize", MAX_SIZE]);
    command.args(["--url", url]);
    output(command)
}

pub(crate) fn curl() -> Command {
    let mut command = tool("curl");
    command.args(["--proto", "=https", "--fail", "--silent", "--show-error"]);
    command.args(["--location", "--connect-timeout", "20"]);
    command
}

/// On Windows, `PATH` may lead to another `tar`, which can't read zip files.
pub(crate) fn tool(name: &str) -> Command {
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
pub(crate) fn run(command: Command) -> Result<String, String> {
    output(command).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn output(mut command: Command) -> Result<Vec<u8>, String> {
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
        return Ok(output.stdout);
    }
    let errors = String::from_utf8_lossy(&output.stderr);
    Err(match errors.trim() {
        "" => format!("{name} failed: {}", output.status),
        errors => errors.to_owned(),
    })
}
