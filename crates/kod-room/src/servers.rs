//! The language servers of a room. They run where the files are, and guests ask them through the
//! room. A guest names files by their places in the room, and learns nothing about others.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kod_core::{search, workspace};
use kod_lang::{Language, Registry, Tool};
use kod_lsp::{Client, Encoding, Event, Failure, Launch, Paths, Position, RequestId};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::files::{Files, OpenText};
use crate::message::{Digest, OWNER, RoomServer, ServerState, ToGuest, digest};

/// Larger files are not sent to servers.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// A server that no guest needs stays for so long, as starting some again takes minutes.
const IDLE: Duration = Duration::from_secs(10 * 60);
/// More completions than this are not sent. Typing on asks again.
const MAX_COMPLETIONS: usize = 200;
/// How many questions of a guest can wait for answers.
const MAX_PENDING: usize = 64;

/// What guests can ask. None of these changes a file or runs a command, but some answers say how a
/// file could be changed.
const METHODS: &[&str] = &[
    "textDocument/completion",
    "completionItem/resolve",
    "textDocument/signatureHelp",
    "textDocument/hover",
    "textDocument/definition",
    "textDocument/typeDefinition",
    "textDocument/implementation",
    "textDocument/references",
    "textDocument/prepareCallHierarchy",
    "callHierarchy/incomingCalls",
    "callHierarchy/outgoingCalls",
    "textDocument/prepareTypeHierarchy",
    "typeHierarchy/supertypes",
    "typeHierarchy/subtypes",
    "textDocument/documentSymbol",
    "textDocument/documentHighlight",
    "textDocument/semanticTokens/full",
    "textDocument/inlayHint",
    "textDocument/codeAction",
    "textDocument/rename",
    "textDocument/formatting",
    "textDocument/rangeFormatting",
    "workspace/symbol",
];

/// A file as a server knows it.
struct Known {
    path: String,
    revision: u64,
    version: i64,
    text: String,
    /// What the server has said last, and about which text, if that is known.
    problems: Option<(String, Option<Digest>)>,
    /// The guests who know that.
    told: HashSet<u32>,
}

struct Server {
    id: u32,
    tool: Tool,
    root: PathBuf,
    client: Client,
    state: ServerState,
    docs: HashMap<u32, Known>,
    /// Since when no guest needs it.
    idle: Option<Instant>,
}

struct Pending {
    server: u32,
    request: RequestId,
    who: u32,
    /// The number that the guest has given it.
    id: RequestId,
    method: String,
    /// The word before the caret, for completions.
    word: String,
    /// The open texts that the server knew, for changes that it offers.
    seen: HashMap<u32, u64>,
}

/// What is known about an open file by its name.
pub struct Place {
    path: String,
    pub language: Option<Language>,
    pub project: PathBuf,
}

/// A question of a guest.
pub struct Question {
    pub server: u32,
    pub id: RequestId,
    pub file: u32,
    pub method: String,
    pub params: String,
    pub text: Digest,
}

pub struct Servers {
    root: PathBuf,
    paths: Paths,
    languages: Registry,
    pub on: bool,
    all: Vec<Server>,
    next: u32,
    pending: Vec<Pending>,
    places: HashMap<u32, Place>,
    /// The texts that the last changes offered to each guest are about.
    offered: HashMap<u32, HashMap<String, Digest>>,
    events: UnboundedSender<(u32, Event)>,
    /// The guests who know which servers there are.
    told: HashSet<u32>,
    allowed: Arc<HashSet<String>>,
    /// Has to be sent before what the files say, so that a guest knows the servers of a file once it
    /// is open.
    pub first: Vec<(u32, ToGuest)>,
    /// Is sent after that.
    pub out: Vec<(u32, ToGuest)>,
}

/// These hold text of the files, which stays as it is even if it looks like the name of a file.
const TEXTS: &[&str] = &[
    "newText",
    "insertText",
    "textEditText",
    "filterText",
    "sortText",
    "label",
];

/// Changes all strings in a value, also the names in objects. `None` if `change` refuses one.
fn each_string(value: Value, change: &impl Fn(String) -> Option<String>) -> Option<Value> {
    Some(match value {
        Value::String(text) => Value::String(change(text)?),
        Value::Array(items) => {
            let items = items.into_iter().map(|item| each_string(item, change));
            Value::Array(items.collect::<Option<_>>()?)
        }
        Value::Object(items) => {
            let items = items.into_iter().map(|(name, item)| {
                let item = match TEXTS.contains(&name.as_str()) {
                    true => item,
                    false => each_string(item, change)?,
                };
                Some((change(name)?, item))
            });
            Value::Object(items.collect::<Option<_>>()?)
        }
        other => other,
    })
}

fn failure(message: &str, outdated: bool) -> Failure {
    Failure {
        message: message.into(),
        outdated,
    }
}

/// Leaves out what only the owner may do, and what is too much to send.
fn trimmed(method: &str, word: &str, mut result: Value) -> Value {
    if method == "textDocument/codeAction"
        && let Some(actions) = result.as_array_mut()
    {
        // Commands run in the server, which can do anything.
        actions.retain_mut(|action| {
            if let Some(action) = action.as_object_mut() {
                action.remove("command");
            }
            action["edit"].is_object()
        });
    }
    if method == "textDocument/completion" {
        let mut whole = match result {
            Value::Array(items) => json!({ "items": items }),
            other => other,
        };
        if let Some(items) = whole["items"].as_array_mut()
            && items.len() > MAX_COMPLETIONS
        {
            items.sort_by_cached_key(|item| {
                let sort = item["sortText"].as_str().or(item["label"].as_str());
                sort.unwrap_or_default().to_owned()
            });
            let filters = items.iter().map(|item| {
                let filter = item["filterText"].as_str().or(item["label"].as_str());
                filter.unwrap_or_default()
            });
            let filters: Vec<_> = filters.collect();
            let kept = search::complete(&filters, word, MAX_COMPLETIONS);
            let kept: Vec<_> = kept.into_iter().map(|at| items[at].take()).collect();
            *items = kept;
            whole["isIncomplete"] = true.into();
        }
        return whole;
    }
    result
}

impl Servers {
    pub fn new(root: PathBuf, languages: Registry, events: UnboundedSender<(u32, Event)>) -> Self {
        Self {
            paths: Paths::for_root(&root),
            root,
            languages,
            on: false,
            all: Vec::new(),
            next: 0,
            pending: Vec::new(),
            places: HashMap::new(),
            offered: HashMap::new(),
            events,
            told: HashSet::new(),
            allowed: Arc::default(),
            first: Vec::new(),
            out: Vec::new(),
        }
    }

    /// Hides where the folder is, and all that is not in the room.
    fn for_guest(&self, files: &Files, value: Value) -> Value {
        let named = |uri: &str| {
            let (uri, part) = uri.split_once('#').unwrap_or((uri, ""));
            let name = self.paths.from_uri(uri).and_then(|path| {
                let inside = path.strip_prefix(&self.root).ok()?.to_str()?;
                Some(inside.replace(std::path::MAIN_SEPARATOR, "/"))
            });
            match name.filter(|name| files.is_allowed(name)) {
                Some(name) if part.is_empty() => Paths::room_uri(&name),
                Some(name) => format!("{}#{part}", Paths::room_uri(&name)),
                None => "outside:".into(),
            }
        };
        let change = |text: String| {
            let Some(start) = text.find("file://") else {
                return Some(text);
            };
            if start == 0 && !text.contains(char::is_whitespace) {
                return Some(named(&text));
            }
            let (mut out, mut rest) = (String::new(), text.as_str());
            while let Some(at) = rest.find("file://") {
                out += &rest[..at];
                let ends = |c: char| c.is_whitespace() || ")>]\"'`".contains(c);
                let end = rest[at..].find(ends).map_or(rest.len(), |end| at + end);
                out += &named(&rest[at..end]);
                rest = &rest[end..];
            }
            Some(out + rest)
        };
        each_string(value, &change).unwrap_or_default()
    }

    /// The other way around. `None` if a file is not in the room.
    fn for_server(&self, files: &Files, value: Value) -> Option<Value> {
        let change = |text: String| {
            let start = text.get(..5).unwrap_or_default();
            if start.eq_ignore_ascii_case("file:") {
                return None;
            }
            if !text.starts_with("room:") {
                return Some(text);
            }
            let name = Paths::from_room_uri(&text)?;
            let full = files.is_allowed(&name).then(|| files.full(&name))?;
            Some(self.paths.to_uri(&full))
        };
        each_string(value, &change)
    }

    fn start(&mut self, tool: Tool, root: PathBuf) {
        let id = self.next;
        self.next += 1;
        let launch = Launch {
            program: kod_rpc::Launch {
                command: tool.command.clone(),
                args: tool.args.clone(),
                root: root.clone(),
            },
            settings: json!(tool.settings),
        };
        let events = self.events.clone();
        let client = Client::start(launch, move |event| drop(events.send((id, event))));
        self.all.push(Server {
            id,
            tool,
            root,
            client,
            state: ServerState::Starting,
            docs: HashMap::new(),
            idle: None,
        });
        self.told.clear();
    }

    /// Starts the servers that guests need, and tells them and the guests what is new.
    pub fn sync(&mut self, files: &Files) {
        if !self.on && !self.all.is_empty() {
            self.all.clear();
            self.pending.clear();
            self.told.clear();
        }
        if self.on {
            self.sync_places(files);
            self.start_missing(files);
            self.sync_texts(files);
            self.sync_folder(files);
            self.stop_idle(files);
        }
        self.tell_guests(files);
    }

    /// Only up to date while servers may run.
    pub fn place(&self, file: u32) -> Option<&Place> {
        self.places.get(&file)
    }

    fn sync_places(&mut self, files: &Files) {
        let open: HashMap<_, _> = files.texts().map(|open| (open.file, open.path)).collect();
        self.places
            .retain(|file, place| open.get(file) == Some(&place.path.as_str()));
        for (file, path) in open {
            if self.places.contains_key(&file) {
                continue;
            }
            let full = files.full(path);
            let language = self.languages.for_path(&full).cloned();
            let markers = language.as_ref().map(|language| language.root.as_slice());
            let place = Place {
                path: path.to_owned(),
                project: workspace::project_root(
                    &full,
                    markers.unwrap_or_default(),
                    Some(&self.root),
                ),
                language,
            };
            self.places.insert(file, place);
        }
    }

    fn start_missing(&mut self, files: &Files) {
        let mut missing: Vec<(Tool, PathBuf)> = Vec::new();
        for open in files.texts().filter(OpenText::is_for_guests) {
            let place = self.places.get(&open.file);
            let Some((place, language)) = place.and_then(|p| Some((p, p.language.as_ref()?)))
            else {
                continue;
            };
            if open.text.len() > MAX_BYTES {
                continue;
            }
            for tool in &language.lsp {
                let is_same = |own: &Tool, root: &PathBuf| own == tool && *root == place.project;
                let known = self.all.iter().any(|own| is_same(&own.tool, &own.root));
                if !known && !missing.iter().any(|(own, root)| is_same(own, root)) {
                    missing.push((tool.clone(), place.project.clone()));
                }
            }
        }
        for (tool, root) in missing {
            self.start(tool, root);
        }
    }

    fn sync_texts(&mut self, files: &Files) {
        for server in &mut self.all {
            let count = server.docs.len();
            server.docs.retain(|file, known| {
                let place = self.places.get(file);
                let keep = place.is_some_and(|place| place.path == known.path);
                if !keep {
                    let uri = self.paths.to_uri(&files.full(&known.path));
                    let params = json!({ "textDocument": { "uri": uri } });
                    server.client.notify("textDocument/didClose", params);
                }
                keep
            });
            let mut changed = server.docs.len() != count;
            for open in files.texts().filter(|open| open.text.len() <= MAX_BYTES) {
                let Some(place) = self.places.get(&open.file) else {
                    continue;
                };
                let language = place.language.as_ref();
                let language = language.filter(|language| language.lsp.contains(&server.tool));
                let Some(language) = language.filter(|_| place.project == server.root) else {
                    continue;
                };
                let full = files.full(open.path);
                let uri = self.paths.to_uri(&full);
                match server.docs.get_mut(&open.file) {
                    Some(known) if known.revision == open.revision => {}
                    Some(known) => {
                        known.revision = open.revision;
                        known.version += 1;
                        let change = match &server.state {
                            ServerState::Ready(can) if can.incremental => {
                                kod_lsp::change(&known.text, open.text, can.encoding)
                            }
                            _ => json!({ "text": open.text }),
                        };
                        open.text.clone_into(&mut known.text);
                        let params = json!({
                            "textDocument": { "uri": uri, "version": known.version },
                            "contentChanges": [change],
                        });
                        server.client.notify("textDocument/didChange", params);
                    }
                    None => {
                        let params = json!({ "textDocument": {
                            "uri": uri,
                            "languageId": language.id_for(&full),
                            "version": 1,
                            "text": open.text,
                        }});
                        server.client.notify("textDocument/didOpen", params);
                        let known = Known {
                            path: open.path.to_owned(),
                            revision: open.revision,
                            version: 1,
                            text: open.text.to_owned(),
                            problems: None,
                            told: HashSet::new(),
                        };
                        server.docs.insert(open.file, known);
                        changed = true;
                    }
                }
            }
            if changed {
                self.told.clear();
            }
        }
    }

    /// Tells the servers which files are new or gone.
    fn sync_folder(&mut self, files: &Files) {
        let now = files.allowed();
        if Arc::ptr_eq(now, &self.allowed) {
            return;
        }
        let old = std::mem::replace(&mut self.allowed, Arc::clone(now));
        if old.is_empty() {
            return;
        }
        // 1 means created, and 3 deleted.
        let new = now.difference(&old).map(|name| (name.clone(), 1));
        let gone = old.difference(now).map(|name| (name.clone(), 3));
        let changes: Vec<_> = new.chain(gone).collect();
        self.tell_changed(files, &changes);
    }

    /// `changes` are files and the protocol's number for what has happened to them.
    pub fn tell_changed(&self, files: &Files, changes: &[(String, u8)]) {
        for server in &self.all {
            let own = changes.iter().filter_map(|(name, what)| {
                let full = files.full(name);
                full.starts_with(&server.root)
                    .then(|| json!({ "uri": self.paths.to_uri(&full), "type": what }))
            });
            let own: Vec<_> = own.collect();
            if !own.is_empty() {
                let method = "workspace/didChangeWatchedFiles";
                server.client.notify(method, json!({ "changes": own }));
            }
        }
    }

    pub fn tell_saved(&self, files: &Files, saved: &[u32]) {
        for server in &self.all {
            for known in saved.iter().filter_map(|file| server.docs.get(file)) {
                let uri = self.paths.to_uri(&files.full(&known.path));
                let params = json!({ "textDocument": { "uri": uri } });
                server.client.notify("textDocument/didSave", params);
            }
        }
    }

    fn stop_idle(&mut self, files: &Files) {
        let used: HashSet<_> = files
            .texts()
            .filter(OpenText::is_for_guests)
            .map(|open| open.file)
            .collect();
        let count = self.all.len();
        self.all.retain_mut(|server| {
            if server.docs.keys().any(|file| used.contains(file)) {
                server.idle = None;
                return true;
            }
            server.idle.get_or_insert_with(Instant::now).elapsed() < IDLE
        });
        if self.all.len() != count {
            self.told.clear();
        }
    }

    fn tell_guests(&mut self, files: &Files) {
        let guests: HashSet<_> = files.guests().collect();
        self.told.retain(|who| guests.contains(who));
        self.offered.retain(|who, _| guests.contains(who));
        let list = || {
            let servers = self.all.iter().map(|server| RoomServer {
                id: server.id,
                name: server.tool.command.clone(),
                state: server.state.clone(),
                files: server.docs.keys().copied().collect(),
            });
            ToGuest::Servers(servers.collect())
        };
        for &who in guests.difference(&self.told) {
            self.first.push((who, list()));
        }
        self.told = guests;
        for server in &mut self.all {
            for open in files.texts() {
                let Some(known) = server.docs.get_mut(&open.file) else {
                    continue;
                };
                known.told.retain(|who| open.readers.contains(who));
                let Some((items, text)) = &known.problems else {
                    continue;
                };
                for &who in open.readers.iter().filter(|who| **who != OWNER) {
                    if known.told.insert(who) {
                        let problems = ToGuest::Problems {
                            server: server.id,
                            file: open.file,
                            items: items.clone(),
                            text: *text,
                        };
                        self.out.push((who, problems));
                    }
                }
            }
        }
    }

    /// Passes a question on. The texts have to be in sync.
    pub fn ask(&mut self, files: &Files, who: u32, question: Question) {
        let (server, id) = (question.server, question.id);
        if let Err(error) = self.pass_on(files, who, question) {
            let result = Err(error);
            let answer = ToGuest::Answer {
                server,
                id,
                result,
                texts: Vec::new(),
            };
            self.out.push((who, answer));
        }
    }

    fn pass_on(&mut self, files: &Files, who: u32, question: Question) -> Result<(), Failure> {
        if !METHODS.contains(&question.method.as_str()) {
            return Err(failure("guests can't ask this", false));
        }
        if self.pending.iter().filter(|own| own.who == who).count() >= MAX_PENDING {
            return Err(failure("too many questions at once", false));
        }
        let params = serde_json::from_str(&question.params).ok();
        let params = params.and_then(|params| self.for_server(files, params));
        let mut params = params.ok_or_else(|| failure("the file is not in the room", false))?;
        let server = self.all.iter_mut().find(|own| own.id == question.server);
        let server = server.ok_or_else(|| failure("the server has stopped", false))?;
        let known = server.docs.get(&question.file);
        let known = known.ok_or_else(|| failure("the server doesn't know the file", false))?;
        let mut word = String::new();
        if params["textDocument"].is_object() {
            // Somebody else has typed something that the guest has not seen yet.
            if digest(&known.text) != question.text {
                return Err(failure("the text has just changed, so try again", true));
            }
            let uri = self.paths.to_uri(&files.full(&known.path));
            params["textDocument"] = json!({ "uri": uri });
            if question.method == "textDocument/completion"
                && let ServerState::Ready(can) = &server.state
                && let Ok(at) = serde_json::from_value::<Position>(params["position"].clone())
            {
                let before = &known.text[..at.to_byte(&known.text, can.encoding)];
                let is_word = |c: char| c.is_alphanumeric() || c == '_';
                before[before.trim_end_matches(is_word).len()..].clone_into(&mut word);
            }
        }
        let offers = ["textDocument/rename", "textDocument/codeAction"];
        let seen = match offers.contains(&question.method.as_str()) {
            true => server
                .docs
                .iter()
                .map(|(file, own)| (*file, own.revision))
                .collect(),
            false => HashMap::new(),
        };
        let request = server.client.request(&question.method, params);
        self.pending.push(Pending {
            server: question.server,
            request,
            who,
            id: question.id,
            method: question.method,
            word,
            seen,
        });
        Ok(())
    }

    pub fn cancel(&mut self, who: u32, server: u32, id: RequestId) {
        self.cancel_those(|own| (own.who, own.server, own.id) == (who, server, id));
    }

    /// Somebody has left.
    pub fn forget(&mut self, who: u32) {
        self.cancel_those(|own| own.who == who);
    }

    fn cancel_those(&mut self, is_one: impl Fn(&Pending) -> bool) {
        for own in self.pending.extract_if(.., |own| is_one(own)) {
            if let Some(server) = self.all.iter().find(|server| server.id == own.server) {
                server.client.cancel(own.request);
            }
        }
    }

    pub fn happened(&mut self, files: &Files, id: u32, event: Event) {
        let Some(at) = self.all.iter().position(|server| server.id == id) else {
            return;
        };
        match event {
            Event::Ready(can) => {
                self.all[at].state = ServerState::Ready(can);
                self.told.clear();
            }
            Event::Stopped { reason } => {
                self.all[at].state = ServerState::Stopped(reason);
                self.told.clear();
                for own in self.pending.extract_if(.., |own| own.server == id) {
                    let answer = ToGuest::Answer {
                        server: id,
                        id: own.id,
                        result: Err(failure("the server has stopped", false)),
                        texts: Vec::new(),
                    };
                    self.out.push((own.who, answer));
                }
            }
            Event::Diagnostics {
                path,
                version,
                items,
            } => {
                let items = items.into_iter().map(|item| item.raw).collect();
                let items = self.for_guest(files, Value::Array(items)).to_string();
                let paths = &self.paths;
                let mut docs = self.all[at].docs.values_mut();
                let known = docs.find(|own| paths.same(&files.full(&own.path), &path));
                if let Some(known) = known {
                    let is_new = version.is_none_or(|version| version == known.version);
                    let text = is_new.then(|| digest(&known.text));
                    known.problems = Some((items, text));
                    known.told.clear();
                }
            }
            Event::Refresh => {
                for who in files.guests() {
                    self.out.push((who, ToGuest::AskAgain { server: id }));
                }
            }
            // Only commands lead to this, and guests can't run any.
            Event::Edit(_) => {}
            Event::Response {
                id: request,
                result,
            } => {
                let is_it = |own: &Pending| (own.server, own.request) == (id, request);
                let Some(at) = self.pending.iter().position(is_it) else {
                    return;
                };
                let own = self.pending.swap_remove(at);
                let result = result.map(|result| trimmed(&own.method, &own.word, result));
                let texts = match &result {
                    Ok(result) => self.texts_offered(files, &own, result),
                    Err(_) => Ok(HashMap::new()),
                };
                let mut answer = ToGuest::Answer {
                    server: id,
                    id: own.id,
                    result: result.map(|result| self.for_guest(files, result).to_string()),
                    texts: Vec::new(),
                };
                if let ToGuest::Answer {
                    result,
                    texts: known,
                    ..
                } = &mut answer
                {
                    match texts {
                        Err(e) => *result = Err(e),
                        // The guest may take the offer later.
                        Ok(texts) if !texts.is_empty() => {
                            known.extend(texts.iter().map(|(name, text)| (name.clone(), *text)));
                            self.offered.insert(own.who, texts);
                        }
                        Ok(_) => {}
                    }
                }
                self.out.push((own.who, answer));
            }
        }
    }

    /// The texts that a server wants to change. Fails if one is not what the server knew.
    fn texts_offered(
        &self,
        files: &Files,
        own: &Pending,
        result: &Value,
    ) -> Result<HashMap<String, Digest>, Failure> {
        let edits: Vec<_> = match own.method.as_str() {
            "textDocument/rename" => vec![result],
            "textDocument/codeAction" => {
                let actions = result.as_array().into_iter().flatten();
                actions.map(|action| &action["edit"]).collect()
            }
            _ => return Ok(HashMap::new()),
        };
        let mut texts = HashMap::new();
        for edit in edits {
            let changed = kod_lsp::workspace_edit(edit, &self.paths).unwrap_or_default();
            for file in changed {
                let name = file.path.strip_prefix(&self.root).ok();
                let name = name.and_then(|name| name.to_str());
                let name = name.map(|name| name.replace(std::path::MAIN_SEPARATOR, "/"));
                let Some(name) = name.filter(|name| !texts.contains_key(name)) else {
                    continue;
                };
                let open = files.texts().find(|open| open.path == name);
                let seen = open.and_then(|open| Some((own.seen.get(&open.file)?, open.revision)));
                if seen.is_some_and(|(seen, now)| *seen != now) {
                    let message = format!("{name} has just changed, so try again");
                    return Err(failure(&message, true));
                }
                if let Ok(text) = files.read(&name) {
                    texts.insert(name, digest(&text));
                }
            }
        }
        Ok(texts)
    }

    /// Changes files that the guest doesn't have open, as a server has offered. Changes none if one
    /// is not what it was then.
    pub fn change(
        &mut self,
        files: &mut Files,
        who: u32,
        encoding: Encoding,
        changes: Vec<(String, Vec<kod_lsp::TextEdit>)>,
    ) -> Result<(), String> {
        let offered = self.offered.get(&who);
        for (name, _) in &changes {
            let text = digest(&files.read(name)?);
            if offered.and_then(|texts| texts.get(name)) != Some(&text) {
                return Err(format!("{name} has changed, so try again"));
            }
        }
        let mut written = Vec::new();
        let result = changes.into_iter().try_for_each(|(name, edits)| {
            files.edit(&name, &edits, encoding)?;
            written.push((name, 2));
            Ok(())
        });
        self.tell_changed(files, &written);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guests_only_name_files_of_the_room() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["a b.rs", ".env"] {
            std::fs::write(root.join(name), "").unwrap();
        }
        let rights = crate::Rights {
            write: true,
            agents: crate::Access::Write,
        };
        let files = Files::new(root.clone(), rights, false);
        let events = tokio::sync::mpsc::unbounded_channel().0;
        let servers = Servers::new(root.clone(), Registry::builtin(), events);
        let uri = |name: &str| servers.paths.to_uri(&root.join(name));
        let from = json!({
            "uri": uri("a b.rs"),
            "secret": uri(".env"),
            "value": format!("see [this]({}#L3), and file:///etc/x.", uri("a b.rs")),
            "changes": { uri("a b.rs"): [{ "newText": "file:///etc/x" }] },
        });
        let to = json!({
            "uri": "room:///a%20b.rs",
            "secret": "outside:",
            "value": "see [this](room:///a%20b.rs#L3), and outside:",
            "changes": { "room:///a%20b.rs": [{ "newText": "file:///etc/x" }] },
        });
        assert_eq!(servers.for_guest(&files, from), to);
        let good = json!({ "uri": "room:///a%20b.rs" });
        let back = servers.for_server(&files, good);
        assert_eq!(back, Some(json!({ "uri": uri("a b.rs") })));
        for bad in [
            "room:///.env",
            "room:///../x",
            "file:///etc/x",
            "FILE:///etc/x",
        ] {
            assert_eq!(servers.for_server(&files, json!([bad])), None, "{bad}");
        }
    }

    #[test]
    fn leaves_out_commands_and_what_is_too_much() {
        let actions = json!([
            { "title": "a", "command": "run" },
            { "title": "b", "edit": {}, "command": { "command": "run" } },
        ]);
        let left = trimmed("textDocument/codeAction", "", actions);
        assert_eq!(left, json!([{ "title": "b", "edit": {} }]));

        let items =
            (0..500).map(|at| json!({ "label": format!("item{at}"), "sortText": at.to_string() }));
        let items: Vec<_> = items.collect();
        let left = trimmed("textDocument/completion", "item49", items.into());
        assert_eq!(left["isIncomplete"], true);
        assert_eq!(left["items"][0]["label"], "item49");
        assert!(left["items"].as_array().unwrap().len() <= MAX_COMPLETIONS);
        let few = trimmed("textDocument/completion", "", json!([{ "label": "a" }]));
        assert_eq!(few, json!({ "items": [{ "label": "a" }] }));
    }
}
