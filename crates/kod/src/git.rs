//! What git says about the open folder and the open files.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use kod_core::git::{self, FileState, Status};
use rune::Color;
use rune_kit::Kit;

use crate::app::{App, DocId, Message};

/// Changes in larger files are not marked.
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct Git {
    pub head: String,
    pub files: Rc<HashMap<String, FileState>>,
    running: bool,
    /// Something changed while git was running.
    again: bool,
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
        let ids: Vec<_> = self.docs.iter().map(|doc| doc.id).collect();
        for id in ids {
            self.load_base(id);
        }
        let Some(root) = self.root.clone().filter(|root| self.is_trusted(root)) else {
            return;
        };
        if self.git.running {
            self.git.again = true;
            return;
        }
        self.git.running = true;
        self.spawn(move || Message::GitStatus {
            status: git::status(&root),
            root,
        });
    }

    pub fn git_status(&mut self, root: PathBuf, status: Option<Status>) {
        self.git.running = false;
        if std::mem::take(&mut self.git.again) || self.root.as_ref() != Some(&root) {
            self.refresh_git();
        }
        if self.root.as_ref() == Some(&root) {
            let status = status.unwrap_or_default();
            self.git.head = status.head;
            self.git.files = Rc::new(status.files);
        }
    }

    pub fn load_base(&mut self, id: DocId) {
        let path = self.doc(id).and_then(|doc| doc.path.clone());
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
        if doc.base.compared == revision {
            return false;
        }
        doc.base.compared = revision;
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
