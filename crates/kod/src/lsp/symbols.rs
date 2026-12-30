//! The functions, types and the like in a file, for the path above the text, and searching them.

use kod_lsp::{Encoding, FoundSymbol, Position, Symbol};
use rune::Tx;
use serde_json::{Value, json};

use super::{Doc, Purpose, ServerId, Words};
use crate::app::{App, DocId, Place};
use crate::picker::{Choice, PickerKind, Source};

pub struct FolderSymbol {
    pub symbol: FoundSymbol,
    encoding: Encoding,
}

#[derive(Default)]
pub struct Symbols {
    all: Vec<Symbol>,
    pub encoding: Encoding,
    /// The text that a server was last asked about.
    asked: Option<u64>,
}

impl Symbols {
    pub fn copy(&mut self, from: &Self) -> bool {
        let other = self.all != from.all;
        if other {
            self.all.clone_from(&from.all);
            self.encoding = from.encoding;
        }
        other
    }

    pub fn ask_again(&mut self) {
        self.asked = None;
    }

    pub fn all(&self) -> &[Symbol] {
        &self.all
    }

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
            .filter(|_| self.config.settings.breadcrumbs || self.is_picking(PickerKind::Symbols))
        else {
            return;
        };
        let (id, revision) = (doc.id, doc.edit.content_revision());
        let waits = |purpose: &Purpose| matches!(purpose, Purpose::Symbols);
        let mut pending = self.lsp.pending.iter();
        if doc.symbols.asked == Some(revision)
            || pending.any(|p| waits(&p.purpose))
            || !self.can_ask_much(doc)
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
        if self.active == Some(id) && self.is_picking(PickerKind::Symbols) {
            self.update_picker();
            if let Some(picker) = &mut self.picker {
                picker.searching = false;
            }
        }
    }

    fn is_picking(&self, kind: PickerKind) -> bool {
        self.picker
            .as_ref()
            .is_some_and(|picker| picker.kind == kind)
    }

    /// Lists the symbols of the file or, for [`PickerKind::FolderSymbols`], of the project.
    pub fn open_symbols(&mut self, kind: PickerKind, tx: &mut Tx) {
        let known = self.server_can(|server| match kind {
            PickerKind::Symbols => server.symbols,
            _ => server.folder_symbols,
        });
        if !known {
            self.notice = Some("No language server can list the symbols here".into());
            return;
        }
        self.open_picker(kind, tx);
        let known = self
            .active_doc()
            .is_some_and(|doc| doc.symbols.asked.is_some() && !doc.symbols.all.is_empty());
        if let Some(picker) = &mut self.picker
            && kind == PickerKind::Symbols
        {
            picker.searching = !known;
        }
    }

    pub fn search_symbols(&mut self, query: String) {
        let asked = self.active.is_some_and(|id| {
            self.ask(
                id,
                "workspace/symbol",
                |server| server.capabilities().is_some_and(|c| c.folder_symbols),
                Purpose::FolderSymbols {
                    query: query.clone(),
                },
                |_, _| json!({ "query": query }),
            )
        });
        if let Some(picker) = &mut self.picker {
            picker.searching = asked;
        }
    }

    pub(super) fn folder_symbols_came(&mut self, id: ServerId, query: &str, result: &Value) {
        let Some(server) = self.lsp.server(id) else {
            return;
        };
        let encoding = server.encoding();
        let found = kod_lsp::found_symbols(result, &server.paths);
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.kind != PickerKind::FolderSymbols || picker.query.text != query {
            return;
        }
        let found = found
            .into_iter()
            .map(|symbol| FolderSymbol { symbol, encoding });
        let found: Vec<_> = found.collect();
        picker.choices = (0..found.len()).map(Choice::FolderSymbol).collect();
        picker.source = Source::Symbols(found.into());
        picker.active = 0;
        picker.searching = false;
    }

    pub fn go_to_symbol(&mut self, index: usize, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let Some(symbol) = doc.symbols.all.get(index) else {
            return;
        };
        let (id, encoding) = (doc.id, doc.symbols.encoding);
        let range = kod_lsp::Range {
            start: symbol.at,
            end: symbol.at,
        };
        self.remember_place();
        self.show(id, Some(Place { range, encoding }), tx);
    }

    pub fn go_to_folder_symbol(&mut self, found: &FolderSymbol, tx: &mut Tx) {
        let start = found.symbol.place.range.start;
        let place = Place {
            range: kod_lsp::Range { start, end: start },
            encoding: found.encoding,
        };
        self.remember_place();
        self.go_to(found.symbol.place.path.clone(), Some(place), tx);
    }
}

impl Doc {
    pub fn forget_symbols(&mut self) {
        self.symbols = Symbols::default();
        self.words = Words::default();
    }
}
