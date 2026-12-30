//! Changes that a server makes for the user, in one file or many: renames, fixes and formatting.

use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use kod_core::{file, text};
use kod_lang::Tool;
use kod_lsp::{Action, Encoding, FileEdit};
use kod_rpc::{Launch, Paths};
use rune::Tx;
use serde_json::{Value, json};

use super::{Link, Purpose, Server, ServerId, apply_edits, bytes_of, word_at};
use crate::app::{App, Doc, DocId, Message};
use crate::lint::NOT_FOUND;
use crate::picker::{PickerKind, Source};

/// A file is saved as it is when formatting takes longer.
const FORMAT_TIMEOUT: Duration = Duration::from_secs(3);

/// The kinds of changes to ask for. Servers also offer to open web pages, which kod can't.
pub const ALL_ACTIONS: &[&str] = &[
    "quickfix",
    "refactor",
    "source.addTest",
    "source.fixAll",
    "source.organizeImports",
];

pub const REFACTORS: &[&str] = &["refactor"];
pub const SOURCE_ACTIONS: &[&str] = &["source.addTest", "source.fixAll", "source.organizeImports"];

/// The texts of the open documents when a server was asked.
pub type Revisions = Vec<(DocId, u64)>;

/// The changes a server offers.
pub struct Offers {
    server: ServerId,
    revisions: Revisions,
    pub actions: Vec<Action>,
}

impl App {
    pub(super) fn revisions(&self) -> Revisions {
        let docs = self.docs.iter();
        docs.map(|doc| (doc.id, doc.edit.content_revision()))
            .collect()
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
    /// `only` has the kinds to ask for.
    pub fn find_actions(&mut self, only: &'static [&'static str]) {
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
                        "only": only,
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
        } else if !self.has_dialog() {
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
            || self.change_files(offers.server, &action.edit, Some(&offers.revisions), None);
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
    /// when an open file is no longer what the server saw. Returns whether it made them. `agent` is
    /// who asked for them, if it was not the user.
    pub(super) fn change_files(
        &mut self,
        id: ServerId,
        edit: &Value,
        revisions: Option<&Revisions>,
        agent: Option<&str>,
    ) -> bool {
        let Some(server) = self.lsp.server(id) else {
            return false;
        };
        let Some(files) = kod_lsp::workspace_edit(edit, &server.paths) else {
            self.notice = Some("kod can't create, move or delete files for a server yet".into());
            return false;
        };
        let encoding = server.encoding();
        // Those of a room name versions that are not known here.
        let is_remote = matches!(server.link, Link::Room(_));
        let fits = self.docs.iter();
        let fits = fits.filter(|doc| self.fits_offer(id, doc) == Some(true));
        let fits: Vec<_> = fits.map(|doc| doc.id).collect();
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
                _ if fits.contains(&doc.id) => true,
                _ if is_remote => false,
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
                let mut edits = bytes_of(file.edits, &doc.edit.text, encoding);
                match agent {
                    Some(agent) => {
                        edits.sort_by_key(|(range, _)| (range.start, range.end));
                        doc.apply_for_agent(agent, edits);
                    }
                    None => doc.apply(edits),
                }
            }
        }
        if is_remote && !closed.is_empty() {
            self.change_in_room(id, closed);
        } else if !closed.is_empty() {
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
        if let Some(server) = self.lsp.server(id)
            && let Link::Own(client) = &server.link
        {
            let changes = written.iter().map(|path| {
                // 2 means changed.
                json!({ "uri": server.paths.to_uri(path), "type": 2 })
            });
            let changes = json!({ "changes": changes.collect::<Vec<_>>() });
            let method = "workspace/didChangeWatchedFiles";
            client.notify(method, changes);
        }
        self.notice = error;
        self.refresh_git();
    }

    pub fn format(&mut self) {
        let Some(id) = self.active else { return };
        if !self.start_format(id) {
            self.notice = Some("There is no formatter for this file".into());
        }
    }

    pub fn can_format(&self) -> bool {
        self.server_can(|server| server.formatting)
            || self
                .active
                .is_some_and(|id| self.formatter_for(id).is_some())
    }

    pub fn format_selection(&mut self) {
        let Some(doc) = self.active_doc() else { return };
        let (id, (start, end)) = (doc.id, doc.edit.range());
        let revision = doc.edit.content_revision();
        let asked = self.ask(
            id,
            "textDocument/rangeFormatting",
            |server| server.capabilities().is_some_and(|c| c.range_formatting),
            Purpose::Format { revision },
            |server, doc| {
                let range =
                    kod_lsp::Range::from_bytes(&doc.edit.text, start..end, server.encoding());
                let mut params = format_params(server, doc);
                params["range"] = json!(range);
                params
            },
        );
        if !asked {
            self.notice = Some("No language server can format a part of this file".into());
        }
    }

    /// The formatter in the settings of the document's language, with where it runs.
    fn formatter_for(&self, id: DocId) -> Option<(Tool, PathBuf, PathBuf)> {
        let doc = self.doc(id)?;
        let tool = doc.language.as_ref()?.formatter.clone()?;
        let (path, root) = (doc.path.clone()?, doc.project.clone()?);
        // It can be a program of the project.
        self.is_trusted(&root).then_some((tool, path, root))
    }

    /// Runs the formatter of the language, or asks a server. Returns whether there is one.
    fn start_format(&mut self, id: DocId) -> bool {
        let Some((tool, path, root)) = self.formatter_for(id) else {
            return self.ask_format(id);
        };
        let Some(doc) = self.doc(id) else {
            return false;
        };
        let (text, revision) = (doc.edit.text.clone(), doc.edit.content_revision());
        self.spawn(move || Message::Formatted {
            id,
            revision,
            result: run_formatter(&tool, &path, root, text),
        });
        true
    }

    pub fn formatter_done(
        &mut self,
        id: DocId,
        revision: u64,
        result: Result<Option<String>, String>,
    ) {
        let saving = self.doc(id).is_some_and(|doc| doc.formatting.is_some());
        match result {
            Ok(Some(new)) => {
                if let Some(doc) = self.doc_mut(id)
                    && doc.edit.content_revision() == revision
                {
                    let edits = text::edits(&doc.edit.text, &new);
                    if !edits.is_empty() {
                        doc.apply(edits);
                    }
                }
            }
            // It is not installed.
            Ok(None) => {
                if self.ask_format(id) {
                    return;
                }
                if !saving {
                    self.notice = Some("The formatter for this file is not installed".into());
                }
            }
            // Saving a file with a mistake in it is not a reason to complain.
            Err(e) if !saving => self.notice = Some(format!("Could not format the file: {e}")),
            Err(_) => {}
        }
        self.save_formatted(id);
    }

    /// Formats a document that is about to be saved. Returns a number for this time if saving has to
    /// wait. Then [`App::save_formatted`] saves it.
    pub fn format_first(&mut self, id: DocId) -> Option<u64> {
        if !self.config.settings.format_on_save || !self.start_format(id) {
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
            format_params,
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

fn format_params(server: &Server, doc: &Doc) -> Value {
    let indent = doc.indent();
    json!({
        "textDocument": { "uri": server.uri(doc) },
        "options": {
            "tabSize": indent.width,
            "insertSpaces": indent.style == kod_lang::IndentStyle::Space,
        },
    })
}

/// Returns the new text, or `None` when the formatter is not installed.
fn run_formatter(
    tool: &Tool,
    file: &Path,
    root: PathBuf,
    text: String,
) -> Result<Option<String>, String> {
    let own = Paths::for_root(&root).to_program(file);
    let args = tool.args.iter().map(|arg| arg.replace("${file}", &own));
    let launch = Launch {
        command: tool.command.clone(),
        args: args.collect(),
        root,
    };
    let was_empty = text.trim().is_empty();
    let output = match launch.run_with(text) {
        Ok(output) if output.status.code() == Some(NOT_FOUND) => return Ok(None),
        Ok(output) => output,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !output.status.success() {
        let line = output.errors.lines().find(|line| !line.trim().is_empty());
        return Err(line.unwrap_or("the formatter failed").trim().to_owned());
    }
    if output.output.is_empty() && !was_empty {
        return Err("the formatter wrote nothing".into());
    }
    Ok(Some(output.output.replace("\r\n", "\n")))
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
