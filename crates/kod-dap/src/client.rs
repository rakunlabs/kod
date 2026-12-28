//! Runs a debugger and talks to it.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::process::Child;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use kod_rpc::{Paths, read_message, tail, wait, write_message};
use serde_json::{Value, json};

pub type RequestId = i64;

/// Lines that a debugger may print before the one with its address.
const MAX_GREETING: usize = 50;

/// Connects its input and output to an address, from inside WSL.
const RELAY: &str = r#"exec 3<>"/dev/tcp/$0/$1" && { cat <&0 >&3 & exec cat <&3; }"#;

/// The debugger to run.
#[derive(Clone, Debug)]
pub struct Launch {
    pub program: kod_rpc::Launch,
    /// It prints an address to connect to, instead of using its input and output.
    pub listens: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Something happened, such as `stopped`.
    Happened { name: String, body: Value },
    /// The answer to [`Client::request`].
    Response {
        id: RequestId,
        result: Result<Value, String>,
    },
    /// The debugger could not start, or stopped. Nothing follows.
    Ended { reason: String },
}

/// Dropping the client stops the debugger.
pub struct Client {
    writer: Option<Sender<Value>>,
    next_id: Arc<AtomicI64>,
}

impl Client {
    /// Starts the debugger and returns at once. `on_event` runs on other threads.
    pub fn start(launch: Launch, on_event: impl Fn(Event) + Send + 'static) -> Self {
        let (writer, messages) = channel();
        let next_id = Arc::new(AtomicI64::new(1));
        let (answers, ids) = (writer.clone(), Arc::clone(&next_id));
        thread::spawn(move || {
            let reason = match run(&launch, messages, answers, &ids, &on_event) {
                Ok(reason) => reason,
                Err(e) => e.to_string(),
            };
            on_event(Event::Ended { reason });
        });
        Self {
            writer: Some(writer),
            next_id,
        }
    }

    pub fn request(&self, command: &str, arguments: Value) -> RequestId {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if let Some(writer) = &self.writer {
            // The reader reports a debugger that is gone.
            writer
                .send(json!({
                    "seq": id,
                    "type": "request",
                    "command": command,
                    "arguments": arguments,
                }))
                .ok();
        }
        id
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.request("disconnect", json!({ "terminateDebuggee": true }));
        if let Some(writer) = self.writer.take() {
            writer.send(Value::Null).ok();
        }
    }
}

/// Runs the debugger until it stops, and returns why it did.
fn run(
    launch: &Launch,
    messages: Receiver<Value>,
    answers: Sender<Value>,
    ids: &AtomicI64,
    on_event: &impl Fn(Event),
) -> io::Result<String> {
    let mut child = launch.program.start()?;
    let (Some(input), Some(output), Some(errors)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(io::Error::other("the debugger has no pipes"));
    };
    let log = thread::spawn(move || tail(errors));
    let mut output = BufReader::new(output);

    let child = Arc::new(Mutex::new(child));
    let read = if launch.listens {
        let address = find_address(&mut output);
        // What it still prints would fill the pipe.
        thread::spawn(move || tail(output));
        match address {
            // Debuggers there refuse a connection from Windows, as it has no Linux user.
            Ok(address) if Paths::for_root(&launch.program.root) != Paths::Local => {
                let (host, port) = address.rsplit_once(':').unwrap_or_default();
                let mut relay = kod_rpc::Launch {
                    command: "bash".into(),
                    args: ["-c", RELAY, host, port].map(str::to_owned).into(),
                    root: launch.program.root.clone(),
                }
                .start()?;
                let (Some(input), Some(output)) = (relay.stdin.take(), relay.stdout.take()) else {
                    return Err(io::Error::other("the connection has no pipes"));
                };
                write(input, messages, Arc::clone(&child), || {});
                let result = read(BufReader::new(output), &answers, ids, on_event);
                relay.kill().ok();
                relay.wait().ok();
                result
            }
            Ok(address) => {
                let stream = TcpStream::connect(address)?;
                let writer = stream.try_clone()?;
                let end = stream.try_clone()?;
                write(writer, messages, Arc::clone(&child), move || {
                    end.shutdown(Shutdown::Write).ok();
                });
                read(BufReader::new(stream), &answers, ids, on_event)
            }
            // The log says why it didn't listen.
            Err(_) => Ok(()),
        }
    } else {
        write(input, messages, Arc::clone(&child), || {});
        read(output, &answers, ids, on_event)
    };
    let status = wait(&mut child.lock().unwrap_or_else(PoisonError::into_inner))?;
    read?;
    let log = log.join().unwrap_or_default();
    let last = log.lines().rev().find(|line| !line.trim().is_empty());
    Ok(match last {
        Some(line) => line.trim().to_owned(),
        None => status.to_string(),
    })
}

/// Sends messages until a null one, which ends the debugger.
fn write(
    mut output: impl Write + Send + 'static,
    messages: Receiver<Value>,
    child: Arc<Mutex<Child>>,
    close: impl FnOnce() + Send + 'static,
) {
    thread::spawn(move || {
        for message in messages {
            if message.is_null() {
                drop(output);
                close();
                let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
                wait(&mut child).ok();
                return;
            }
            if write_message(&mut output, &message).is_err() {
                return;
            }
        }
    });
}

fn read(
    mut input: BufReader<impl Read>,
    answers: &Sender<Value>,
    ids: &AtomicI64,
    on_event: &impl Fn(Event),
) -> io::Result<()> {
    loop {
        let message = match read_message(&mut input) {
            Ok(Some(message)) => message,
            Ok(None) => return Ok(()),
            // How a connection ends when the other side is gone.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => return Ok(()),
            Err(e) => return Err(e),
        };
        match message["type"].as_str() {
            Some("event") => on_event(Event::Happened {
                name: message["event"].as_str().unwrap_or_default().to_owned(),
                body: message["body"].clone(),
            }),
            Some("response") => {
                let Some(id) = message["request_seq"].as_i64() else {
                    continue;
                };
                let result = if message["success"] == true {
                    Ok(message["body"].clone())
                } else {
                    Err(failure(&message))
                };
                on_event(Event::Response { id, result });
            }
            Some("request") => {
                let answer = json!({
                    "seq": ids.fetch_add(1, Ordering::Relaxed),
                    "type": "response",
                    "request_seq": message["seq"],
                    "command": message["command"],
                    "success": false,
                    "message": "not supported",
                });
                answers.send(answer).ok();
            }
            _ => {}
        }
    }
}

/// Why a request failed, with the values filled in: `{e}` stands for `variables.e`.
fn failure(message: &Value) -> String {
    let error = &message["body"]["error"];
    let Some(format) = error["format"].as_str() else {
        let short = message["message"].as_str();
        return short.unwrap_or("unknown error").to_owned();
    };
    let mut text = format.to_owned();
    for (name, value) in error["variables"].as_object().into_iter().flatten() {
        text = text.replace(&format!("{{{name}}}"), value.as_str().unwrap_or_default());
    }
    text
}

/// Reads up to a line that ends in an address, such as `listening at: 127.0.0.1:4000`.
fn find_address(output: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    for _ in 0..MAX_GREETING {
        line.clear();
        if output.read_line(&mut line)? == 0 {
            break;
        }
        let last = line.split_whitespace().next_back().unwrap_or_default();
        let port = last.rsplit_once(':').map(|(_, port)| port);
        if port.is_some_and(|port| port.parse::<u16>().is_ok()) {
            return Ok(last.to_owned());
        }
    }
    Err(io::Error::other("the debugger doesn't listen"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_address() {
        let mut output = &b"Hi: there\nDAP server listening at: 127.0.0.1:4711\n"[..];
        assert_eq!(find_address(&mut output).unwrap(), "127.0.0.1:4711");
        assert!(find_address(&mut &b"no\n"[..]).is_err());
    }

    #[test]
    fn says_why_a_request_failed() {
        let long = json!({ "message": "short", "body": { "error": {
            "format": "Failed: {why}", "variables": { "why": "because" },
        }}});
        assert_eq!(failure(&long), "Failed: because");
        assert_eq!(failure(&json!({ "message": "short" })), "short");
    }
}
