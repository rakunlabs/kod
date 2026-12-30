//! The Model Context Protocol over standard input and output: a JSON message in each line.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Mutex;
use std::thread;

use serde_json::{Value, json};

use crate::{tools, window};

/// The versions of the protocol that work, with the newest first.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "\
These tools use the kod editor that the user has open. They see text that is not saved yet, and the \
language servers that already run there. Prefer them over editing files on disk, so that the user \
sees each change and can undo it. Edits are not saved until you call save_files. Other people and \
agents can work in the same files, so read a part again if an edit does not fit. The user \
may watch you work or ask what something does: then use highlight, select_text and find_in_file to \
show the places that you talk about, and zoom, show_files and run_command to arrange the window. If \
you start other agents, tell each to pass a name of its own in \"as\", so that the user can tell \
them apart. If open_files says that this is a room, the files are on the computer of somebody else: \
only these tools reach them, and what you write is seen by all in the room. Paths are relative \
to the folder that is open in kod. Lines are counted from 1.";

/// Answers an agent until `input` ends. `dir` is where windows leave their addresses, and `folder`
/// is where the agent works.
pub fn serve(
    input: impl BufRead,
    output: impl Write + Send,
    dir: &Path,
    folder: &Path,
) -> io::Result<()> {
    let output = Mutex::new(output);
    let send = |message: Value| {
        let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
        // There is nobody left to tell if this fails.
        writeln!(output, "{message}")
            .and_then(|()| output.flush())
            .ok();
    };
    let mut agent = String::from("Agent");
    thread::scope(|scope| {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                send(failure(&Value::Null, -32700, "this is not JSON"));
                continue;
            };
            let (id, params) = (message["id"].clone(), message["params"].clone());
            // Notifications need no answer, and nothing was asked of the agent.
            let (Some(method), false) = (message["method"].as_str(), id.is_null()) else {
                continue;
            };
            let result = match method {
                "initialize" => {
                    if let Some(name) = params["clientInfo"]["name"].as_str() {
                        agent = name.chars().take(40).collect();
                    }
                    initialize(&params)
                }
                "ping" => json!({}),
                "tools/list" => json!({ "tools": tools::all() }),
                "tools/call" => {
                    let agent = agent.clone();
                    // Some take a while, and an agent can ask for several at once.
                    scope.spawn(move || {
                        let name = params["name"].as_str().unwrap_or_default();
                        let answer = window::call(dir, folder, &agent, name, &params["arguments"]);
                        let failed = answer.is_err();
                        let text = answer.unwrap_or_else(|error| error);
                        send(success(
                            &id,
                            json!({
                                "content": [{ "type": "text", "text": text }],
                                "isError": failed,
                            }),
                        ));
                    });
                    continue;
                }
                _ => {
                    send(failure(&id, -32601, "there is no such method"));
                    continue;
                }
            };
            send(success(&id, result));
        }
        Ok(())
    })
}

fn initialize(params: &Value) -> Value {
    let wanted = params["protocolVersion"].as_str();
    let version = VERSIONS.into_iter().find(|own| Some(*own) == wanted);
    json!({
        "protocolVersion": version.unwrap_or(VERSIONS[0]),
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "kod", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

fn success(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn failure(id: &Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Call, Door};

    #[test]
    fn answers_an_agent() {
        let dir = tempfile::tempdir().unwrap();
        let door = Door::open(dir.path().to_owned(), |call: Call| {
            call.reply
                .send(Ok(format!("{}: {}", call.agent, call.tool)));
        });
        let door = door.unwrap();
        door.announce(Some(Path::new("/a")), false).unwrap();
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"bot"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "",
            "nonsense",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":"x","method":"tools/call","params":{"name":"open_files"}}"#,
        ];
        let input = input.join("\n");
        let mut output = Vec::new();
        serve(input.as_bytes(), &mut output, dir.path(), Path::new("/a/b")).unwrap();
        let output = String::from_utf8(output).unwrap();
        let answers = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap());
        let answers: Vec<Value> = answers.collect();
        assert_eq!(answers.len(), 5);
        assert_eq!(answers[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(answers[1]["error"]["code"], -32700);
        assert!(!answers[2]["result"]["tools"].as_array().unwrap().is_empty());
        assert_eq!(answers[3]["error"]["code"], -32601);
        assert_eq!(answers[4]["id"], "x");
        let result = &answers[4]["result"];
        assert_eq!(result["content"][0]["text"], "bot: open_files");
        assert_eq!(result["isError"], false);
    }
}
