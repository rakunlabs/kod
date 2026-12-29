//! Finding the places that belong to a name: where it is defined, used, called and so on.

use std::path::PathBuf;
use std::sync::Arc;

use kod_core::command::Command;
use kod_core::file;
use kod_lsp::{Capabilities, Encoding, Location, Position};
use rune::{Cursor, Mods, Tx};
use serde_json::{Value, json};

use super::{Lsp, Purpose, ServerId, word_at};
use crate::app::{App, Doc, DocId, Message, Place};
use crate::picker::{PickerKind, Source};

/// A place where a name is used.
#[derive(Clone, Debug)]
pub struct Reference {
    pub path: PathBuf,
    pub range: kod_lsp::Range,
    pub encoding: Encoding,
    /// The line it is in, without the spaces around it.
    pub line: String,
    /// The text of the whole file.
    pub text: Arc<str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Definition,
    TypeDefinition,
    Implementations,
    References,
    Callers,
    Calls,
    Supertypes,
    Subtypes,
}

/// How to show the places.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Show {
    /// Goes there, or peeks when there are several.
    Go,
    /// Under the line of the caret.
    Peek,
    /// In a list to search in.
    List,
}

impl What {
    pub fn title(self) -> &'static str {
        match self {
            Self::Definition => "Definitions",
            Self::TypeDefinition => "Type Definitions",
            Self::Implementations => "Implementations",
            Self::References => "References",
            Self::Callers => "Callers",
            Self::Calls => "Calls",
            Self::Supertypes => "Supertypes",
            Self::Subtypes => "Subtypes",
        }
    }

    /// What to ask about the place, and for a hierarchy, then about what is there.
    pub(super) fn methods(self) -> (&'static str, Option<&'static str>) {
        let calls = "textDocument/prepareCallHierarchy";
        let types = "textDocument/prepareTypeHierarchy";
        match self {
            Self::Definition => ("textDocument/definition", None),
            Self::TypeDefinition => ("textDocument/typeDefinition", None),
            Self::Implementations => ("textDocument/implementation", None),
            Self::References => ("textDocument/references", None),
            Self::Callers => (calls, Some("callHierarchy/incomingCalls")),
            Self::Calls => (calls, Some("callHierarchy/outgoingCalls")),
            Self::Supertypes => (types, Some("typeHierarchy/supertypes")),
            Self::Subtypes => (types, Some("typeHierarchy/subtypes")),
        }
    }

    pub(super) fn is_known_to(self, server: &Capabilities) -> bool {
        match self {
            Self::Definition => server.definition,
            Self::TypeDefinition => server.type_definition,
            Self::Implementations => server.implementation,
            Self::References => server.references,
            Self::Callers | Self::Calls => server.calls,
            Self::Supertypes | Self::Subtypes => server.types,
        }
    }

    pub fn of(command: Command) -> Option<(Self, Show)> {
        Some(match command {
            Command::GoToDefinition => (Self::Definition, Show::Go),
            Command::GoToTypeDefinition => (Self::TypeDefinition, Show::Go),
            Command::GoToImplementations => (Self::Implementations, Show::Go),
            Command::GoToReferences => (Self::References, Show::Go),
            Command::PeekDefinition => (Self::Definition, Show::Peek),
            Command::PeekTypeDefinition => (Self::TypeDefinition, Show::Peek),
            Command::PeekImplementations => (Self::Implementations, Show::Peek),
            Command::PeekReferences => (Self::References, Show::Peek),
            Command::FindReferences => (Self::References, Show::List),
            Command::FindImplementations => (Self::Implementations, Show::List),
            Command::ShowCallers => (Self::Callers, Show::Peek),
            Command::ShowCalls => (Self::Calls, Show::Peek),
            Command::ShowSupertypes => (Self::Supertypes, Show::Peek),
            Command::ShowSubtypes => (Self::Subtypes, Show::Peek),
            _ => return None,
        })
    }
}

/// The word under the pointer while the key for following links is held.
pub struct Link {
    pub doc: DocId,
    pub range: std::ops::Range<usize>,
    /// A server knows where it leads.
    pub leads: bool,
}

/// What is needed to turn words into links.
#[derive(Default)]
pub struct Links {
    pub link: Option<Link>,
    held: bool,
    pointer: Option<(DocId, usize)>,
    /// The pointer has the shape for links.
    pointing: bool,
}

impl Links {
    pub fn is_elsewhere(&self, at: Option<(DocId, usize)>) -> bool {
        self.pointer != at
    }

    /// Where a click leads that was on the underlined word.
    pub fn start(&self) -> Option<usize> {
        let link = self.link.as_ref().filter(|link| link.leads)?;
        Some(link.range.start)
    }
}

impl App {
    /// Whether a server of the active document can do what a command asks.
    pub fn server_can(&self, can: impl Fn(&Capabilities) -> bool) -> bool {
        let Some(id) = self.active else { return false };
        let mut servers = self.lsp.servers.iter().filter(|server| server.serves(id));
        servers.any(|server| server.capabilities().is_some_and(&can))
    }

    pub fn can_find_places(&self, what: What) -> bool {
        self.server_can(|server| what.is_known_to(server))
    }

    /// Returns whether a server can answer.
    pub fn find_places(&mut self, what: What, show: Show, byte: usize) -> bool {
        self.close_card();
        let Some(id) = self.active else { return false };
        let (method, then) = what.methods();
        self.ask(
            id,
            method,
            |server| server.capabilities().is_some_and(|c| what.is_known_to(c)),
            match then {
                Some(_) => Purpose::Prepare { what, show },
                None => Purpose::Places { what, show, byte },
            },
            |server, doc| {
                let mut params = server.position(doc, byte);
                if what == What::References {
                    params["context"] = json!({ "includeDeclaration": true });
                }
                params
            },
        )
    }

    pub fn find_places_at_caret(&mut self, what: What, show: Show) {
        let Some(doc) = self.active_doc() else { return };
        if !self.find_places(what, show, doc.edit.focus) {
            let what = what.title().to_lowercase();
            self.notice = Some(format!("No language server can find {what} here"));
        }
    }

    /// A server has found the function or type whose hierarchy is wanted.
    pub(super) fn prepared_places(
        &mut self,
        server: ServerId,
        doc: DocId,
        (what, show): (What, Show),
        result: &Value,
    ) {
        let (Some(item), Some(method)) = (result.get(0).cloned(), what.methods().1) else {
            self.notice = Some(format!("No {} found", what.title().to_lowercase()));
            return;
        };
        let byte = self.doc(doc).map_or(0, |doc| doc.edit.focus);
        self.ask(
            doc,
            method,
            |known| known.id == server,
            Purpose::Places { what, show, byte },
            |_, _| json!({ "item": item }),
        );
    }

    pub(super) fn places_came(
        &mut self,
        server: ServerId,
        id: DocId,
        (what, show, byte): (What, Show, usize),
        result: &Value,
    ) {
        let (Some(server), Some(doc)) = (self.lsp.server(server), self.doc(id)) else {
            return;
        };
        let (paths, encoding) = (server.paths.clone(), server.encoding());
        let mut places = match what.methods().1 {
            Some(_) => kod_lsp::hierarchy(result, &paths),
            None => kod_lsp::locations(result, &paths),
        };
        places.sort_by(|a, b| (&a.path, a.range.start).cmp(&(&b.path, b.range.start)));
        places.dedup();

        let at = Position::from_byte(&doc.edit.text, byte, encoding);
        let is_here = |place: &Location| {
            let own = doc.path.as_deref();
            own.is_some_and(|own| paths.same(own, &place.path))
                && (place.range.start..=place.range.end).contains(&at)
        };
        let only_here = places.iter().all(is_here);
        let name = what.title().to_lowercase();
        if places.is_empty() {
            self.notice = Some(format!("No {name} found"));
            return;
        }
        if show == Show::Go && only_here {
            // At the definition itself, the uses are what is left to see.
            let asked = what == What::Definition && self.find_places(What::References, show, byte);
            if !asked {
                self.notice = Some(format!("No other {name} found"));
            }
            return;
        }

        let open = self.docs.iter().filter_map(|doc| {
            let path = doc.path.as_deref()?;
            let named = places.iter().any(|place| paths.same(path, &place.path));
            named.then(|| (path.to_owned(), Arc::from(doc.edit.text.as_str())))
        });
        let open: Vec<(PathBuf, Arc<str>)> = open.collect();
        self.spawn(move || {
            let mut current: Option<(PathBuf, Arc<str>)> = None;
            let mut found = Vec::new();
            for place in places {
                let text = match &current {
                    Some((path, text)) if *path == place.path => Arc::clone(text),
                    _ => {
                        let mut open = open.iter();
                        let text = match open.find(|(path, _)| paths.same(path, &place.path)) {
                            Some((_, text)) => Arc::clone(text),
                            None => {
                                let loaded = file::load(&place.path);
                                loaded.map_or(String::new(), |l| l.text).into()
                            }
                        };
                        current = Some((place.path.clone(), Arc::clone(&text)));
                        text
                    }
                };
                let line = text.split('\n').nth(place.range.start.line as usize);
                found.push(Reference {
                    path: place.path,
                    range: place.range,
                    encoding,
                    line: line.unwrap_or_default().trim().chars().take(200).collect(),
                    text,
                });
            }
            Message::Places {
                doc: id,
                what,
                show,
                found,
            }
        });
    }

    pub fn show_places(
        &mut self,
        doc: DocId,
        what: What,
        show: Show,
        found: Vec<Reference>,
        tx: &mut Tx,
    ) {
        if self.has_dialog() || self.active != Some(doc) {
            return;
        }
        match (show, <[Reference; 1]>::try_from(found)) {
            (Show::Go, Ok([only])) => self.go_to_reference(only, tx),
            (Show::List, found) => {
                let found = found.map_or_else(|all| all, |[only]| vec![only]);
                let source = Source::References(what, found.into());
                self.open_picker_with(PickerKind::References, source, "", tx);
            }
            (_, found) => {
                let found = found.map_or_else(|all| all, |[only]| vec![only]);
                self.open_peek(what, found, tx);
            }
        }
    }

    pub fn go_to_reference(&mut self, reference: Reference, tx: &mut Tx) {
        self.remember_place();
        let start = reference.range.start;
        let place = Some(Place {
            range: kod_lsp::Range { start, end: start },
            encoding: reference.encoding,
        });
        self.go_to(reference.path, place, tx);
    }

    /// The keys such as Ctrl that are held have changed.
    pub fn modifiers_changed(&mut self, mods: Mods, tx: &mut Tx) {
        let held = mods.primary() && !mods.alt && !mods.shift;
        if self.lsp.links.held != held {
            self.lsp.links.held = held;
            self.update_link();
            self.sync_link(tx);
            if let Some((id, byte)) = self.lsp.links.pointer.filter(|_| held)
                && self.lsp.card.is_none()
            {
                self.hover_at(id, byte);
            }
        }
    }

    pub(super) fn pointer_moved(&mut self, at: Option<(DocId, usize)>) {
        self.lsp.links.pointer = at;
        self.update_link();
    }

    /// Asks whether the word under the pointer leads somewhere, if it can be clicked.
    fn update_link(&mut self) {
        let links = &self.lsp.links;
        let at = links.pointer.filter(|_| links.held);
        let word = at.and_then(|(id, byte)| {
            let text = &self.doc(id)?.edit.text;
            let range = word_at(text, byte);
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            text.get(range.clone())?
                .starts_with(is_word)
                .then_some((id, range))
        });
        let Some((doc, range)) = word else {
            self.lsp.links.link = None;
            return;
        };
        let known = links.link.as_ref();
        if known.is_some_and(|link| link.doc == doc && link.range == range) {
            return;
        }
        let start = range.start;
        self.lsp.links.link = Some(Link {
            doc,
            range,
            leads: false,
        });
        self.ask_at(
            doc,
            start,
            "textDocument/definition",
            |c| c.definition,
            Purpose::Link { start },
        );
    }

    pub(super) fn link_came(&mut self, id: DocId, start: usize, result: &Value) {
        let link = self.lsp.links.link.as_mut();
        if let Some(link) = link.filter(|link| (link.doc, link.range.start) == (id, start)) {
            link.leads = match result {
                Value::Array(places) => !places.is_empty(),
                place => place.is_object(),
            };
        }
    }

    /// Gives the pointer the shape for what is under it.
    pub fn sync_link(&mut self, tx: &mut Tx) {
        let links = &mut self.lsp.links;
        let leads = links.link.as_ref().is_some_and(|link| link.leads);
        if links.pointing != leads {
            links.pointing = leads;
            tx.set_cursor(leads.then_some(Cursor::Pointer));
        }
    }
}

impl Lsp {
    /// The word to underline in a document.
    pub fn link_in(&self, doc: &Doc) -> Option<std::ops::Range<usize>> {
        let link = self.links.link.as_ref()?;
        (link.leads && link.doc == doc.id).then(|| link.range.clone())
    }
}
