//! Runs a server and talks to it.

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::process::{Child, ExitStatus};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use kod_rpc::{Paths, read_message, tail, wait, write_message};

use crate::types::{Capabilities, Diagnostic, diagnostics};

pub type RequestId = i64;

const INITIALIZE: RequestId = 0;
/// The server to run.
#[derive(Clone, Debug)]
pub struct Launch {
    /// Its root is the project's directory.
    pub program: kod_rpc::Launch,
    /// The server's settings, by section.
    pub settings: Value,
}

/// Why a server did not answer a request.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Failure {
    pub message: String,
    /// The server has learned something in the meantime, so the same question can have an answer
    /// now.
    pub outdated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Ready(Capabilities),
    Diagnostics {
        path: PathBuf,
        /// Of the text that they are about, if the server says so.
        version: Option<i64>,
        items: Vec<Diagnostic>,
    },
    /// The answer to [`Client::request`].
    Response {
        id: RequestId,
        result: Result<Value, Failure>,
    },
    /// The server wants to change files. This is what [`crate::workspace_edit`] reads.
    Edit(Value),
    /// The server knows more about the open files now, such as after it has read the project.
    Refresh,
    /// The server could not start or stopped by itself. Nothing follows.
    Stopped {
        reason: String,
    },
}

/// Dropping the client stops the server.
pub struct Client {
    outbox: Arc<Mutex<Outbox>>,
    /// `None` until the server runs.
    child: Shared,
    next_id: RequestId,
}

type Shared = Arc<Mutex<Option<Child>>>;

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
        let paths = Paths::for_root(&launch.program.root);
        let (writer, messages) = channel();
        let outbox = Arc::new(Mutex::new(Outbox {
            waiting: Some(Vec::new()),
            writer,
        }));
        lock(&outbox).writer.send(initialize(&launch, &paths)).ok();
        let shared = Arc::clone(&outbox);
        let child = Shared::default();
        let own = Arc::clone(&child);
        thread::spawn(move || {
            let reason = match run(&launch, &paths, &shared, &own, messages, &on_event) {
                Ok(reason) => reason,
                Err(e) => e.to_string(),
            };
            on_event(Event::Stopped { reason });
        });
        Self {
            outbox,
            child,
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
        // One that hangs doesn't read any of this.
        let child = Arc::clone(&self.child);
        thread::spawn(move || end(&child));
    }
}

fn end(child: &Shared) -> io::Result<Option<ExitStatus>> {
    let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
    child.as_mut().map(wait).transpose()
}

/// Runs the server until it stops, and returns why it did.
fn run(
    launch: &Launch,
    paths: &Paths,
    outbox: &Arc<Mutex<Outbox>>,
    shared: &Shared,
    messages: Receiver<Value>,
    on_event: &impl Fn(Event),
) -> io::Result<String> {
    let mut child = launch.program.start()?;
    let (Some(mut input), Some(output), Some(errors)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(io::Error::other("the server has no pipes"));
    };
    *shared.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);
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
    let status = end(shared)?.unwrap_or_default();
    result?;
    let log = log.join().unwrap_or_default();
    let last = log.lines().rev().find(|line| !line.trim().is_empty());
    Ok(match last {
        Some(line) => format!("{status}: {}", line.trim()),
        None => status.to_string(),
    })
}

fn initialize(launch: &Launch, paths: &Paths) -> Value {
    let uri = paths.to_uri(&launch.program.root);
    let name = launch
        .program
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
                "semanticTokens": { "refreshSupport": true },
                "inlayHint": { "refreshSupport": true },
                "symbol": {},
            },
            "textDocument": {
                "synchronization": { "didSave": true },
                "publishDiagnostics": {},
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                "definition": { "linkSupport": true },
                "typeDefinition": { "linkSupport": true },
                "implementation": { "linkSupport": true },
                "references": {},
                "callHierarchy": {},
                "typeHierarchy": {},
                "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                "rename": {},
                "formatting": {},
                "rangeFormatting": {},
                "documentHighlight": {},
                "inlayHint": {},
                "semanticTokens": {
                    "requests": { "full": true },
                    "formats": ["relative"],
                    "tokenTypes": [
                        "type", "class", "enum", "interface", "struct", "typeParameter",
                        "parameter", "variable", "property", "enumMember", "function", "method",
                        "macro", "decorator",
                    ],
                    "tokenModifiers": [],
                    // The colors of the editor are still there.
                    "augmentsSyntaxTokens": true,
                },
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
                    version: params["version"].as_i64(),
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
                "workspace/semanticTokens/refresh" | "workspace/inlayHint/refresh" => {
                    on_event(Event::Refresh);
                    json!({ "result": null })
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
                error => Err(Failure {
                    message: error["message"]
                        .as_str()
                        .unwrap_or("unknown error")
                        .to_owned(),
                    // The content was modified, or the server cancelled the request.
                    outdated: matches!(error["code"].as_i64(), Some(-32801 | -32802)),
                }),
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn finds_settings_by_section() {
        let settings = json!({ "a": { "b": 1 } });
        assert_eq!(section(&settings, Some("a.b")), json!(1));
        assert_eq!(section(&settings, Some("x.y")), Value::Null);
        assert_eq!(section(&settings, None), settings);
    }

    #[test]
    fn reports_a_server_that_is_not_installed() {
        let (sender, events) = channel();
        let launch = Launch {
            program: kod_rpc::Launch {
                command: "kod-no-such-server".into(),
                args: vec![],
                root: std::env::temp_dir(),
            },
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
