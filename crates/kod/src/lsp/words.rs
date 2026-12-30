//! What servers know about the words of a text: what each is, for its color, and where else the name
//! at the caret is.

use std::ops::Range;

use kod_lsp::Encoding;
use rune::TextEdit;
use rune_kit::syntax::{Highlight, Syntax};
use serde_json::{Value, json};

use super::{Doc, Purpose, ServerId};
use crate::app::{App, DocId};

/// Drawing colors from a server in larger texts would slow typing down.
const MAX_BYTES: usize = 512 * 1024;

#[derive(Default)]
pub struct Words {
    colors: Vec<Highlight>,
    /// The text that a server was last asked about.
    tokens_asked: Option<u64>,
    places: Vec<Range<usize>>,
    /// The caret and the text that `places` are for.
    places_for: Option<(usize, u64)>,
    places_asked: Option<(usize, u64)>,
}

impl Words {
    #[cfg(test)]
    pub fn colors(&self) -> &[Highlight] {
        &self.colors
    }

    /// The colors that touch a part of the text.
    pub fn colors_in(&self, part: Range<usize>) -> &[Highlight] {
        let first = self
            .colors
            .partition_point(|(range, _)| range.end <= part.start);
        let last = self
            .colors
            .partition_point(|(range, _)| range.start < part.end);
        &self.colors[first..last.max(first)]
    }

    /// Takes the colors of the same text. Returns whether they are others.
    pub fn copy_colors(&mut self, from: &Self) -> bool {
        let other = self.colors != from.colors;
        if other {
            self.colors.clone_from(&from.colors);
        }
        other
    }

    /// Asks about everything again, as a server knows more now. What is known stays until then.
    pub fn ask_again(&mut self) {
        self.tokens_asked = None;
        self.places_asked = None;
    }

    /// Keeps the colors on their words after an edit.
    pub fn move_tokens(&mut self, moved: impl Fn(usize) -> usize) {
        self.colors.retain_mut(|(range, _)| {
            *range = moved(range.start)..moved(range.end);
            range.start < range.end
        });
    }

    /// The places of the name that the caret is still in.
    pub fn places(&self, edit: &TextEdit) -> &[Range<usize>] {
        let caret = edit.focus;
        let current = self
            .places_for
            .is_some_and(|(_, revision)| revision == edit.content_revision());
        let holds = |place: &Range<usize>| (place.start..=place.end).contains(&caret);
        let alone = edit.anchor == caret && !edit.has_extra_carets();
        if current && alone && self.places.iter().any(holds) {
            &self.places
        } else {
            &[]
        }
    }
}

/// `None` for what the highlighter of the editor knows as well.
fn color(kind: &str) -> Option<Syntax> {
    Some(match kind {
        "type" | "class" | "enum" | "interface" | "struct" | "typeParameter" | "typeAlias"
        | "union" | "builtinType" => Syntax::Type,
        "function" | "method" | "macro" | "decorator" => Syntax::Function,
        "property" => Syntax::Property,
        "enumMember" | "const" | "constant" => Syntax::Number,
        "parameter" => Syntax::Parameter,
        "variable" => Syntax::Variable,
        _ => return None,
    })
}

impl App {
    /// Lets the next look at a document repeat a question that had no answer.
    pub(super) fn ask_again(&mut self, id: DocId, purpose: &Purpose) {
        let Some(doc) = self.doc_mut(id) else { return };
        match purpose {
            Purpose::Tokens { .. } => doc.words.tokens_asked = None,
            Purpose::Hints { .. } => doc.hints.ask_again(),
            Purpose::SameName { .. } => doc.words.places_asked = None,
            Purpose::Symbols => doc.symbols.ask_again(),
            // In a room, somebody else can type at the same time.
            Purpose::Complete { .. } if doc.linked.is_some() && self.active == Some(id) => {
                self.complete();
            }
            _ => {}
        }
    }

    /// Asks about the words of the active document when its text or the caret is new.
    pub fn sync_words(&mut self) {
        let Some(doc) = self.active_doc().filter(|doc| doc.viewer.is_none()) else {
            return;
        };
        let (id, revision, caret) = (doc.id, doc.edit.content_revision(), doc.edit.focus);
        let small = doc.edit.text.len() <= MAX_BYTES;
        let at = (caret, revision);
        let tokens = small && self.can_ask_much(doc) && doc.words.tokens_asked != Some(revision);
        let known = !doc.words.places(&doc.edit).is_empty();
        let alone = doc.edit.anchor == caret && !doc.edit.has_extra_carets();
        let places = small && alone && !known && doc.words.places_asked != Some(at);
        let waits = |is_kind: fn(&Purpose) -> bool| {
            let mut pending = self.lsp.pending.iter();
            pending.any(|pending| is_kind(&pending.purpose))
        };
        let tokens = tokens && !waits(|purpose| matches!(purpose, Purpose::Tokens { .. }));
        let places = places && !waits(|purpose| matches!(purpose, Purpose::SameName { .. }));
        let asked = tokens
            && self.ask(
                id,
                "textDocument/semanticTokens/full",
                |server| {
                    server
                        .capabilities()
                        .is_some_and(|c| !c.token_kinds.is_empty())
                },
                Purpose::Tokens { revision },
                |server, doc| json!({ "textDocument": { "uri": server.uri(doc) } }),
            );
        if let Some(doc) = self.doc_mut(id).filter(|_| asked) {
            doc.words.tokens_asked = Some(revision);
        }
        let asked = places
            && self.ask_at(
                id,
                caret,
                "textDocument/documentHighlight",
                |c| c.highlights,
                Purpose::SameName { caret, revision },
            );
        if let Some(doc) = self.doc_mut(id).filter(|_| asked) {
            doc.words.places_asked = Some(at);
        }
    }

    pub(super) fn same_names_came(
        &mut self,
        id: DocId,
        at: (usize, u64),
        result: &Value,
        encoding: Encoding,
    ) {
        let Some(doc) = self.doc_mut(id) else { return };
        if doc.edit.content_revision() == at.1 {
            let places = kod_lsp::highlights(result).into_iter();
            let places = places.map(|place| place.to_bytes(&doc.edit.text, encoding));
            doc.words.places = places.filter(|place| !place.is_empty()).collect();
            doc.words.places_for = Some(at);
        }
    }

    pub(super) fn tokens_came(
        &mut self,
        server: ServerId,
        id: DocId,
        revision: u64,
        result: &Value,
    ) {
        let Some(server) = self.lsp.servers.iter().find(|own| own.id == server) else {
            return;
        };
        let Some(capabilities) = server.capabilities() else {
            return;
        };
        let kinds: Vec<_> = capabilities.token_kinds.iter().map(|k| color(k)).collect();
        let encoding = capabilities.encoding;
        let current = |doc: &&mut Doc| doc.id == id && doc.edit.content_revision() == revision;
        if let Some(doc) = self.docs.iter_mut().find(current) {
            let tokens = kod_lsp::tokens(result, &doc.edit.text, encoding).into_iter();
            let colors = tokens.filter_map(|token| {
                let color = kinds.get(token.kind).copied().flatten()?;
                Some((token.range, color.into()))
            });
            doc.words.colors = colors.collect();
        }
    }
}
