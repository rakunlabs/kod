//! A shell and what it prints. Its output waits here until the window reads it.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread;
use std::{env, io};

use kod_core::wsl;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

const CHUNK: usize = 64 * 1024;
/// A program that prints faster than the window reads has to wait after this many.
const CHUNKS: usize = 8;

pub enum Event {
    /// There is something to read.
    Output,
    Ended,
}

pub struct Pty {
    /// `None` only while it closes.
    master: Option<Box<dyn MasterPty + Send>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    input: Sender<Vec<u8>>,
    output: Receiver<Vec<u8>>,
    /// Whether the window knows that there is output.
    told: Arc<AtomicBool>,
    pub ended: bool,
}

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// The one of the crate sends a line end when it is dropped, which would run a command that was
/// only half typed.
#[cfg(unix)]
fn writer(master: &dyn MasterPty) -> io::Result<Box<dyn Write + Send>> {
    use rustix::termios::{InputModes, OptionalActions, tcgetattr, tcsetattr};

    let fd = master.as_raw_fd().ok_or(io::ErrorKind::Unsupported)?;
    let fd = filedescriptor::FileDescriptor::dup(&fd).map_err(other)?;
    // Backspace deletes a whole character then, and not only its last byte.
    let mut modes = tcgetattr(&fd)?;
    modes.input_modes |= InputModes::IUTF8;
    tcsetattr(&fd, OptionalActions::Now, &modes)?;
    Ok(Box::new(fd))
}

#[cfg(windows)]
fn writer(master: &dyn MasterPty) -> io::Result<Box<dyn Write + Send>> {
    master.take_writer().map_err(other)
}

fn shell() -> CommandBuilder {
    if cfg!(windows) {
        CommandBuilder::new("powershell.exe")
    } else if cfg!(target_os = "macos") {
        // This makes it a login shell, which sets the PATH there.
        CommandBuilder::new_default_prog()
    } else {
        let shell = env::var_os("SHELL").filter(|shell| !shell.is_empty());
        CommandBuilder::new(shell.unwrap_or_else(|| "/bin/sh".into()))
    }
}

/// The shell to run, and where.
fn command(root: Option<PathBuf>) -> CommandBuilder {
    let inside = root.as_deref().and_then(wsl::linux_path);
    let mut command = if let Some((distro, path)) = inside {
        let mut command = CommandBuilder::new("wsl.exe");
        command.args(["--distribution", distro, "--cd", &path]);
        // Names the variables that go on into WSL.
        let passed = env::var("WSLENV").unwrap_or_default();
        command.env("WSLENV", format!("COLORTERM:TERM_PROGRAM:{passed}"));
        command
    } else {
        let mut command = shell();
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        if let Some(folder) = root.or_else(|| env::var_os(home).map(PathBuf::from)) {
            command.cwd(folder);
        }
        command
    };
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env("TERM_PROGRAM", "kod");
    command
}

impl Pty {
    /// `tell` is called from other threads.
    pub fn start(
        folder: Option<PathBuf>,
        size: PtySize,
        tell: impl Fn(Event) + Clone + Send + 'static,
    ) -> io::Result<Self> {
        let pair = native_pty_system().openpty(size).map_err(other)?;
        let mut writer = writer(&*pair.master)?;
        let mut reader = pair.master.try_clone_reader().map_err(other)?;
        let mut child = pair.slave.spawn_command(command(folder)).map_err(other)?;
        drop(pair.slave);
        let killer = child.clone_killer();

        let (input, inputs) = mpsc::channel::<Vec<u8>>();
        thread::Builder::new()
            .name("kod-terminal-in".into())
            .spawn(move || {
                for bytes in inputs {
                    if writer
                        .write_all(&bytes)
                        .and_then(|()| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })?;

        let (outputs, output): (SyncSender<Vec<u8>>, _) = mpsc::sync_channel(CHUNKS);
        let told = Arc::new(AtomicBool::new(false));
        let (told_too, tell_too) = (Arc::clone(&told), tell.clone());
        thread::Builder::new()
            .name("kod-terminal-out".into())
            .spawn(move || {
                let mut buffer = vec![0; CHUNK];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => {
                            // Windows can only close it while someone reads the rest, so this
                            // goes on when nobody wants it anymore.
                            if outputs.send(buffer[..count].to_vec()).is_ok()
                                && !told_too.swap(true, Ordering::AcqRel)
                            {
                                tell_too(Event::Output);
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })?;

        // Something that runs in the background can keep the terminal open after the shell.
        thread::Builder::new()
            .name("kod-terminal-end".into())
            .spawn(move || {
                child.wait().ok();
                tell(Event::Ended);
            })?;

        Ok(Self {
            master: Some(pair.master),
            killer,
            input,
            output,
            told,
            ended: false,
        })
    }

    pub fn sender(&self) -> Sender<Vec<u8>> {
        self.input.clone()
    }

    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            self.input.send(bytes).ok();
        }
    }

    /// Has to be called before reading, so that later output is announced again.
    pub fn listen(&self) {
        self.told.store(false, Ordering::Release);
    }

    pub fn read(&self) -> Option<Vec<u8>> {
        self.output.try_recv().ok()
    }

    pub fn resize(&self, size: PtySize) {
        if let Some(master) = &self.master {
            master.resize(size).ok();
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if !self.ended {
            self.killer.kill().ok();
        }
        // This can take a moment on Windows.
        let master = self.master.take();
        thread::Builder::new()
            .name("kod-terminal-close".into())
            .spawn(move || drop(master))
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::terminal::Size;
    use crate::terminal::screen::Screen;

    #[test]
    fn runs_a_shell_until_it_ends() {
        let size = Size {
            columns: 80,
            lines: 24,
            cell: [8.0, 16.0],
            pixels: [8, 16],
        };
        let folder = tempfile::tempdir().unwrap();
        let (sender, events) = mpsc::channel();
        let tell = move |event| {
            sender.send(event).ok();
        };
        let pty = Pty::start(Some(folder.path().into()), size.window(), tell).unwrap();
        let mut screen = Screen::new(size, pty.sender()).unwrap();
        let start = Instant::now();
        let mut typed = false;
        let mut ended = false;
        // The shell shows what is typed too, so the text to find is not in it.
        while !(ended && screen.text().contains("four-two")) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "{}",
                screen.text()
            );
            if let Ok(event) = events.recv_timeout(Duration::from_millis(50)) {
                ended |= matches!(event, Event::Ended);
            }
            pty.listen();
            while let Some(bytes) = pty.read() {
                screen.write(&bytes);
            }
            if !typed && !screen.text().trim().is_empty() {
                typed = true;
                pty.write(if cfg!(windows) {
                    "'four' + '-two'; exit\r"
                } else {
                    "printf '%s-%s\\n' four two; exit\r"
                });
            }
        }
    }
}
