//! What tabs can do besides showing a file: closing several, and temporary tabs, which the next
//! file replaces.

use std::path::PathBuf;

use kod_core::command::Command;
use rune::{El, PointerPress, Span, Tx};
use rune_kit::{Kit, Menu, MenuItem};

use crate::app::{App, DocId, Place, Prompt, editor_key};
use crate::view::shortcut;

/// A menu that a right click opened.
#[derive(Clone, Copy)]
pub struct ContextMenu {
    pub at: PointerPress,
    pub on: Target,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Tab(DocId),
    /// What is selected in the tree.
    Files,
}

/// `None` is a line between two groups.
const TAB_MENU: &[Option<Command>] = &[
    Some(Command::CloseTab),
    Some(Command::CloseOtherTabs),
    Some(Command::CloseTabsRight),
    Some(Command::CloseTabsLeft),
    Some(Command::CloseSavedTabs),
    Some(Command::CloseAllTabs),
    None,
    Some(Command::KeepTab),
    None,
    Some(Command::CopyPath),
    Some(Command::CopyRelativePath),
];

const FILES_MENU: &[Option<Command>] = &[
    Some(Command::NewFileHere),
    Some(Command::NewFolder),
    None,
    Some(Command::CutFiles),
    Some(Command::CopyFiles),
    Some(Command::PasteFiles),
    None,
    Some(Command::RenameFile),
    Some(Command::DeleteFiles),
    None,
    Some(Command::RevealFile),
];

impl App {
    /// Opens a file in a temporary tab, unless the settings say otherwise.
    pub fn glance_at(&mut self, path: PathBuf, place: Option<Place>) {
        self.open_file(path.clone(), place);
        if self.config.settings.temporary_tabs {
            self.glances.insert(path);
        }
    }

    /// Makes a temporary tab stay.
    pub fn keep_tab(&mut self, id: DocId) {
        if let Some(doc) = self.doc_mut(id) {
            doc.temporary = false;
        }
    }

    /// The tabs that a command would close, when it is run on the tab `id`.
    fn tabs_to_close(&self, command: Command, id: DocId) -> Vec<DocId> {
        let Some(own) = self.docs.iter().position(|doc| doc.id == id) else {
            return Vec::new();
        };
        let docs = self.docs.iter().enumerate();
        let closes = docs.filter(|(at, doc)| match command {
            Command::CloseTab => *at == own,
            Command::CloseOtherTabs => *at != own,
            Command::CloseTabsRight => *at > own,
            Command::CloseTabsLeft => *at < own,
            Command::CloseSavedTabs => !doc.dirty,
            Command::CloseAllTabs => true,
            _ => false,
        });
        closes.map(|(_, doc)| doc.id).collect()
    }

    pub fn can_run_on_tab(&self, command: Command, id: DocId) -> bool {
        let Some(doc) = self.doc(id) else {
            return false;
        };
        match command {
            Command::KeepTab => doc.temporary,
            Command::CopyPath => doc.path.is_some(),
            Command::CopyRelativePath => self.relative_path(id).is_some(),
            _ => !self.tabs_to_close(command, id).is_empty(),
        }
    }

    fn relative_path(&self, id: DocId) -> Option<String> {
        let path = self.doc(id)?.path.as_ref()?;
        let path = path.strip_prefix(self.root.as_ref()?).ok()?;
        Some(path.display().to_string())
    }

    pub fn run_on_tab(&mut self, command: Command, id: DocId, tx: &mut Tx) {
        match command {
            Command::CloseTab => self.close(id, tx),
            Command::KeepTab => self.keep_tab(id),
            Command::CopyPath => {
                if let Some(path) = self.doc(id).and_then(|doc| doc.path.as_ref()) {
                    tx.copy(path.display().to_string());
                }
            }
            Command::CopyRelativePath => {
                if let Some(path) = self.relative_path(id) {
                    tx.copy(path);
                }
            }
            _ => self.close_tabs(self.tabs_to_close(command, id), tx),
        }
    }

    /// Closes several tabs, after asking once about all that are not saved.
    pub fn close_tabs(&mut self, ids: Vec<DocId>, tx: &mut Tx) {
        let asks = self.unsaved_in(&ids) > 0;
        self.closing = ids;
        if asks {
            self.prompt = Some(Prompt::CloseTabs);
        } else {
            self.continue_closing(tx);
        }
    }

    fn unsaved_in(&self, ids: &[DocId]) -> usize {
        let docs = self.docs.iter();
        docs.filter(|doc| doc.dirty && ids.contains(&doc.id))
            .count()
    }

    pub fn unsaved_closing(&self) -> usize {
        self.unsaved_in(&self.closing)
    }

    /// Saves the tabs that are being closed, one at a time, and closes those that are saved.
    pub fn continue_closing(&mut self, tx: &mut Tx) {
        let mut unsaved = None;
        for id in std::mem::take(&mut self.closing) {
            let Some(doc) = self.doc(id) else { continue };
            if !doc.dirty && !doc.is_saving() {
                self.remove(id, tx);
                continue;
            }
            if doc.is_saving() {
                unsaved = Some(None);
            } else if unsaved.is_none() {
                unsaved = Some(Some(id));
            }
            self.closing.push(id);
        }
        if let Some(Some(id)) = unsaved {
            self.active = Some(id);
            self.save(id, tx);
        }
    }
}

/// Shows that a tab is temporary.
pub fn slant(of: &mut El, name: &str) {
    let span = Span::new(0, name.len()).italic();
    *of = std::mem::replace(of, rune::el()).spans(vec![span]);
    of.children.iter_mut().for_each(|child| slant(child, name));
}

pub fn context_menu(app: &App, k: &Kit, layer: &mut Vec<El>) {
    let Some(ContextMenu { at, on }) = app.context else {
        return;
    };
    let mut menu = Menu::new("context")
        .at(at.x, at.y)
        .open(true)
        .on_close(|app: &mut App| app.context = None);
    if let Target::Tab(id) = on {
        menu = menu.focus_return(editor_key(id));
    }
    let entries = match on {
        Target::Tab(_) => TAB_MENU,
        Target::Files => FILES_MENU,
    };
    for entry in entries {
        let Some(command) = *entry else {
            menu = menu.separator();
            continue;
        };
        let enabled = match on {
            Target::Tab(id) => app.can_run_on_tab(command, id),
            Target::Files => app.can_run_files(command),
        };
        menu = menu.item(
            MenuItem::new(command.title())
                .key(command.id())
                .shortcut(shortcut(command))
                .disabled(!enabled)
                .on_select_tx(move |app: &mut App, tx| {
                    app.context = None;
                    match on {
                        Target::Tab(id) => app.run_on_tab(command, id, tx),
                        Target::Files => app.run_files(command, tx),
                    }
                }),
        );
    }
    menu.build_overlay(k, layer);
}
