//! Gives the terminal back by going on in a new process.

use std::env;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

pub const FOREGROUND: &str = "--foreground";

/// Starts kod again on its own, if a terminal waits for this process. Returns whether it did.
pub fn detach() -> bool {
    let again = || start(&env::current_exe()?, env::args_os().skip(1));
    terminal_waits() && again().is_ok()
}

/// Starts `program`, which is a kod, apart from this process.
pub fn start(program: &Path, args: impl IntoIterator<Item: AsRef<OsStr>>) -> io::Result<()> {
    let mut command = Command::new(program);
    command
        .arg(FOREGROUND)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    separate(&mut command)?;
    command.spawn().map(drop)
}

#[cfg(unix)]
fn terminal_waits() -> bool {
    use std::io::IsTerminal;

    // Without a display kod can't start, and in the background nobody would see why.
    let set = |name| env::var_os(name).is_some_and(|value| !value.is_empty());
    let display = cfg!(target_os = "macos") || set("WAYLAND_DISPLAY") || set("DISPLAY");
    display
        && (io::stdin().is_terminal() || io::stdout().is_terminal() || io::stderr().is_terminal())
}

/// Keeps Ctrl+C in the terminal from reaching the new process.
#[cfg(unix)]
fn separate(command: &mut Command) -> io::Result<()> {
    use std::os::unix::process::CommandExt;

    command.process_group(0);
    Ok(())
}

#[cfg(windows)]
fn handles() -> impl Iterator<Item = std::os::windows::io::RawHandle> {
    use std::os::windows::io::AsRawHandle;

    let handles = [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ];
    handles.into_iter().filter(|handle| !handle.is_null())
}

/// Windows terminals don't wait for a program with a window, but WSL does. It connects the
/// program with pipes, so it can't be told from a script that reads the output.
#[cfg(windows)]
fn terminal_waits() -> bool {
    handles().next().is_some()
}

/// WSL waits until its pipes are closed, so the new process must not inherit them.
#[cfg(windows)]
#[allow(unsafe_code)]
fn separate(command: &mut Command) -> io::Result<()> {
    use std::os::windows::io::RawHandle;
    use std::os::windows::process::CommandExt;

    const DETACHED_PROCESS: u32 = 0x8;
    const HANDLE_FLAG_INHERIT: u32 = 0x1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(handle: RawHandle, mask: u32, flags: u32) -> i32;
    }

    for handle in handles() {
        // SAFETY: these are this process's own standard handles, which stay open.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    command.creation_flags(DETACHED_PROCESS);
    Ok(())
}
