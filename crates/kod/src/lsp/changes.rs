//! Changes that a server makes for the user, in one file or many: renames, fixes and formatting.
//! Also the places where a name is used.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use kod_core::file;
use kod_lsp::{Action, Encoding, FileEdit};
use rune::Tx;
use serde_json::{Value, json};

use super::{Purpose, Server, ServerId, apply_edits, bytes_of, word_at};
use crate::app::{App, Doc, DocId, Message, Place};
use crate::picker::{PickerKind, Source};

/// A file is saved as it is when formatting takes longer.
const FORMAT_TIMEOUT: Duration = Duration::from_secs(3);

/// The kinds of changes to ask for. Servers also offer to open web pages, which kod can't.
const ACTIONS: &[&str] = &[
    "quickfix",
    "refactor",
    "source.addTest",
    "source.fixAll",
    "source.organizeImports",
];

/// The texts of the open documents when a server was asked.
pub type Revisions = Vec<(DocId, u64)>;

/// A place where a name is used.
#[derive(Clone, Debug)]
pub struct Reference {
    pub path: PathBuf,
    pub range: kod_lsp::Range,
    pub encoding: Encoding,
    /// The line it is in.
    pub line: String,
}

/// The changes a server offers.
pub struct Offers {
    server: ServerId,
    revisions: Revisions,
    pub actions: Vec<Action>,
}

impl App {
    fn revisions(&self) -> Revisions {
        let docs = self.docs.iter();
        docs.map(|doc| (doc.id, doc.edit.content_revision()))
            .collect()
    }

    pub fn find_references(&mut self) {
        let Some(doc) = self.active_doc() else { return };
        let (id, caret) = (doc.id, doc.edit.focus);
        let asked = self.ask(
            id,
            "textDocument/references",
            |server| server.capabilities().is_some_and(|c| c.references),
            Purpose::References,
            |server, doc| {
                let mut params = server.position(doc, caret);
                params["context"] = json!({ "includeDeclaration": true });
                params
            },
        );
        if !asked {
            self.notice = Some("No language server can find references here".into());
        }
    }

    pub(super) fn references_came(&mut self, server: ServerId, result: &Value) {
        let Some(server) = self.lsp.server(server) else {
            return;
        };
        let (paths, encoding) = (server.paths.clone(), server.encoding());
        let mut places = kod_lsp::locations(result, &paths);
        if places.is_empty() {
            self.notice = Some("No references found".into());
            return;
        }
        places.sort_by(|a, b| (&a.path, a.range.start).cmp(&(&b.path, b.range.start)));
        places.dedup();
        let open = |doc: &&Doc| {
            let path = doc.path.as_deref();
            path.is_some_and(|path| places.iter().any(|place| paths.same(path, &place.path)))
        };
        let open = self.docs.iter().filter(open);
        let open: Vec<_> = open
            .filter_map(|doc| Some((doc.path.clone()?, doc.edit.text.clone())))
            .collect();
        self.spawn(move || {
            let mut current: Option<(PathBuf, String)> = None;
            let mut found = Vec::new();
            for place in places {
                if current.as_ref().is_none_or(|(path, _)| *path != place.path) {
                    let mut open = open.iter();
                    let text = match open.find(|(path, _)| paths.same(path, &place.path)) {
                        Some((_, text)) => text.clone(),
                        None => file::load(&place.path).map_or(String::new(), |l| l.text),
                    };
                    current = Some((place.path.clone(), text));
                }
                let text = current.as_ref().map_or("", |(_, text)| text);
                let line = text.split('\n').nth(place.range.start.line as usize);
                found.push(Reference {
                    path: place.path,
                    range: place.range,
                    encoding,
                    line: line.unwrap_or_default().trim().chars().take(200).collect(),
                });
            }
            Message::References(found)
        });
    }

    pub fn show_references(&mut self, found: Vec<Reference>, tx: &mut Tx) {
        if self.picker.is_none() && self.prompt.is_none() {
            let source = Source::References(found.into());
            self.open_picker_with(PickerKind::References, source, "", tx);
        }
    }

    pub fn go_to_reference(&mut self, reference: Reference, tx: &mut Tx) {
        self.remember_place();
        let place = Some(Place {
            range: reference.range,
            encoding: reference.encoding,
        });
        self.go_to(reference.path, place, tx);
    }

    /// Asks for the new name of what is at the caret.
    pub fn start_rename(&mut self, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let word = word_at(&doc.edit.text, doc.edit.focus);
        let word = doc.edit.text.get(word).unwrap_or_default().trim();
        let servers = &mut self.lsp.servers.iter();
        let can = |server: &Server| {
            server.serves(doc.id) && server.capabilities().is_some_and(|c| c.rename)
        };
        if word.is_empty() || !servers.any(can) {
            self.notice = Some("No language server can rename this".into());
            return;
        }
        let word = word.to_owned();
        let source = Source::Name(word.as_str().into());
        self.open_picker_with(PickerKind::Rename, source, &word, tx);
    }

    pub fn rename(&mut self, name: String) {
        let Some(doc) = self.active_doc() else { return };
        let (id, caret) = (doc.id, doc.edit.focus);
        let revisions = self.revisions();
        self.ask(
            id,
            "textDocument/rename",
            |server| server.capabilities().is_some_and(|c| c.rename),
            Purpose::Rename { revisions },
            |server, doc| {
                let mut params = server.position(doc, caret);
                params["newName"] = name.into();
                params
            },
        );
    }

    /// Asks for fixes and other changes for the selected text.
    pub fn find_actions(&mut self) {
        let Some(doc) = self.active_doc() else { return };
        let (id, (start, end)) = (doc.id, doc.edit.range());
        let revisions = self.revisions();
        let asked = self.ask(
            id,
            "textDocument/codeAction",
            |server| server.capabilities().is_some_and(|c| c.actions),
            Purpose::Actions { revisions },
            |server, doc| {
                let range =
                    |bytes| kod_lsp::Range::from_bytes(&doc.edit.text, bytes, server.encoding());
                let near = |mark: &&super::Mark| {
                    mark.origin == super::Origin::Server(server.id)
                        && mark.range.start <= end
                        && start <= mark.range.end
                };
                let problems = doc.marks.iter().filter(near).map(|mark| {
                    // The text may have moved since the server found the problem.
                    let mut problem = mark.raw.clone();
                    problem["range"] = json!(range(mark.range.clone()));
                    problem
                });
                json!({
                    "textDocument": { "uri": server.uri(doc) },
                    "range": range(start..end),
                    "context": {
                        "diagnostics": problems.collect::<Vec<_>>(),
                        "only": ACTIONS,
                        "triggerKind": 1,
                    },
                })
            },
        );
        if !asked {
            self.notice = Some("No language server can change this file".into());
        }
    }

    pub(super) fn actions_came(
        &mut self,
        server: ServerId,
        revisions: Revisions,
        result: &Value,
        tx: &mut Tx,
    ) {
        let actions = kod_lsp::actions(result);
        if actions.is_empty() {
            self.notice = Some("There is nothing to fix or change here".into());
        } else if self.picker.is_none() && self.prompt.is_none() {
            let offers = Offers {
                server,
                revisions,
                actions,
            };
            let source = Source::Offers(Rc::new(offers));
            self.open_picker_with(PickerKind::Actions, source, "", tx);
        }
    }

    pub fn run_action(&mut self, offers: &Offers, index: usize) {
        let (Some(action), Some(id)) = (offers.actions.get(index), self.active) else {
            return;
        };
        let made = action.edit.is_null()
            || self.change_files(offers.server, &action.edit, Some(&offers.revisions));
        if let Some(command) = action.command.clone().filter(|_| made) {
            self.ask(
                id,
                "workspace/executeCommand",
                |server| server.id == offers.server,
                Purpose::Command,
                |_, _| command,
            );
        }
    }

    /// Makes a server's changes: to open files in the editor, and to others on disk. Makes none
    /// when an open file is no longer what the server saw. Returns whether it made them.
    pub(super) fn change_files(
        &mut self,
        id: ServerId,
        edit: &Value,
        revisions: Option<&Revisions>,
    ) -> bool {
        let Some(server) = self.lsp.server(id) else {
            return false;
        };
        let Some(files) = kod_lsp::workspace_edit(edit, &server.paths) else {
            self.notice = Some("kod can't create, move or delete files for a server yet".into());
            return false;
        };
        let encoding = server.encoding();
        let mut open: Vec<(DocId, FileEdit)> = Vec::new();
        let mut closed = Vec::new();
        for file in files {
            let is_same = |doc: &&Doc| {
                let path = doc.path.as_deref();
                path.is_some_and(|path| server.paths.same(path, &file.path))
            };
            let Some(doc) = self.docs.iter().find(is_same) else {
                closed.push(file);
                continue;
            };
            let now = doc.edit.content_revision();
            let seen = server.open.get(&doc.id);
            let current = match (file.version, seen) {
                (Some(version), Some(seen)) => (seen.version, seen.revision) == (version, now),
                _ => revisions.is_none_or(|all| all.contains(&(doc.id, now))),
            };
            if !current {
                self.notice = Some(format!("{} has changed, so try again", doc.name()));
                return false;
            }
            open.push((doc.id, file));
        }
        for (id, file) in open {
            if let Some(doc) = self.doc_mut(id) {
                let edits = bytes_of(file.edits, &doc.edit.text, encoding);
                doc.apply(edits);
            }
        }
        if !closed.is_empty() {
            self.spawn(move || {
                let mut written = Vec::new();
                let result = write_files(closed, encoding, &mut written);
                Message::FilesChanged {
                    server: id,
                    written,
                    error: result.err(),
                }
            });
        }
        true
    }

    pub fn files_changed(&mut self, id: ServerId, written: Vec<PathBuf>, error: Option<String>) {
        if let Some(server) = self.lsp.server(id) {
            let changes = written.iter().map(|path| {
                // 2 means changed.
                json!({ "uri": server.paths.to_uri(path), "type": 2 })
            });
            let changes = json!({ "changes": changes.collect::<Vec<_>>() });
            let method = "workspace/didChangeWatchedFiles";
            server.client.notify(method, changes);
        }
        self.notice = error;
        self.refresh_git();
    }

    pub fn format(&mut self) {
        let Some(id) = self.active else { return };
        if !self.ask_format(id) {
            self.notice = Some("No language server can format this file".into());
        }
    }

    /// Formats a document that is about to be saved. Returns a number for this time if saving has to
    /// wait. Then [`App::save_formatted`] saves it.
    pub fn format_first(&mut self, id: DocId) -> Option<u64> {
        if !self.config.format_on_save || !self.ask_format(id) {
            return None;
        }
        let formatting = self.take_id();
        self.spawn_after(FORMAT_TIMEOUT, move || Message::FormatTimedOut {
            id,
            formatting,
        });
        Some(formatting)
    }

    fn ask_format(&mut self, id: DocId) -> bool {
        let Some(doc) = self.doc(id) else {
            return false;
        };
        let revision = doc.edit.content_revision();
        self.ask(
            id,
            "textDocument/formatting",
            |server| server.capabilities().is_some_and(|c| c.formatting),
            Purpose::Format { revision },
            |server, doc| {
                let indent = doc.indent();
                json!({
                    "textDocument": { "uri": server.uri(doc) },
                    "options": {
                        "tabSize": indent.width,
                        "insertSpaces": indent.style == kod_lang::IndentStyle::Space,
                    },
                })
            },
        )
    }

    pub(super) fn formatted(
        &mut self,
        id: DocId,
        revision: u64,
        result: &Value,
        encoding: Encoding,
    ) {
        let Some(doc) = self.doc_mut(id) else { return };
        if doc.edit.content_revision() == revision {
            let edits = kod_lsp::text_edits(result);
            let edits = bytes_of(edits, &doc.edit.text, encoding);
            if !edits.is_empty() {
                doc.apply(edits);
            }
        }
    }
}

/// Changes files on disk. Reads all of them first, so that a missing one leaves the others alone.
fn write_files(
    files: Vec<FileEdit>,
    encoding: Encoding,
    written: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let mut changed = Vec::new();
    for file in files {
        let failed = |e| format!("Could not change {}: {e}", file.path.display());
        let loaded = file::load(&file.path).map_err(|e| failed(e.to_string()))?;
        if loaded.stamp.is_none() {
            return Err(failed("it does not exist".into()));
        }
        let mut edit = rune::TextEdit::new(loaded.text.clone());
        apply_edits(&mut edit, bytes_of(file.edits, &loaded.text, encoding));
        changed.push((file.path, edit.text.clone(), loaded.format, loaded.stamp));
    }
    for (path, text, format, stamp) in changed {
        file::save(&path, &text, format, stamp, false).map_err(|e| {
            let reason = match e {
                file::SaveError::Changed => "it has just changed on disk".into(),
                file::SaveError::Io(e) => e.to_string(),
            };
            format!("Could not change {}: {reason}", path.display())
        })?;
        written.push(path);
    }
    Ok(())
}
