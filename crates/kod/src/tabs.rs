//! What tabs can do besides showing a file: closing several, and temporary tabs, which the next
//! file replaces.

use std::path::PathBuf;

use kod_core::command::Command;
use kod_core::layout::Side;
use rune::{El, PointerPress, Span, Tx};
use rune_kit::{Kit, Menu, MenuEntry, MenuItem};

use crate::app::{App, DocId, Place, Prompt};
use crate::online::shown_path;
use crate::view::shortcut;

/// A menu that a right click opened.
#[derive(Clone, Copy)]
pub struct ContextMenu {
    pub at: PointerPress,
    pub on: Target,
    /// The title of the menu in it that is open.
    pub submenu: Option<&'static str>,
}

impl ContextMenu {
    pub fn new(at: PointerPress, on: Target) -> Self {
        Self {
            at,
            on,
            submenu: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Tab(DocId),
    /// What is selected in the tree.
    Files,
    /// The text of the active document.
    Text(DocId),
    /// A commit in the graph, by its index.
    Commit(usize),
}

enum Item {
    Run(Command),
    Line,
    Menu(&'static str, &'static [Command]),
}

const TEXT_MENU: &[Item] = &[
    Item::Run(Command::GoToDefinition),
    Item::Run(Command::GoToTypeDefinition),
    Item::Run(Command::GoToImplementations),
    Item::Run(Command::GoToReferences),
    Item::Menu(
        "Peek",
        &[
            Command::PeekDefinition,
            Command::PeekTypeDefinition,
            Command::PeekImplementations,
            Command::PeekReferences,
        ],
    ),
    Item::Line,
    Item::Run(Command::FindReferences),
    Item::Run(Command::FindImplementations),
    Item::Menu(
        "Call Hierarchy",
        &[Command::ShowCallers, Command::ShowCalls],
    ),
    Item::Menu(
        "Type Hierarchy",
        &[Command::ShowSupertypes, Command::ShowSubtypes],
    ),
    Item::Line,
    Item::Run(Command::Rename),
    Item::Run(Command::SelectAllMatches),
    Item::Run(Command::Format),
    Item::Run(Command::FormatSelection),
    Item::Run(Command::FixProblem),
    Item::Run(Command::Refactor),
    Item::Run(Command::SourceAction),
    Item::Line,
    Item::Menu(
        "Git",
        &[
            Command::StageChange,
            Command::DiscardChange,
            Command::StageFile,
            Command::OpenChanges,
            Command::FileHistory,
            Command::ToggleLineAuthor,
            Command::OpenOnWeb,
            Command::CopyWebLink,
        ],
    ),
    Item::Line,
    Item::Run(Command::Cut),
    Item::Run(Command::Copy),
    Item::Run(Command::Paste),
    Item::Run(Command::SelectAll),
];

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
    Some(Command::SplitRight),
    Some(Command::SplitDown),
    Some(Command::MoveTab),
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

const COMMIT_MENU: &[Option<Command>] = &[
    Some(Command::BranchHere),
    None,
    Some(Command::CherryPick),
    Some(Command::RevertCommit),
    Some(Command::RebaseHere),
    Some(Command::EditFromHere),
    None,
    Some(Command::CopyCommitId),
];

impl App {
    /// Opens a file in a temporary tab, unless the settings say otherwise.
    pub fn glance_at(&mut self, path: PathBuf, place: Option<Place>) {
        self.open_file(path.clone(), place);
        if self.config.settings.temporary_tabs {
            self.glances.insert(path);
        }
    }

    /// Puts the caret where a right click was, unless that is in the selected text.
    pub fn point_at(&mut self, id: DocId, at: [f32; 2]) {
        let style = self.config.style;
        let Some(doc) = self.doc_mut(id) else { return };
        let (start, end) = doc.edit.range();
        let at = doc.byte_at(at, style).map(|(byte, _)| byte);
        if let Some(at) = at.filter(|at| start == end || !(start..=end).contains(at)) {
            doc.edit.clear_extra_carets();
            doc.edit.set_caret(at);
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
        let tabs: Vec<_> = self.tabs_in(self.panes.active).collect();
        let Some(own) = tabs.iter().position(|doc| doc.id == id) else {
            return Vec::new();
        };
        let docs = tabs.iter().enumerate();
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
            Command::MoveTab => self.can_move_tab(id),
            Command::SplitRight | Command::SplitDown => self.can_split(id),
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
            Command::MoveTab => self.move_tab(id, tx),
            Command::SplitRight => self.split(id, Side::Right, tx),
            Command::SplitDown => self.split(id, Side::Down, tx),
            Command::CopyPath => {
                if let Some(path) = self.doc(id).and_then(|doc| doc.path.as_ref()) {
                    tx.copy(shown_path(path));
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
    pub fn close_tabs(&mut self, mut ids: Vec<DocId>, tx: &mut Tx) {
        ids.retain(|id| !self.close_twin(*id, tx));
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
        docs.filter(|doc| self.would_lose(doc) && ids.contains(&doc.id))
            .count()
    }

    pub fn unsaved_closing(&self) -> usize {
        self.unsaved_in(&self.closing)
    }

    /// Saves the tabs that are being closed, one at a time, and closes those that are saved.
    pub fn continue_closing(&mut self, tx: &mut Tx) {
        // A save that was running before may end while the question is open.
        if self.prompt == Some(Prompt::CloseTabs) {
            return;
        }
        let mut unsaved = None;
        for id in std::mem::take(&mut self.closing) {
            let Some(doc) = self.doc(id) else { continue };
            if !self.would_lose(doc) && !doc.is_saving() {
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
            self.activate(id);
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
    let Some(ContextMenu { at, on, submenu }) = app.context else {
        return;
    };
    let mut menu = Menu::new("context")
        .at(at.x, at.y)
        .open(true)
        .on_close(|app: &mut App| app.context = None);
    if let Target::Tab(id) | Target::Text(id) = on {
        menu = menu.focus_return(app.editor_key(id));
    }
    let item = |command| command_item(app, command, on);
    let entries = match on {
        Target::Tab(_) => TAB_MENU,
        Target::Files => FILES_MENU,
        Target::Commit(_) => COMMIT_MENU,
        Target::Text(_) => &[],
    };
    for entry in entries {
        menu = match *entry {
            Some(command) => menu.item(item(command)),
            None => menu.separator(),
        };
    }
    let entries = match on {
        Target::Text(_) => TEXT_MENU,
        _ => &[],
    };
    for entry in entries {
        menu = match *entry {
            Item::Run(command) => menu.item(item(command)),
            Item::Line => menu.separator(),
            Item::Menu(title, commands) => {
                let inside = commands
                    .iter()
                    .map(|&command| MenuEntry::item(item(command)));
                menu.item(
                    MenuItem::new(title)
                        .key(title)
                        .submenu(inside.collect(), submenu == Some(title))
                        .on_submenu(move |app: &mut App, open| {
                            if let Some(menu) = &mut app.context {
                                menu.submenu = open.then_some(title);
                            }
                        }),
                )
            }
        };
    }
    menu.build_overlay(k, layer);
}

fn command_item(app: &App, command: Command, on: Target) -> MenuItem {
    let enabled = match on {
        Target::Tab(id) => app.can_run_on_tab(command, id),
        Target::Files => app.can_run_files(command),
        Target::Commit(at) => app.can_run_on_commit(command, at),
        Target::Text(_) => app.can_run(command),
    };
    MenuItem::new(command.title())
        .key(command.id())
        .shortcut(shortcut(command))
        .disabled(!enabled)
        .on_select_tx(move |app: &mut App, tx| {
            app.context = None;
            match on {
                Target::Tab(id) => app.run_on_tab(command, id, tx),
                Target::Files => app.run_files(command, tx),
                Target::Commit(at) => app.run_on_commit(command, at, tx),
                Target::Text(_) => app.run(command, tx),
            }
        })
}
