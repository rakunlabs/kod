//! Starts programs where the files they are for are, and stops them.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::Duration;

use crate::Paths;

/// How long a program may take to exit when asked to.
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
/// Programs put the reason they stopped at the end of their log.
const LOG_BYTES: usize = 2000;

/// The program to run.
#[derive(Clone, Debug)]
pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
    /// Where it runs. In WSL, the program runs there too.
    pub root: PathBuf,
}

/// What a program that ended by itself has written.
pub struct Output {
    pub status: ExitStatus,
    pub output: String,
    pub errors: String,
}

impl Output {
    fn new(output: &std::process::Output) -> Self {
        let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
        Self {
            status: output.status,
            output: text(&output.stdout),
            errors: text(&output.stderr),
        }
    }
}

impl Launch {
    /// Starts the program with pipes for its input and output.
    pub fn start(&self) -> io::Result<Child> {
        self.command()?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("could not run {}: {e}", self.command)))
    }

    /// Runs the program until it ends.
    pub fn run(&self) -> io::Result<Output> {
        let output = self.command()?.stdin(Stdio::null()).output()?;
        Ok(Output::new(&output))
    }

    /// Runs the program until it ends, with `input` to read.
    pub fn run_with(&self, input: String) -> io::Result<Output> {
        let mut child = self.start()?;
        let stdin = child.stdin.take();
        // It may write before it has read everything.
        let writer = thread::spawn(move || {
            if let Some(mut stdin) = stdin {
                // One that ends early says why in another way.
                stdin.write_all(input.as_bytes()).ok();
            }
        });
        let output = child.wait_with_output()?;
        writer.join().ok();
        Ok(Output::new(&output))
    }

    fn command(&self) -> io::Result<Command> {
        let paths = &Paths::for_root(&self.root);
        let mut command = match paths {
            Paths::Room { .. } => {
                let reason = "programs don't run in a room of somebody else";
                return Err(io::Error::other(reason));
            }
            Paths::Local => {
                // Also finds the `.cmd` files that npm installs on Windows.
                let own = self.root.join(&self.command);
                // One with a folder in its name is in the project.
                let name = if self.command.contains('/') {
                    own.as_os_str()
                } else {
                    self.command.as_ref()
                };
                let program = which::which(name).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("{} is not installed", self.command),
                    )
                })?;
                let mut command = Command::new(program);
                command.args(&self.args).current_dir(&self.root);
                command
            }
            Paths::Wsl { distro } => {
                let mut command = Command::new("wsl.exe");
                command.args([
                    "--distribution",
                    distro,
                    "--cd",
                    &paths.to_server(&self.root),
                    "--exec",
                ]);
                // An interactive login shell has the PATH that the user's terminal has.
                command.args(["/bin/sh", "-c", r#"exec "${SHELL:-/bin/sh}" -lic "$0""#]);
                command.arg(shell_line(self));
                command
            }
        };
        hide_console(&mut command);
        Ok(command)
    }
}

/// Waits for a program that was asked to exit, and ends it if it takes too long.
pub fn wait(child: &mut Child) -> io::Result<ExitStatus> {
    let step = Duration::from_millis(20);
    for _ in 0..EXIT_TIMEOUT.as_millis() / step.as_millis() {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        thread::sleep(step);
    }
    child.kill()?;
    child.wait()
}

/// Reads to the end, and keeps the last part.
pub fn tail(mut errors: impl Read) -> String {
    let mut log = Vec::new();
    let mut buffer = [0; 4096];
    while let Ok(count @ 1..) = errors.read(&mut buffer) {
        log.extend_from_slice(&buffer[..count]);
        let extra = log.len().saturating_sub(LOG_BYTES);
        log.drain(..extra);
    }
    String::from_utf8_lossy(&log).into_owned()
}

fn shell_line(launch: &Launch) -> String {
    let words = std::iter::once(&launch.command).chain(&launch.args);
    let quoted: Vec<_> = words
        .map(|word| format!("'{}'", word.replace('\'', r"'\''")))
        .collect();
    format!("exec {}", quoted.join(" "))
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_arguments_for_the_shell() {
        let launch = Launch {
            command: "a b".into(),
            args: vec!["it's".into()],
            root: PathBuf::new(),
        };
        assert_eq!(shell_line(&launch), r"exec 'a b' 'it'\''s'");
    }
}
