//! Language servers and what they show in the editor.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use kod_core::search;
use kod_lang::{Language, Tool};
use kod_lsp::{
    Capabilities, Client, Completion, Encoding, Event, Launch, Paths, Position, RequestId, Severity,
};
use rune::{Key, KeyEvent, Mods, TextEdit, Tx};
use serde_json::{Value, json};

use crate::app::{App, Doc, DocId, Message, Place};

pub type ServerId = u64;

/// Larger files are not sent to servers.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// How long the pointer has to rest before a card opens or closes.
const HOVER_DELAY: Duration = Duration::from_millis(300);
const MAX_COMPLETIONS: usize = 200;
const MAX_BACK: usize = 100;

pub struct Server {
    id: ServerId,
    tool: Tool,
    root: PathBuf,
    paths: Paths,
    client: Client,
    state: State,
    /// The documents the server knows, as it last saw them.
    open: HashMap<DocId, Opened>,
}

enum State {
    Starting,
    Ready(Capabilities),
    Stopped(String),
}

struct Opened {
    path: PathBuf,
    revision: u64,
    version: i64,
}

impl Server {
    pub fn name(&self) -> &str {
        &self.tool.command
    }

    /// Why the server is not running, if it is not.
    pub fn stopped(&self) -> Option<&str> {
        match &self.state {
            State::Stopped(reason) => Some(reason),
            _ => None,
        }
    }

    pub fn serves(&self, doc: DocId) -> bool {
        self.open.contains_key(&doc)
    }

    fn capabilities(&self) -> Option<&Capabilities> {
        match &self.state {
            State::Ready(capabilities) => Some(capabilities),
            _ => None,
        }
    }

    fn encoding(&self) -> Encoding {
        self.capabilities().map(|c| c.encoding).unwrap_or_default()
    }
}

/// A problem that a server found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    server: ServerId,
    pub range: Range<usize>,
    pub severity: Severity,
    pub message: String,
}

enum Purpose {
    Complete { start: usize },
    Hover { byte: usize },
    Definition,
    Format { revision: u64 },
}

struct Pending {
    server: ServerId,
    id: RequestId,
    doc: DocId,
    purpose: Purpose,
}

pub struct Menu {
    pub doc: DocId,
    /// Where the word being completed starts.
    pub start: usize,
    pub items: Rc<[Completion]>,
    /// Indices of the items that match the word.
    pub shown: Rc<[usize]>,
    pub active: usize,
    server: ServerId,
    incomplete: bool,
    /// Moving the caret away from here closes the menu.
    caret: usize,
}

pub struct Card {
    pub doc: DocId,
    /// The word or problem the card is about.
    pub range: Range<usize>,
    pub text: Option<String>,
}

#[derive(Default)]
pub struct Lsp {
    pub servers: Vec<Server>,
    pub menu: Option<Menu>,
    pub card: Option<Card>,
    pub on_card: bool,
    next_id: ServerId,
    pending: Vec<Pending>,
    hover_target: Option<(DocId, usize)>,
    /// Counts pointer moves, so that an outdated timer can tell.
    hover_generation: u64,
    /// Where the caret was before each jump.
    back: Vec<(DocId, usize)>,
}

impl Lsp {
    fn server(&self, id: ServerId) -> Option<&Server> {
        self.servers.iter().find(|server| server.id == id)
    }
}

impl App {
    /// Starts the servers the open documents need, and tells servers what changed.
    pub fn sync_servers(&mut self) {
        for server in &mut self.lsp.servers {
            let (client, paths) = (&server.client, &server.paths);
            server.open.retain(|id, opened| {
                let same = |doc: &Doc| doc.id == *id && doc.path.as_ref() == Some(&opened.path);
                let keep = self.docs.iter().any(same);
                if !keep {
                    let uri = paths.to_uri(&opened.path);
                    client.notify(
                        "textDocument/didClose",
                        json!({ "textDocument": { "uri": uri } }),
                    );
                }
                keep
            });
        }

        let mut missing = Vec::new();
        for doc in self
            .docs
            .iter()
            .filter(|doc| doc.edit.text.len() <= MAX_BYTES)
        {
            let (Some(language), Some(root)) = (&doc.language, &doc.project) else {
                continue;
            };
            for tool in &language.lsp {
                let wanted = (tool, root);
                let known = self
                    .lsp
                    .servers
                    .iter()
                    .any(|s| (&s.tool, &s.root) == wanted);
                if !known && !missing.contains(&(tool.clone(), root.clone())) {
                    missing.push((tool.clone(), root.clone()));
                }
            }
        }
        for (tool, root) in missing {
            self.start_server(tool, root);
        }

        for doc in self
            .docs
            .iter()
            .filter(|doc| doc.edit.text.len() <= MAX_BYTES)
        {
            let (Some(language), Some(root), Some(path)) = (&doc.language, &doc.project, &doc.path)
            else {
                continue;
            };
            let revision = doc.edit.content_revision();
            for server in &mut self.lsp.servers {
                if server.root != *root || !language.lsp.contains(&server.tool) {
                    continue;
                }
                let uri = server.paths.to_uri(path);
                match server.open.get_mut(&doc.id) {
                    Some(opened) if opened.revision == revision => {}
                    Some(opened) => {
                        opened.revision = revision;
                        opened.version += 1;
                        let params = json!({
                            "textDocument": { "uri": uri, "version": opened.version },
                            "contentChanges": [{ "text": doc.edit.text }],
                        });
                        server.client.notify("textDocument/didChange", params);
                    }
                    None => {
                        let params = json!({ "textDocument": {
                            "uri": uri,
                            "languageId": language_id(language, path),
                            "version": 1,
                            "text": doc.edit.text,
                        }});
                        server.client.notify("textDocument/didOpen", params);
                        let opened = Opened {
                            path: path.clone(),
                            revision,
                            version: 1,
                        };
                        server.open.insert(doc.id, opened);
                    }
                }
            }
        }
    }

    fn start_server(&mut self, tool: Tool, root: PathBuf) {
        let id = self.lsp.next_id;
        self.lsp.next_id += 1;
        let launch = Launch {
            command: tool.command.clone(),
            args: tool.args.clone(),
            root: root.clone(),
        };
        let deliver = self.deliver();
        let client = Client::start(launch, move |event| {
            deliver(Message::Server { server: id, event });
        });
        self.lsp.servers.push(Server {
            id,
            tool,
            paths: Paths::for_root(&root),
            root,
            client,
            state: State::Starting,
            open: HashMap::new(),
        });
    }

    pub fn restart_servers(&mut self) {
        self.lsp = Lsp {
            next_id: self.lsp.next_id,
            ..Lsp::default()
        };
        for doc in &mut self.docs {
            doc.marks.clear();
        }
    }

    /// Stops the servers that no document needs.
    pub fn stop_idle_servers(&mut self) {
        self.lsp.servers.retain(|server| !server.open.is_empty());
    }

    pub fn tell_saved(&self, id: DocId) {
        for server in self.lsp.servers.iter() {
            if let Some(opened) = server.open.get(&id) {
                let uri = server.paths.to_uri(&opened.path);
                let params = json!({ "textDocument": { "uri": uri } });
                server.client.notify("textDocument/didSave", params);
            }
        }
    }

    pub fn on_server(&mut self, id: ServerId, event: Event, tx: &mut Tx) {
        let Some(server) = self.lsp.servers.iter_mut().find(|server| server.id == id) else {
            return;
        };
        match event {
            Event::Ready(capabilities) => server.state = State::Ready(capabilities),
            Event::Stopped { reason } => {
                server.state = State::Stopped(reason);
                self.lsp.pending.retain(|pending| pending.server != id);
                for doc in &mut self.docs {
                    doc.marks.retain(|mark| mark.server != id);
                }
            }
            Event::Diagnostics { path, items } => {
                let encoding = server.encoding();
                let doc = self.docs.iter_mut().find(|doc| {
                    let path_of = doc.path.as_deref();
                    path_of.is_some_and(|own| server.paths.same(own, &path))
                });
                let Some(doc) = doc else { return };
                doc.marks.retain(|mark| mark.server != id);
                doc.marks.extend(items.into_iter().map(|item| Mark {
                    server: id,
                    range: item.range.to_bytes(&doc.edit.text, encoding),
                    severity: item.severity,
                    message: item.message,
                }));
                doc.marks
                    .sort_by_key(|mark| (mark.range.start, mark.severity));
            }
            Event::Response {
                id: request,
                result,
            } => {
                let pending = &mut self.lsp.pending;
                let at = pending
                    .iter()
                    .position(|p| (p.server, p.id) == (id, request));
                if let Some(at) = at {
                    let pending = pending.swap_remove(at);
                    self.answered(pending, result, tx);
                }
            }
        }
    }

    /// Asks the first server that can. Returns whether there is one.
    fn ask(
        &mut self,
        doc: DocId,
        byte: usize,
        method: &str,
        can: impl Fn(&Capabilities) -> bool,
        purpose: Purpose,
    ) -> bool {
        // Positions only make sense to a server that has the current text.
        self.sync_servers();
        let Some(text) = self.docs.iter().find(|d| d.id == doc).map(|d| &d.edit.text) else {
            return false;
        };
        let server = self
            .lsp
            .servers
            .iter_mut()
            .find(|server| server.serves(doc) && server.capabilities().is_some_and(&can));
        let Some(server) = server else { return false };
        let position = Position::from_byte(text, byte, server.encoding());
        let mut params = json!({
            "textDocument": { "uri": server.paths.to_uri(&server.open[&doc].path) },
            "position": position,
        });
        if matches!(purpose, Purpose::Format { .. }) {
            let language = self
                .docs
                .iter()
                .find(|d| d.id == doc)
                .and_then(|d| d.language.as_ref());
            let indent = language.map(|language| language.indent).unwrap_or_default();
            params["options"] = json!({
                "tabSize": indent.width,
                "insertSpaces": indent.style == kod_lang::IndentStyle::Space,
            });
        }
        // A newer question of the same kind makes the older one pointless.
        let kind = std::mem::discriminant(&purpose);
        self.lsp.pending.retain(|pending| {
            let keep = std::mem::discriminant(&pending.purpose) != kind;
            if !keep && pending.server == server.id {
                server.client.cancel(pending.id);
            }
            keep
        });
        let id = server.client.request(method, params);
        self.lsp.pending.push(Pending {
            server: server.id,
            id,
            doc,
            purpose,
        });
        true
    }

    fn answered(&mut self, pending: Pending, result: Result<Value, String>, tx: &mut Tx) {
        let Some(server) = self.lsp.server(pending.server) else {
            return;
        };
        let encoding = server.encoding();
        let result = match (result, &pending.purpose) {
            (Ok(result), _) => result,
            (Err(e), Purpose::Definition | Purpose::Format { .. }) => {
                self.notice = Some(format!("{}: {e}", server.name()));
                return;
            }
            (Err(_), _) => return,
        };
        match pending.purpose {
            Purpose::Complete { start } => {
                let list = kod_lsp::completions(&result);
                let Some(doc) = self.active_doc().filter(|doc| doc.id == pending.doc) else {
                    return;
                };
                if !is_word(doc.edit.text.get(start..doc.edit.focus)) {
                    return;
                }
                self.lsp.menu = Some(Menu {
                    doc: pending.doc,
                    start,
                    items: list.items.into(),
                    shown: Rc::new([]),
                    active: 0,
                    server: pending.server,
                    incomplete: list.incomplete,
                    caret: 0,
                });
                self.filter_menu();
            }
            Purpose::Hover { byte } => {
                let Some(text) = kod_lsp::hover_text(&result) else {
                    return;
                };
                if self.lsp.hover_target != Some((pending.doc, byte)) {
                    return;
                }
                let Some(doc) = self.doc(pending.doc) else {
                    return;
                };
                let range = word_at(&doc.edit.text, byte);
                let card = self.lsp.card.get_or_insert(Card {
                    doc: pending.doc,
                    range,
                    text: None,
                });
                card.text = Some(text);
            }
            Purpose::Definition => {
                let found = kod_lsp::locations(&result, &server.paths)
                    .into_iter()
                    .next();
                let Some(location) = found else {
                    self.notice = Some("No definition found".into());
                    return;
                };
                let paths = server.paths.clone();
                self.remember_place();
                let start = location.range.start;
                let place = Some(Place {
                    range: kod_lsp::Range { start, end: start },
                    encoding,
                });
                let mut docs = self.docs.iter();
                let open = docs.find(|doc| {
                    doc.path
                        .as_deref()
                        .is_some_and(|path| paths.same(path, &location.path))
                });
                match open.map(|doc| doc.id) {
                    Some(id) => self.show(id, place, tx),
                    None => self.open_file(location.path, place),
                }
            }
            Purpose::Format { revision } => {
                let edits = kod_lsp::text_edits(&result);
                let Some(doc) = self.doc_mut(pending.doc) else {
                    return;
                };
                if doc.edit.content_revision() != revision {
                    return;
                }
                let bytes = |edit: kod_lsp::TextEdit| {
                    (edit.range.to_bytes(&doc.edit.text, encoding), edit.text)
                };
                let edits = edits.into_iter().map(bytes).collect();
                apply_edits(&mut doc.edit, edits);
                doc.changed();
            }
        }
    }

    /// Called after the user edits a document.
    pub fn edited(&mut self, id: DocId) {
        self.close_card();
        let Some(doc) = self.doc_mut(id) else { return };
        let grown = doc.changed();
        let caret = doc.edit.focus;
        let typed = doc.edit.text[..caret].chars().next_back();
        let typed =
            typed.filter(|c| grown == c.len_utf8() as isize && !doc.edit.has_extra_carets());

        let start = word_start(&doc.edit.text, caret);
        match &self.lsp.menu {
            // The word goes on or gets shorter.
            Some(menu) if menu.doc == id && menu.start == start && caret > start => {
                if menu.incomplete {
                    self.complete();
                } else {
                    self.filter_menu();
                }
                return;
            }
            _ => self.lsp.menu = None,
        }
        let Some(typed) = typed else { return };
        let triggers = |server: &Server| {
            let capabilities = server.capabilities();
            server.serves(id)
                && capabilities.is_some_and(|c| c.triggers.iter().any(|t| t.chars().eq([typed])))
        };
        if (is_word_char(typed) && !typed.is_numeric()) || self.lsp.servers.iter().any(triggers) {
            self.complete();
        }
    }

    /// Asks for completions at the caret.
    pub fn complete(&mut self) {
        let Some(doc) = self.active_doc() else { return };
        let (id, caret) = (doc.id, doc.edit.focus);
        let start = word_start(&doc.edit.text, caret);
        let purpose = Purpose::Complete { start };
        self.ask(
            id,
            caret,
            "textDocument/completion",
            |c| c.completion,
            purpose,
        );
    }

    fn filter_menu(&mut self) {
        let Some(mut menu) = self.lsp.menu.take() else {
            return;
        };
        let Some(doc) = self.doc(menu.doc) else {
            return;
        };
        menu.caret = doc.edit.focus;
        let word = doc
            .edit
            .text
            .get(menu.start..menu.caret)
            .unwrap_or_default();
        let filters: Vec<_> = menu.items.iter().map(|item| item.filter.as_str()).collect();
        menu.shown = search::fuzzy(&filters, word, MAX_COMPLETIONS).into();
        menu.active = 0;
        if !menu.shown.is_empty() {
            self.lsp.menu = Some(menu);
        }
    }

    /// Closes the menu when the caret has moved away. Returns whether it did.
    pub fn check_menu(&mut self) -> bool {
        let Some(menu) = &self.lsp.menu else {
            return false;
        };
        let doc = self.active_doc();
        let stays = doc.is_some_and(|doc| doc.id == menu.doc && doc.edit.focus == menu.caret);
        if !stays {
            self.lsp.menu = None;
        }
        !stays
    }

    /// Handles the keys that work while the menu is open.
    pub fn menu_key(&mut self, event: &KeyEvent) -> bool {
        let Some(menu) = self.lsp.menu.as_mut().filter(|_| event.mods == Mods::NONE) else {
            return false;
        };
        let count = menu.shown.len();
        match event.key {
            Key::Down => menu.active = (menu.active + 1) % count,
            Key::Up => menu.active = (menu.active + count - 1) % count,
            Key::Escape => self.lsp.menu = None,
            Key::Enter | Key::Tab => {
                let active = menu.active;
                self.accept_completion(active);
            }
            _ => return false,
        }
        true
    }

    pub fn accept_completion(&mut self, index: usize) {
        let Some(menu) = self.lsp.menu.take() else {
            return;
        };
        let Some(item) = menu.shown.get(index).map(|&item| menu.items[item].clone()) else {
            return;
        };
        let encoding = self
            .lsp
            .server(menu.server)
            .map(Server::encoding)
            .unwrap_or_default();
        let Some(doc) = self.doc_mut(menu.doc) else {
            return;
        };
        let text = &doc.edit.text;
        let caret = doc.edit.focus;
        let start = item
            .replace
            .map_or(menu.start, |range| range.start.to_byte(text, encoding));
        let mut edits = vec![(start.min(caret)..caret, item.insert)];
        // Only the word has changed since the server answered, so its other places still hold.
        edits.extend(
            item.extra
                .into_iter()
                .map(|e| (e.range.to_bytes(text, encoding), e.text)),
        );
        apply_edits(&mut doc.edit, edits);
        doc.changed();
    }

    /// Called when the pointer moves to other text, or off the text.
    pub fn hovered(&mut self, id: DocId, byte: Option<usize>) {
        let card = self.lsp.card.as_ref();
        if byte.is_some_and(|byte| card.is_some_and(|c| c.doc == id && c.range.contains(&byte))) {
            self.lsp.hover_generation += 1;
            return;
        }
        self.hover_later(byte.map(|byte| (id, byte)));
    }

    pub fn hovered_card(&mut self, on_card: bool) {
        self.lsp.on_card = on_card;
        if !on_card {
            self.hover_later(None);
        }
    }

    fn hover_later(&mut self, target: Option<(DocId, usize)>) {
        self.lsp.hover_target = target;
        self.lsp.hover_generation += 1;
        if target.is_some() || self.lsp.card.is_some() {
            let generation = self.lsp.hover_generation;
            self.spawn_after(HOVER_DELAY, move || Message::HoverRested { generation });
        }
    }

    pub fn hover_rested(&mut self, generation: u64) {
        if generation != self.lsp.hover_generation || self.lsp.on_card {
            return;
        }
        self.lsp.card = None;
        let Some((id, byte)) = self.lsp.hover_target else {
            return;
        };
        let Some(doc) = self.active_doc().filter(|doc| doc.id == id) else {
            return;
        };
        let problem = doc.marks_at(byte).next().map(|mark| mark.range.clone());
        self.lsp.card = problem.map(|range| Card {
            doc: id,
            range,
            text: None,
        });
        self.ask(
            id,
            byte,
            "textDocument/hover",
            |c| c.hover,
            Purpose::Hover { byte },
        );
    }

    pub fn close_card(&mut self) {
        self.lsp.card = None;
        self.lsp.on_card = false;
        self.lsp.hover_target = None;
        self.lsp.hover_generation += 1;
    }

    /// Returns whether a server can answer.
    pub fn go_to_definition(&mut self, byte: usize) -> bool {
        self.close_card();
        let Some(id) = self.active else { return false };
        self.ask(
            id,
            byte,
            "textDocument/definition",
            |c| c.definition,
            Purpose::Definition,
        )
    }

    fn remember_place(&mut self) {
        if let Some(doc) = self.active_doc() {
            let place = (doc.id, doc.edit.focus);
            self.lsp.back.push(place);
            let extra = self.lsp.back.len().saturating_sub(MAX_BACK);
            self.lsp.back.drain(..extra);
        }
    }

    pub fn go_back(&mut self, tx: &mut Tx) {
        while let Some((id, byte)) = self.lsp.back.pop() {
            if self.doc(id).is_some() {
                self.show_bytes(id, byte..byte, tx);
                return;
            }
        }
    }

    pub fn format(&mut self) {
        let Some(doc) = self.active_doc() else { return };
        let purpose = Purpose::Format {
            revision: doc.edit.content_revision(),
        };
        if !self.ask(
            doc.id,
            0,
            "textDocument/formatting",
            |c| c.formatting,
            purpose,
        ) {
            self.notice = Some("No language server can format this file".into());
        }
    }

    /// Goes to the first problem after the caret, or around to the first one.
    pub fn next_problem(&mut self, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let caret = doc.edit.range().0;
        let next = doc
            .marks
            .iter()
            .find(|mark| mark.range.start > caret)
            .or(doc.marks.first());
        if let Some(start) = next.map(|mark| mark.range.start) {
            self.show_bytes(doc.id, start..start, tx);
        }
    }
}

impl Doc {
    pub fn marks_at(&self, byte: usize) -> impl Iterator<Item = &Mark> {
        self.marks.iter().filter(move |mark| {
            mark.range.contains(&byte) || (mark.range.is_empty() && mark.range.start == byte)
        })
    }

    /// Keeps the marks on their text after an edit at the caret that made it `grown` longer.
    pub fn move_marks(&mut self, grown: isize) {
        let edited = self.edit.focus.saturating_sub(grown.max(0) as usize);
        let moved = |at: usize| {
            if at >= edited {
                at.saturating_add_signed(grown)
            } else {
                at
            }
        };
        for mark in &mut self.marks {
            mark.range = moved(mark.range.start)..moved(mark.range.end);
        }
    }
}

/// Makes `edits` as one undo step. Their ranges must not overlap.
fn apply_edits(edit: &mut TextEdit, mut edits: Vec<(Range<usize>, String)>) {
    edits.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    let mut caret = edit.focus;
    edit.clear_extra_carets();
    edit.undo_group(|edit| {
        for (range, text) in edits {
            if edit.text[range.clone()] == text {
                continue;
            }
            if range.end <= caret {
                caret = caret - range.len() + text.len();
            } else if range.start < caret {
                caret = range.start + text.floor_char_boundary(caret - range.start);
            }
            edit.set_selection(range.start, range.end);
            edit.insert(&text);
        }
    });
    edit.set_caret(edit.text.floor_char_boundary(caret));
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_word(text: Option<&str>) -> bool {
    text.is_some_and(|text| text.chars().all(is_word_char))
}

fn word_start(text: &str, byte: usize) -> usize {
    text[..byte].trim_end_matches(is_word_char).len()
}

fn word_at(text: &str, byte: usize) -> Range<usize> {
    let byte = text.floor_char_boundary(byte);
    let rest = &text[byte..];
    let after = rest.len() - rest.trim_start_matches(is_word_char).len();
    let start = word_start(text, byte);
    start..(byte + after).max(start + 1)
}

/// The protocol's name for a language.
fn language_id(language: &Language, path: &Path) -> String {
    let extension = path.extension().and_then(|extension| extension.to_str());
    match (language.name.as_str(), extension) {
        (_, Some("tsx")) => "typescriptreact".into(),
        (_, Some("jsx")) => "javascriptreact".into(),
        ("C++", _) => "cpp".into(),
        ("Shell", _) => "shellscript".into(),
        (name, _) => name.to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_are_one_undo_step_and_keep_the_caret() {
        let mut edit = TextEdit::new("a\nfo\nz");
        edit.set_caret(4);
        apply_edits(
            &mut edit,
            vec![(2..4, "foo".into()), (0..0, "use x;\n".into())],
        );
        assert_eq!(edit.text, "use x;\na\nfoo\nz");
        assert_eq!(edit.focus, "use x;\na\nfoo".len());
        edit.undo();
        assert_eq!(edit.text, "a\nfo\nz");
    }

    #[test]
    fn finds_words() {
        assert_eq!(word_at("a çok_1.b", 4), 2..8);
        assert_eq!(word_start("a.foo", 5), 2);
        assert_eq!(word_at("a", 1), 0..1);
    }
}
