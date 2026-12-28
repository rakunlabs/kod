//! Runs a server and talks to it.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::Paths;
use crate::types::{Capabilities, Diagnostic, diagnostics};

pub type RequestId = i64;

const INITIALIZE: RequestId = 0;
/// How long a server may take to exit when asked to.
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
/// Servers put the reason they stopped at the end of their log.
const LOG_BYTES: usize = 2000;

/// The server to run.
#[derive(Clone, Debug)]
pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
    /// The project's directory.
    pub root: PathBuf,
    /// The server's settings, by section.
    pub settings: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Ready(Capabilities),
    Diagnostics {
        path: PathBuf,
        items: Vec<Diagnostic>,
    },
    /// The answer to [`Client::request`].
    Response {
        id: RequestId,
        result: Result<Value, String>,
    },
    /// The server wants to change files. This is what [`crate::workspace_edit`] reads.
    Edit(Value),
    /// The server could not start or stopped by itself. Nothing follows.
    Stopped {
        reason: String,
    },
}

/// Dropping the client stops the server.
pub struct Client {
    outbox: Arc<Mutex<Outbox>>,
    next_id: RequestId,
}

struct Outbox {
    /// Messages wait here until the server is ready.
    waiting: Option<Vec<Value>>,
    writer: Sender<Value>,
}

impl Outbox {
    fn send(&mut self, message: Value) {
        match &mut self.waiting {
            Some(waiting) => waiting.push(message),
            // The reader reports a server that is gone.
            None => drop(self.writer.send(message)),
        }
    }
}

fn lock(outbox: &Mutex<Outbox>) -> std::sync::MutexGuard<'_, Outbox> {
    outbox.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Client {
    /// Starts the server and returns at once. `on_event` runs on another thread.
    pub fn start(launch: Launch, on_event: impl Fn(Event) + Send + 'static) -> Self {
        let paths = Paths::for_root(&launch.root);
        let (writer, messages) = channel();
        let outbox = Arc::new(Mutex::new(Outbox {
            waiting: Some(Vec::new()),
            writer,
        }));
        lock(&outbox).writer.send(initialize(&launch, &paths)).ok();
        let shared = Arc::clone(&outbox);
        thread::spawn(move || {
            let reason = match run(&launch, &paths, &shared, messages, &on_event) {
                Ok(reason) => reason,
                Err(e) => e.to_string(),
            };
            on_event(Event::Stopped { reason });
        });
        Self {
            outbox,
            next_id: INITIALIZE + 1,
        }
    }

    pub fn request(&mut self, method: &str, params: Value) -> RequestId {
        let id = self.next_id;
        self.next_id += 1;
        lock(&self.outbox)
            .send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    pub fn notify(&self, method: &str, params: Value) {
        lock(&self.outbox).send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    pub fn cancel(&self, id: RequestId) {
        self.notify("$/cancelRequest", json!({ "id": id }));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let mut outbox = lock(&self.outbox);
        outbox.waiting = None;
        let id = self.next_id;
        outbox
            .writer
            .send(json!({ "jsonrpc": "2.0", "id": id, "method": "shutdown" }))
            .ok();
        outbox
            .writer
            .send(json!({ "jsonrpc": "2.0", "method": "exit" }))
            .ok();
        // Without a sender the writer finishes and closes the server's input.
        outbox.writer = channel().0;
    }
}

/// Runs the server until it stops, and returns why it did.
fn run(
    launch: &Launch,
    paths: &Paths,
    outbox: &Arc<Mutex<Outbox>>,
    messages: Receiver<Value>,
    on_event: &impl Fn(Event),
) -> io::Result<String> {
    let mut child = command(launch, paths)?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("could not run {}: {e}", launch.command)))?;
    let (Some(mut input), Some(output), Some(errors)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(io::Error::other("the server has no pipes"));
    };
    thread::spawn(move || {
        for message in messages {
            if write_message(&mut input, &message).is_err() {
                break;
            }
        }
    });
    let log = thread::spawn(move || tail(errors));

    let mut output = BufReader::new(output);
    let result = loop {
        match read_message(&mut output) {
            Ok(Some(message)) => receive(message, launch, paths, outbox, on_event),
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    let status = wait(&mut child)?;
    result?;
    let log = log.join().unwrap_or_default();
    let last = log.lines().rev().find(|line| !line.trim().is_empty());
    Ok(match last {
        Some(line) => format!("{status}: {}", line.trim()),
        None => status.to_string(),
    })
}

fn wait(child: &mut Child) -> io::Result<std::process::ExitStatus> {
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

fn tail(mut errors: impl Read) -> String {
    let mut log = Vec::new();
    let mut buffer = [0; 4096];
    while let Ok(count @ 1..) = errors.read(&mut buffer) {
        log.extend_from_slice(&buffer[..count]);
        let extra = log.len().saturating_sub(LOG_BYTES);
        log.drain(..extra);
    }
    String::from_utf8_lossy(&log).into_owned()
}

fn command(launch: &Launch, paths: &Paths) -> io::Result<Command> {
    let mut command = match paths {
        Paths::Local => {
            // Also finds the `.cmd` files that npm installs on Windows.
            let program = which::which(&launch.command).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{} is not installed", launch.command),
                )
            })?;
            let mut command = Command::new(program);
            command.args(&launch.args).current_dir(&launch.root);
            command
        }
        Paths::Wsl { distro } => {
            let mut command = Command::new("wsl.exe");
            command.args([
                "--distribution",
                distro,
                "--cd",
                &paths.to_server(&launch.root),
                "--exec",
            ]);
            // An interactive login shell has the PATH that the user's terminal has.
            command.args(["/bin/sh", "-c", r#"exec "${SHELL:-/bin/sh}" -lic "$0""#]);
            command.arg(shell_line(launch));
            command
        }
    };
    hide_console(&mut command);
    Ok(command)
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

fn initialize(launch: &Launch, paths: &Paths) -> Value {
    let uri = paths.to_uri(&launch.root);
    let name = launch
        .root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    // Servers exit when this process is gone. One inside WSL would not find it.
    let process = (*paths == Paths::Local).then(std::process::id);
    json!({ "jsonrpc": "2.0", "id": INITIALIZE, "method": "initialize", "params": {
        "processId": process,
        "clientInfo": { "name": "kod", "version": env!("CARGO_PKG_VERSION") },
        "rootUri": uri,
        "workspaceFolders": [{ "uri": uri, "name": name }],
        "capabilities": {
            "general": { "positionEncodings": ["utf-8", "utf-16"] },
            "workspace": {
                "configuration": true,
                "workspaceFolders": true,
                "applyEdit": true,
                "workspaceEdit": { "documentChanges": true },
            },
            "textDocument": {
                "synchronization": { "didSave": true },
                "publishDiagnostics": {},
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                "definition": { "linkSupport": true },
                "references": {},
                "rename": {},
                "formatting": {},
                "codeAction": {
                    "isPreferredSupport": true,
                    "disabledSupport": true,
                    "codeActionLiteralSupport": {
                        "codeActionKind": { "valueSet": ["", "quickfix", "refactor", "source"] },
                    },
                },
                "signatureHelp": {
                    "signatureInformation": {
                        "documentationFormat": ["markdown", "plaintext"],
                        "parameterInformation": { "labelOffsetSupport": true },
                        "activeParameterSupport": true,
                    },
                },
                "completion": {
                    "completionItem": {
                        "snippetSupport": true,
                        "documentationFormat": ["markdown", "plaintext"],
                        "insertTextModeSupport": { "valueSet": [1, 2] },
                        "resolveSupport": {
                            "properties": ["documentation", "detail", "additionalTextEdits"],
                        },
                        "insertReplaceSupport": true,
                        "labelDetailsSupport": true,
                    },
                    "completionList": {
                        "itemDefaults": ["editRange", "insertTextFormat", "insertTextMode", "data"],
                    },
                },
            },
        },
    }})
}

/// The settings of a section such as `a.b`, or all of them without one.
fn section(settings: &Value, name: Option<&str>) -> Value {
    let parts = name.into_iter().flat_map(|name| name.split('.'));
    parts
        .fold(settings, |settings, part| &settings[part])
        .clone()
}

fn receive(
    message: Value,
    launch: &Launch,
    paths: &Paths,
    outbox: &Mutex<Outbox>,
    on_event: &impl Fn(Event),
) {
    let id = &message["id"];
    match message["method"].as_str() {
        Some("textDocument/publishDiagnostics") => {
            let params = &message["params"];
            if let Some(path) = params["uri"].as_str().and_then(|uri| paths.from_uri(uri)) {
                on_event(Event::Diagnostics {
                    path,
                    items: diagnostics(params),
                });
            }
        }
        // A request from the server.
        Some(method) if !id.is_null() => {
            let answer = match method {
                "workspace/configuration" => {
                    let items = message["params"]["items"].as_array().into_iter().flatten();
                    let found =
                        items.map(|item| section(&launch.settings, item["section"].as_str()));
                    json!({ "result": found.collect::<Vec<_>>() })
                }
                "workspace/applyEdit" => {
                    on_event(Event::Edit(message["params"]["edit"].clone()));
                    json!({ "result": { "applied": true } })
                }
                "client/registerCapability"
                | "client/unregisterCapability"
                | "window/workDoneProgress/create" => {
                    json!({ "result": null })
                }
                _ => json!({ "error": { "code": -32601, "message": "not supported" } }),
            };
            let mut answer = answer;
            answer["jsonrpc"] = "2.0".into();
            answer["id"] = id.clone();
            lock(outbox).writer.send(answer).ok();
        }
        Some(_) => {}
        None => {
            let Some(id) = id.as_i64() else { return };
            let result = match &message["error"] {
                Value::Null => Ok(message["result"].clone()),
                error => Err(error["message"]
                    .as_str()
                    .unwrap_or("unknown error")
                    .to_owned()),
            };
            if id != INITIALIZE {
                return on_event(Event::Response { id, result });
            }
            // A server that cannot initialize exits by itself or says nothing more.
            let Ok(result) = result else { return };
            on_event(Event::Ready(Capabilities::parse(&result)));
            let mut outbox = lock(outbox);
            outbox
                .writer
                .send(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }))
                .ok();
            for message in outbox.waiting.take().unwrap_or_default() {
                outbox.writer.send(message).ok();
            }
        }
    }
}

fn write_message(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = message.to_string();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    output.flush()
}

/// `None` at the end of the input.
fn read_message(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        match (length, text) {
            (Some(length), "") => {
                let mut body = Vec::new();
                input.take(length).read_to_end(&mut body)?;
                return serde_json::from_slice(&body)
                    .map(Some)
                    .map_err(io::Error::from);
            }
            // Anything else before a header was printed by the user's shell.
            _ => {
                if let Some((_, value)) = text.split_once("Content-Length:") {
                    length = value.trim().parse().ok();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_after_noise() {
        let mut bytes = b"Welcome!\n\n".to_vec();
        write_message(&mut bytes, &json!({ "a": "ğ" })).unwrap();
        write_message(&mut bytes, &json!(2)).unwrap();
        let mut input = bytes.as_slice();
        assert_eq!(read_message(&mut input).unwrap(), Some(json!({ "a": "ğ" })));
        assert_eq!(read_message(&mut input).unwrap(), Some(json!(2)));
        assert_eq!(read_message(&mut input).unwrap(), None);
    }

    #[test]
    fn finds_settings_by_section() {
        let settings = json!({ "a": { "b": 1 } });
        assert_eq!(section(&settings, Some("a.b")), json!(1));
        assert_eq!(section(&settings, Some("x.y")), Value::Null);
        assert_eq!(section(&settings, None), settings);
    }

    #[test]
    fn quotes_arguments_for_the_shell() {
        let launch = Launch {
            command: "a b".into(),
            args: vec!["it's".into()],
            root: PathBuf::new(),
            settings: Value::Null,
        };
        assert_eq!(shell_line(&launch), r"exec 'a b' 'it'\''s'");
    }

    #[test]
    fn reports_a_server_that_is_not_installed() {
        let (sender, events) = channel();
        let launch = Launch {
            command: "kod-no-such-server".into(),
            args: vec![],
            root: std::env::temp_dir(),
            settings: Value::Null,
        };
        let _client = Client::start(launch, move |event| drop(sender.send(event)));
        let event = events.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            event,
            Event::Stopped {
                reason: "kod-no-such-server is not installed".into()
            }
        );
    }
}
