//! What git says about the open folder and the open files.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use kod_core::git::{self, Change, Changes, FileState, Operation, Stash, Status};
use kod_room::{Answer, Question};
use rune::{Color, Tx};
use rune_kit::Kit;

use crate::app::{App, DocId, Message};
use crate::online::is_remote;

/// Changes in larger files are not marked.
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct Git {
    pub head: String,
    /// The id of the current commit.
    pub commit: String,
    pub files: Rc<HashMap<String, FileState>>,
    /// `None` when the folder is in no repository.
    pub repo: Option<Repo>,
    /// Whether git has answered about the folder.
    pub known: bool,
    running: bool,
    /// Something changed while git was running.
    again: bool,
}

pub struct Repo {
    pub top: PathBuf,
    pub ahead: usize,
    pub behind: usize,
    pub changes: Changes,
    /// The branch on a remote.
    pub upstream: Option<String>,
    pub operation: Option<Operation>,
    pub stashes: Vec<Stash>,
}

/// The version of a file that git has.
#[derive(Default)]
pub struct Base {
    text: Option<String>,
    /// The text that was last compared.
    compared: Option<u64>,
}

impl Base {
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
}

impl App {
    /// Asks git about the folder and the open files again.
    pub fn refresh_git(&mut self) {
        // The files may have changed too.
        self.tell_own_room(kod_room::ToHost::Refresh);
        let root = self.root.clone().filter(|root| self.is_trusted(root));
        if root.is_some() && self.git.running {
            self.git.again = true;
            return;
        }
        let ids: Vec<_> = self.docs.iter().map(|doc| doc.id).collect();
        for id in ids {
            self.load_base(id);
        }
        let Some(root) = root else { return };
        self.git.running = true;
        self.check_helpers();
        self.spawn(move || Message::GitStatus {
            status: git::status(&root),
            root,
        });
    }

    pub fn git_status(&mut self, root: PathBuf, status: Option<Status>, tx: &mut Tx) {
        self.git.running = false;
        if std::mem::take(&mut self.git.again) || self.root.as_ref() != Some(&root) {
            self.refresh_git();
        }
        if self.root.as_ref() == Some(&root) {
            self.git.known = true;
            let mut status = status;
            let changes = status.as_mut().map(|s| std::mem::take(&mut s.changes));
            self.git.repo = status.as_ref().zip(changes).map(|(status, changes)| Repo {
                top: status.top.clone(),
                ahead: status.ahead,
                behind: status.behind,
                changes,
                upstream: status.upstream.clone(),
                operation: status.operation,
                stashes: status.stashes.clone(),
            });
            self.forget_helpers();
            let status = status.unwrap_or_default();
            let moved = self.git.commit != status.commit;
            self.git.commit = status.commit;
            if moved {
                for doc in &mut self.docs {
                    doc.authors.forget();
                }
            }
            self.scm.forget_rows();
            self.git.head = status.head;
            self.git.files = Rc::new(status.files);
            if self
                .git
                .repo
                .as_ref()
                .is_some_and(|r| r.operation.is_some())
            {
                self.close_rebase(tx);
            }
            self.reload_diffs(moved);
            self.load_graph();
        }
    }

    pub fn load_base(&mut self, id: DocId) {
        let path = self.doc(id).filter(|doc| doc.viewer.is_none());
        let path = path.and_then(|doc| doc.path.clone());
        if let Some(path) = path.clone().filter(|path| is_remote(path)) {
            // Without git, there is no answer to wait for.
            if self.git.repo.is_some() {
                let (deliver, file) = (self.deliver(), path.clone());
                self.ask_room(&path, Question::Base, move |_, answer| {
                    if let Answer::Base(text) = answer {
                        let path = file;
                        deliver(Message::GitBase { id, path, text });
                    }
                });
            }
            return;
        }
        if let Some(path) = path.filter(|path| self.is_trusted(path)) {
            self.spawn(move || Message::GitBase {
                id,
                text: git::base(&path),
                path,
            });
        }
    }

    pub fn git_base(&mut self, id: DocId, path: PathBuf, text: Option<String>) {
        if let Some(doc) = self.doc_mut(id)
            && doc.path.as_ref() == Some(&path)
            && doc.base.text != text
        {
            doc.base = Base {
                text,
                compared: None,
            };
        }
    }

    /// Compares the active document with git again if one of them changed.
    pub fn sync_changes(&mut self) -> bool {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return false;
        };
        let revision = Some(doc.edit.content_revision());
        if doc.base.compared == revision || !doc.has_rested() {
            return false;
        }
        doc.base.compared = revision;
        if doc.is_large() {
            let large = doc.base.text.as_ref().filter(|base| {
                let longest = base.len().max(doc.edit.text.len());
                longest <= MAX_BYTES
            });
            let texts = large.map(|base| (base.clone(), doc.edit.text.clone()));
            let id = doc.id;
            if let (Some((base, text)), Some(revision)) = (texts, revision) {
                self.spawn(move || Message::Marked {
                    id,
                    revision,
                    changes: git::changes(&base, &text),
                });
                return false;
            }
        }
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return false;
        };
        let changes = match &doc.base.text {
            Some(base) if base.len().max(doc.edit.text.len()) <= MAX_BYTES => {
                git::changes(base, &doc.edit.text)
            }
            _ => Vec::new(),
        };
        let changed = *doc.changes != *changes;
        if changed {
            doc.changes = changes.into();
        }
        changed
    }
}

impl App {
    /// The changes of a large text were found in the background.
    pub fn marked(&mut self, id: DocId, revision: u64, changes: Vec<Change>) {
        if let Some(doc) = self.doc_mut(id)
            && doc.edit.content_revision() == revision
        {
            doc.changes = changes.into();
        }
    }
}

/// The letter and the color for a file in the tree.
pub fn badge(state: FileState, k: &Kit) -> (&'static str, Color) {
    match state {
        FileState::Untracked => ("U", k.c.success.fg),
        FileState::Added => ("A", k.c.success.fg),
        FileState::Renamed => ("R", k.c.info.fg),
        FileState::Modified => ("M", k.c.info.fg),
        FileState::Deleted => ("D", k.c.danger.fg),
        FileState::Conflict => ("!", k.c.warning.fg),
    }
}
