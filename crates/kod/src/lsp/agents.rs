//! What agents ask language servers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use kod_core::file;
use kod_lsp::{Capabilities, Encoding, Location, Severity};
use kod_mcp::Reply;
use serde_json::{Value, json};

use super::changes::Revisions;
use super::places::What;
use super::{Purpose, ServerId, State, is_word_char};
use crate::agents::{Job, Outcome};
use crate::app::{App, Doc, DocId};

/// How long to wait for the problems of a new text. Not every server says that there are none.
const CHECKING: Duration = Duration::from_secs(5);
const MAX_FOUND: usize = 200;

/// What to make of the answer of a server.
pub enum Want {
    Description,
    FileSymbols,
    FolderSymbols,
    /// Finds the function or type to ask more about.
    Prepare(What),
    Places(What),
    Rename(Revisions, String),
}

fn what(name: &str) -> Option<What> {
    Some(match name {
        "definition" => What::Definition,
        "type_definition" => What::TypeDefinition,
        "implementations" => What::Implementations,
        "references" => What::References,
        "callers" => What::Callers,
        "calls" => What::Calls,
        "supertypes" => What::Supertypes,
        "subtypes" => What::Subtypes,
        _ => return None,
    })
}

/// The protocol's name for the kind of a symbol.
fn kind(number: u64) -> &'static str {
    const NAMES: [&str; 26] = [
        "file",
        "module",
        "namespace",
        "package",
        "class",
        "method",
        "property",
        "field",
        "constructor",
        "enum",
        "interface",
        "function",
        "variable",
        "constant",
        "string",
        "number",
        "boolean",
        "array",
        "object",
        "key",
        "null",
        "enum member",
        "struct",
        "event",
        "operator",
        "type parameter",
    ];
    let index = (number as usize).checked_sub(1);
    index
        .and_then(|index| NAMES.get(index))
        .unwrap_or(&"symbol")
}

/// Where a name is in a line, which is counted from 0.
fn find(text: &str, line: usize, name: &str) -> Result<usize, String> {
    let own = text.split('\n').nth(line);
    let own = own.ok_or("the file has fewer lines")?;
    let start = own.as_ptr() as usize - text.as_ptr() as usize;
    let is_whole = |at: &usize| {
        let before = own[..*at].chars().next_back();
        let after = own[at + name.len()..].chars().next();
        !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
    };
    let mut places = own.match_indices(name).map(|(at, _)| at);
    let place = places.find(is_whole).filter(|_| !name.is_empty());
    match place {
        Some(at) => Ok(start + at),
        None => Err(format!(
            "{name} is not in line {}: {}",
            line + 1,
            own.trim()
        )),
    }
}

impl App {
    /// Whether a server can answer now, or will be able to.
    fn is_ready(&mut self, id: DocId, can: impl Fn(&Capabilities) -> bool) -> Result<bool, String> {
        self.sync_servers();
        let mut starts = false;
        for server in self.lsp.servers.iter().filter(|server| server.serves(id)) {
            match &server.state {
                State::Ready(capabilities) if can(capabilities) => return Ok(true),
                State::Starting => starts = true,
                State::Ready(_) | State::Stopped(_) => {}
            }
        }
        if starts {
            Ok(false)
        } else {
            Err("No language server that runs in kod can do this for the file".into())
        }
    }

    pub fn ask_for_agent(&mut self, job: &mut Job) -> Result<Outcome, String> {
        match job.tool.as_str() {
            "problems" => self.problems_for_agent(job),
            "file_symbols" => {
                let Some(id) = self.agent_doc(job)? else {
                    return Ok(Outcome::Later);
                };
                self.pass_on(
                    job,
                    id,
                    "textDocument/documentSymbol",
                    |c| c.symbols,
                    Want::FileSymbols,
                    |app| {
                        let doc = app.doc(id);
                        let uri = doc.and_then(|doc| {
                            let mut servers = app.lsp.servers.iter();
                            servers.find_map(|server| server.uri(doc))
                        });
                        json!({ "textDocument": { "uri": uri } })
                    },
                )
            }
            "find_symbols" => {
                let query = job.text("query")?.to_owned();
                let active = self.active.into_iter();
                let ids: Vec<_> = active.chain(self.docs.iter().map(|doc| doc.id)).collect();
                let mut waits = false;
                for id in ids {
                    match self.is_ready(id, |c| c.folder_symbols) {
                        Ok(true) => {
                            return self.pass_on(
                                job,
                                id,
                                "workspace/symbol",
                                |c| c.folder_symbols,
                                Want::FolderSymbols,
                                |_| json!({ "query": query }),
                            );
                        }
                        Ok(false) => waits = true,
                        Err(_) => {}
                    }
                }
                if waits {
                    return Ok(Outcome::Later);
                }
                Err("No language server that runs in kod can do this. Open a file of the language first".into())
            }
            "find_places" => {
                let name = job.text("what")?;
                let what = what(name).ok_or(format!("what can't be {name}"))?;
                let (method, then) = what.methods();
                let want = match then {
                    Some(_) => Want::Prepare(what),
                    None => Want::Places(what),
                };
                let more = match what {
                    What::References => json!({ "context": { "includeDeclaration": true } }),
                    _ => json!({}),
                };
                self.ask_about(job, method, move |c| what.is_known_to(c), want, more)
            }
            "describe_symbol" => self.ask_about(
                job,
                "textDocument/hover",
                |c| c.hover,
                Want::Description,
                json!({}),
            ),
            "rename_symbol" => {
                let more = json!({ "newName": job.text("new_name")? });
                let want = Want::Rename(self.revisions(), job.agent.clone());
                self.ask_about(job, "textDocument/rename", |c| c.rename, want, more)
            }
            tool => Err(format!("there is no tool {tool}")),
        }
    }

    /// Asks about the symbol that a job names.
    fn ask_about(
        &mut self,
        job: &mut Job,
        method: &str,
        can: impl Fn(&Capabilities) -> bool,
        want: Want,
        more: Value,
    ) -> Result<Outcome, String> {
        let line = job.line("line")?.ok_or("line is missing")?;
        let name = job.text("symbol")?.to_owned();
        let Some(id) = self.agent_doc(job)? else {
            return Ok(Outcome::Later);
        };
        let doc = self.doc(id).ok_or("the file was closed")?;
        let byte = find(&doc.edit.text, line, &name)?;
        if !self.is_ready(id, &can)? {
            return Ok(Outcome::Later);
        }
        let reply = job.take_reply()?;
        self.ask(
            id,
            method,
            |server| server.capabilities().is_some_and(&can),
            Purpose::Agent { want, reply },
            |server, doc| {
                let mut params = server.position(doc, byte);
                for (key, value) in more.as_object().into_iter().flatten() {
                    params[key] = value.clone();
                }
                params
            },
        );
        Ok(Outcome::Taken)
    }

    /// Asks something that is not about a place in the text.
    fn pass_on(
        &mut self,
        job: &mut Job,
        id: DocId,
        method: &str,
        can: impl Fn(&Capabilities) -> bool,
        want: Want,
        params: impl FnOnce(&Self) -> Value,
    ) -> Result<Outcome, String> {
        if !self.is_ready(id, &can)? {
            return Ok(Outcome::Later);
        }
        let reply = job.take_reply()?;
        let params = params(self);
        self.ask(
            id,
            method,
            |server| server.capabilities().is_some_and(&can),
            Purpose::Agent { want, reply },
            |_, _| params,
        );
        Ok(Outcome::Taken)
    }

    pub(super) fn answer_agent(
        &mut self,
        id: ServerId,
        doc: DocId,
        want: Want,
        reply: Reply,
        result: &Value,
    ) {
        let Some(server) = self.lsp.server(id) else {
            return;
        };
        let (paths, encoding) = (server.paths.clone(), server.encoding());
        match want {
            Want::Description => {
                let text = kod_lsp::hover_text(result);
                reply.send(text.ok_or("The language server says nothing about it".into()));
            }
            Want::FileSymbols => {
                let mut out = String::new();
                for symbol in kod_lsp::symbols(result) {
                    let (first, last) = (symbol.range.start.line + 1, symbol.range.end.line + 1);
                    out += &format!("{first}-{last}\t{} {}\n", kind(symbol.kind), symbol.name);
                }
                if out.is_empty() {
                    out = "No symbols found".into();
                }
                reply.send(Ok(out));
            }
            Want::FolderSymbols => {
                let mut out = String::new();
                for found in kod_lsp::found_symbols(result, &paths)
                    .iter()
                    .take(MAX_FOUND)
                {
                    let line = found.place.range.start.line + 1;
                    out += &format!(
                        "{}:{line}\t{}",
                        self.agent_name(&found.place.path),
                        found.name
                    );
                    if !found.container.is_empty() {
                        out += &format!(" in {}", found.container);
                    }
                    out.push('\n');
                }
                if out.is_empty() {
                    out = "No symbols found".into();
                }
                reply.send(Ok(out));
            }
            Want::Prepare(what) => {
                let (Some(item), Some(method)) = (result.get(0).cloned(), what.methods().1) else {
                    return reply.send(Ok("None found".into()));
                };
                let want = Want::Places(what);
                self.ask(
                    doc,
                    method,
                    |known| known.id == id,
                    Purpose::Agent { want, reply },
                    |_, _| json!({ "item": item }),
                );
            }
            Want::Places(what) => {
                let mut places = match what.methods().1 {
                    Some(_) => kod_lsp::hierarchy(result, &paths),
                    None => kod_lsp::locations(result, &paths),
                };
                places.sort_by(|a, b| (&a.path, a.range.start).cmp(&(&b.path, b.range.start)));
                places.dedup();
                self.tell_places(places, encoding, reply);
            }
            Want::Rename(revisions, agent) => {
                let files = kod_lsp::workspace_edit(result, &paths).unwrap_or_default();
                let names = files.iter().map(|file| {
                    let open = |doc: &Doc| {
                        let own = doc.path.as_deref();
                        own.is_some_and(|own| paths.same(own, &file.path))
                    };
                    let place = if self.docs.iter().any(open) {
                        "not saved yet"
                    } else {
                        "on the disk"
                    };
                    format!(
                        "{}: {} changes, {place}\n",
                        self.agent_name(&file.path),
                        file.edits.len()
                    )
                });
                let names: String = names.collect();
                if names.is_empty() {
                    return reply.send(Err("The language server can't rename this".into()));
                }
                let notice = self.notice.take();
                if self.change_files(id, result, Some(&revisions), Some(&agent)) {
                    self.notice = notice;
                    return reply.send(Ok(names));
                }
                let reason = std::mem::replace(&mut self.notice, notice);
                reply.send(Err(reason.unwrap_or_else(|| "Could not rename it".into())));
            }
        }
    }

    /// Lists places with the lines that they are in.
    fn tell_places(&self, mut places: Vec<Location>, encoding: Encoding, reply: Reply) {
        if places.is_empty() {
            let text = "None found. A language server that has just started may not know all yet";
            return reply.send(Ok(text.into()));
        }
        let count = places.len();
        places.truncate(MAX_FOUND);
        let docs = self.docs.iter().filter(|doc| doc.viewer.is_none());
        let open =
            docs.filter_map(|doc| Some((doc.path.clone()?, Arc::from(doc.edit.text.as_str()))));
        let open: Vec<(PathBuf, Arc<str>)> = open.collect();
        let named = places
            .into_iter()
            .map(|place| (self.agent_name(&place.path), place));
        let named: Vec<_> = named.collect();
        let work = move || {
            let mut out = String::new();
            let mut current: Option<(PathBuf, Arc<str>)> = None;
            for (name, place) in named {
                if current.as_ref().is_none_or(|(path, _)| *path != place.path) {
                    let known = open.iter().find(|(path, _)| *path == place.path);
                    let text = known.map(|(_, text)| Arc::clone(text));
                    let text = text.unwrap_or_else(|| {
                        file::load(&place.path)
                            .map_or(String::new(), |l| l.text)
                            .into()
                    });
                    current = Some((place.path.clone(), text));
                }
                let text = current.as_ref().map_or("", |(_, text)| text);
                let start = place.range.start;
                let line = text
                    .split('\n')
                    .nth(start.line as usize)
                    .unwrap_or_default();
                let own = kod_lsp::Position { line: 0, ..start };
                let column = line[..own.to_byte(line, encoding)].chars().count();
                let shown: String = line.trim().chars().take(200).collect();
                out += &format!("{name}:{}:{}\t{shown}\n", start.line + 1, column + 1);
            }
            if count > MAX_FOUND {
                out += &format!("and {} more\n", count - MAX_FOUND);
            }
            reply.send(Ok(out));
        };
        // Without a thread, the reply tells the agent that there is no answer.
        rune::task::spawn("kod-agent", work).ok();
    }

    fn problems_for_agent(&mut self, job: &Job) -> Result<Outcome, String> {
        let only = match job.arguments["path"].is_null() {
            true => None,
            false => match self.agent_doc(job)? {
                Some(id) => Some(id),
                None => return Ok(Outcome::Later),
            },
        };
        self.sync_servers();
        let is_asked = |id: DocId| only.is_none_or(|only| only == id);
        let (mut starts, mut unchecked, mut stopped) = (false, false, Vec::new());
        for server in &self.lsp.servers {
            for (_, opened) in server.open.iter().filter(|(id, _)| is_asked(**id)) {
                match &server.state {
                    State::Starting => starts = true,
                    State::Ready(_) => unchecked |= !opened.checked,
                    State::Stopped(reason) => {
                        stopped.push(format!("{} does not run: {reason}\n", server.name()))
                    }
                }
            }
        }
        if starts || (unchecked && job.since.elapsed() < CHECKING) {
            return Ok(Outcome::Later);
        }
        let mut out = String::new();
        let docs = self.docs.iter().filter(|doc| is_asked(doc.id));
        for doc in docs {
            let Some(path) = &doc.path else { continue };
            for mark in &doc.marks {
                let severity = match mark.severity {
                    Severity::Error => "error",
                    Severity::Warning => "warning",
                    Severity::Information => "information",
                    Severity::Hint => "hint",
                };
                let start = doc.edit.text.floor_char_boundary(mark.range.start);
                let line = doc.edit.text[..start].matches('\n').count() + 1;
                out += &format!(
                    "{}:{line}\t{severity}: {}\n",
                    self.agent_name(path),
                    mark.message
                );
            }
        }
        if out.is_empty() {
            out = "No problems\n".into();
        }
        stopped.dedup();
        out.extend(stopped);
        if unchecked {
            out += "A language server has said nothing about the newest text yet, so this can be old\n";
        }
        Ok(Outcome::Done(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_whole_names_in_a_line() {
        assert_eq!(find("x\nab a ğ a", 1, "a"), Ok(5));
        assert!(find("x\nab", 1, "a").is_err());
        assert!(find("x", 1, "x").is_err());
        assert!(find("x", 0, "").is_err());
        assert_eq!(
            (kind(12), kind(0), kind(99)),
            ("function", "symbol", "symbol")
        );
    }
}
