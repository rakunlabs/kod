//! The functions, types and the like in a file, for the path above the text.

use kod_lsp::{Encoding, Position, Symbol};
use serde_json::{Value, json};

use super::{Doc, Purpose};
use crate::app::{App, DocId};

#[derive(Default)]
pub struct Symbols {
    all: Vec<Symbol>,
    pub encoding: Encoding,
    /// The text that a server was last asked about.
    asked: Option<u64>,
}

impl Symbols {
    /// What is around a byte, from the outside in.
    pub fn around(&self, text: &str, byte: usize) -> Vec<&Symbol> {
        if self.all.is_empty() {
            return Vec::new();
        }
        let at = Position::from_byte(text, byte, self.encoding);
        let around = self.all.iter().filter(|symbol| {
            let range = &symbol.range;
            (range.start..=range.end).contains(&at)
        });
        around.collect()
    }
}

impl App {
    /// Asks for the symbols of the active document again when its text is new.
    pub fn sync_symbols(&mut self) {
        let Some(doc) = self
            .active_doc()
            .filter(|_| self.config.settings.breadcrumbs)
        else {
            return;
        };
        let (id, revision) = (doc.id, doc.edit.content_revision());
        let waits = |purpose: &Purpose| matches!(purpose, Purpose::Symbols);
        let mut pending = self.lsp.pending.iter();
        if doc.symbols.asked == Some(revision)
            || pending.any(|p| p.doc == id && waits(&p.purpose))
            || !self.server_can(|server| server.symbols)
        {
            return;
        }
        let asked = self.ask(
            id,
            "textDocument/documentSymbol",
            |server| server.capabilities().is_some_and(|c| c.symbols),
            Purpose::Symbols,
            |server, doc| json!({ "textDocument": { "uri": server.uri(doc) } }),
        );
        if let Some(doc) = self.doc_mut(id).filter(|_| asked) {
            doc.symbols.asked = Some(revision);
        }
    }

    pub(super) fn symbols_came(&mut self, id: DocId, result: &Value, encoding: Encoding) {
        if let Some(doc) = self.doc_mut(id) {
            doc.symbols.all = kod_lsp::symbols(result);
            doc.symbols.encoding = encoding;
        }
    }
}

impl Doc {
    pub fn forget_symbols(&mut self) {
        self.symbols = Symbols::default();
    }
}
