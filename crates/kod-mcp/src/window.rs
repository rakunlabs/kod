//! How `kod mcp` finds a window and talks to it: over a port that only this computer can reach,
//! with a token from a file that only the user can read.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use kod_core::session::{create_private, write_private};
use kod_core::wsl;
use kod_rpc::{read_message, write_message};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How long the window may take for an answer.
const PATIENCE: Duration = Duration::from_secs(60);
/// A program that connects has to show the token within this time.
const GREETING: Duration = Duration::from_secs(5);

/// What a tool found or did, or why it could not.
pub type Answer = Result<String, String>;

/// Something that an agent wants from the window.
pub struct Call {
    /// The name of the agent's program.
    pub agent: String,
    pub tool: String,
    pub arguments: Value,
    pub reply: Reply,
}

/// Where the answer goes. The agent gets an error if this is dropped without one.
pub struct Reply(Option<Sender<Answer>>);

impl Reply {
    pub fn new() -> (Self, Receiver<Answer>) {
        let (sender, answer) = channel();
        (Self(Some(sender)), answer)
    }

    pub fn send(mut self, answer: Answer) {
        if let Some(sender) = self.0.take() {
            sender.send(answer).ok();
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let reason = "kod gave up on this, such as because a language server stopped";
            sender.send(Err(reason.into())).ok();
        }
    }
}

/// What the file of a window says.
#[derive(Deserialize, Serialize)]
struct Address {
    port: u16,
    token: String,
    /// The open folder.
    root: Option<String>,
    /// It shows files of somebody else, which are not on this computer.
    #[serde(default)]
    room: bool,
}

/// Takes calls until it is dropped.
pub struct Door {
    port: u16,
    token: String,
    dir: PathBuf,
    name: String,
    closed: Arc<AtomicBool>,
}

impl Door {
    /// `dir` is where windows leave their addresses. `on_call` runs on other threads.
    pub fn open(dir: PathBuf, on_call: impl Fn(Call) + Clone + Send + 'static) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        let mut token = String::new();
        for byte in bytes {
            write!(token, "{byte:02x}").ok();
        }
        let closed = Arc::new(AtomicBool::new(false));
        let (own, over) = (token.clone(), Arc::clone(&closed));
        thread::spawn(move || {
            for stream in listener.incoming() {
                if over.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (token, on_call) = (own.clone(), on_call.clone());
                thread::spawn(move || answer(&stream, &token, &on_call));
            }
        });
        Ok(Self {
            port,
            token,
            dir,
            name: format!("{}-{port}.json", std::process::id()),
            closed,
        })
    }

    /// Tells agents where the window is, and which folder it has open.
    /// `room` is for a window that shows the files of somebody else.
    pub fn announce(&self, root: Option<&Path>, room: bool) -> io::Result<()> {
        let address = Address {
            port: self.port,
            token: self.token.clone(),
            root: root.map(|root| root.to_string_lossy().into_owned()),
            room,
        };
        create_private(&self.dir)?;
        let bytes = serde_json::to_vec(&address)?;
        write_private(&self.dir, &self.name, &bytes, false)
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        fs::remove_file(self.dir.join(&self.name)).ok();
        self.closed.store(true, Ordering::Relaxed);
        // It only looks when somebody comes.
        TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).ok();
    }
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

fn answer(stream: &TcpStream, token: &str, on_call: &impl Fn(Call)) -> Option<()> {
    stream.set_read_timeout(Some(GREETING)).ok()?;
    let mut input = BufReader::new(stream);
    let mut line = Vec::new();
    let limit = token.len() as u64 + 1;
    input
        .by_ref()
        .take(limit)
        .read_until(b'\n', &mut line)
        .ok()?;
    if !same(line.strip_suffix(b"\n")?, token.as_bytes()) {
        return None;
    }
    let message = read_message(&mut input).ok()??;
    let (reply, found) = Reply::new();
    on_call(Call {
        agent: message["agent"].as_str()?.to_owned(),
        tool: message["tool"].as_str()?.to_owned(),
        arguments: message["arguments"].clone(),
        reply,
    });
    let found = found.recv_timeout(PATIENCE);
    let found = found.unwrap_or_else(|_| Err("kod took too long to answer".into()));
    let message = match found {
        Ok(text) => json!({ "text": text }),
        Err(error) => json!({ "error": error }),
    };
    let mut output = stream;
    write_message(&mut output, &message).ok()?;
    stream.shutdown(Shutdown::Write).ok()
}

/// A path as text that can be compared, as Windows has several ways to write one.
fn key(path: &Path) -> String {
    let text = match wsl::linux_path(path) {
        Some((distro, path)) => format!("{}:{path}", distro.to_lowercase()),
        None if cfg!(windows) => path.to_string_lossy().replace('\\', "/").to_lowercase(),
        None => path.to_string_lossy().into_owned(),
    };
    text.trim_end_matches('/').to_owned()
}

fn contains(root: &Path, folder: &Path) -> bool {
    let (root, folder) = (key(root), key(folder));
    let rest = folder.strip_prefix(&root);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Connects to the window that has `folder` open, or a folder that it is in. Without one, it is the
/// window that is in a room of somebody else, as those files are in no folder here.
fn connect(dir: &Path, folder: &Path) -> Result<(TcpStream, String), String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let bytes = fs::read(&path).unwrap_or_default();
        let Ok(address) = serde_json::from_slice::<Address>(&bytes) else {
            continue;
        };
        let time = entry.metadata().and_then(|meta| meta.modified()).ok();
        let order = match address.root.as_deref().map(Path::new) {
            Some(root) if contains(root, folder) => (true, key(root).len(), time),
            _ if address.room => (false, 0, time),
            _ => continue,
        };
        found.push((order, path, address));
    }
    // The innermost folder, and the window that came last.
    found.sort_by_key(|(order, ..)| std::cmp::Reverse(*order));
    for (_, path, address) in found {
        match TcpStream::connect((Ipv4Addr::LOCALHOST, address.port)) {
            Ok(stream) => return Ok((stream, address.token)),
            // The window is gone and could not delete its file.
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                fs::remove_file(path).ok();
            }
            Err(_) => {}
        }
    }
    Err(format!(
        "No kod window that agents may use has {} open. Ask the user to open the folder in kod, \
         and to turn on Agents in its settings.",
        folder.display()
    ))
}

/// Asks a window to run a tool.
pub fn call(dir: &Path, folder: &Path, agent: &str, tool: &str, arguments: &Value) -> Answer {
    let (stream, token) = connect(dir, folder)?;
    let ask = || -> io::Result<Option<Value>> {
        stream.set_read_timeout(Some(PATIENCE + GREETING))?;
        let mut output = &stream;
        output.write_all(format!("{token}\n").as_bytes())?;
        let message = json!({ "agent": agent, "tool": tool, "arguments": arguments });
        write_message(&mut output, &message)?;
        read_message(&mut BufReader::new(&stream))
    };
    let answer = ask().map_err(|e| format!("Could not talk to kod: {e}"))?;
    let answer = answer.ok_or("kod was closed before it could answer")?;
    match answer["text"].as_str() {
        Some(text) => Ok(text.to_owned()),
        None => Err(answer["error"].as_str().unwrap_or("unknown error").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn door(dir: &Path, name: &'static str) -> Door {
        let open = Door::open(dir.to_owned(), move |call: Call| {
            let answer = format!("{name} {} {} {}", call.agent, call.tool, call.arguments);
            match call.tool.as_str() {
                "drop" => drop(call.reply),
                _ => call.reply.send(Ok(answer)),
            }
        });
        open.unwrap()
    }

    #[test]
    fn calls_reach_the_window_of_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let ask = |folder: &str, tool| call(dir.path(), Path::new(folder), "me", tool, &json!(1));
        assert!(ask("/a", "t").is_err());
        let (outer, inner) = (door(dir.path(), "outer"), door(dir.path(), "inner"));
        outer.announce(Some(Path::new("/a")), false).unwrap();
        inner.announce(Some(Path::new("/a/b")), false).unwrap();
        assert_eq!(ask("/a", "t").unwrap(), "outer me t 1");
        assert_eq!(ask("/a/bc", "t").unwrap(), "outer me t 1");
        assert_eq!(ask("/a/b/c", "t").unwrap(), "inner me t 1");
        assert!(ask("/ab", "t").is_err());
        assert!(ask("/a", "drop").unwrap_err().contains("gave up"));
        let room = door(dir.path(), "room");
        room.announce(None, true).unwrap();
        assert_eq!(ask("/x", "t").unwrap(), "room me t 1");
        assert_eq!(ask("/a/b", "t").unwrap(), "inner me t 1");
        drop(inner);
        assert_eq!(ask("/a/b/c", "t").unwrap(), "outer me t 1");
    }

    #[test]
    fn the_token_is_needed() {
        let dir = tempfile::tempdir().unwrap();
        let door = door(dir.path(), "x");
        for token in ["", "GET / HTTP/1.1", &"0".repeat(64), &"0".repeat(200)] {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, door.port)).unwrap();
            stream.write_all(format!("{token}\n").as_bytes()).ok();
            write_message(&mut stream, &json!({ "agent": "a", "tool": "t" })).ok();
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).ok();
            assert!(answer.is_empty(), "{token}");
        }
    }

    #[test]
    fn folders_in_wsl_can_be_written_in_two_ways() {
        let root = Path::new(r"\\wsl.localhost\Ubuntu\home\ray");
        assert!(contains(root, Path::new(r"\\wsl$\Ubuntu\home\ray\a")));
        assert!(!contains(root, Path::new(r"\\wsl$\Ubuntu\home\rays")));
        assert!(!contains(root, Path::new(r"\\wsl$\Debian\home\ray")));
    }
}
