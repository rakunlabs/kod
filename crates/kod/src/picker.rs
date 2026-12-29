//! The window that finds files, commands, lines and text in the folder.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use kod_core::command::Command;
use kod_core::git::Commit;
use kod_core::git::repo::Branch;
use kod_core::modal::ex::Ex;
use kod_core::search::{self, Match, Matches, Query};
use kod_room::Invite;
use rune::{Key, KeyEvent, TextEdit, Tx};

use crate::app::{App, Message, Place};
use crate::find::FOLDER_REPLACE_KEY;
use crate::history::Start;
use crate::lsp::{FolderSymbol, Offers, Reference, What};
use crate::theme;

const MAX_FILES: usize = 200;
/// How long typing has to pause before a folder search starts.
const SEARCH_DELAY: Duration = Duration::from_millis(120);
const PAGE: isize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKind {
    Files,
    /// Those that were open before.
    Folders,
    Commands,
    Line,
    Search,
    Themes,
    Languages,
    Fonts,
    TerminalFonts,
    References,
    /// The functions, types and the like of the file.
    Symbols,
    /// Those of the project, which a server searches.
    FolderSymbols,
    /// The commits that changed a file.
    History,
    Branches,
    NewBranch,
    /// The branch to merge into the current one.
    Merge,
    /// The branch to put the current one on.
    Rebase,
    /// The message for changes that are put aside.
    Stash,
    Rename,
    /// The link to a room.
    JoinRoom,
    Actions,
    /// When a breakpoint stops.
    Condition,
    /// A command after a colon, as in Vim.
    Ex,
    /// What to select, as in Helix.
    Pattern {
        split: bool,
    },
}

/// What a picker needs besides its query.
#[derive(Clone, Default)]
pub enum Source {
    #[default]
    None,
    References(What, Rc<[Reference]>),
    Symbols(Rc<[FolderSymbol]>),
    Commits(PathBuf, Rc<[Commit]>),
    Branches(Rc<[Branch]>),
    /// The name to replace.
    Name(Rc<str>),
    Offers(Rc<Offers>),
    Fonts(Rc<[String]>),
    Folders(Rc<[PathBuf]>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    File(String),
    /// An index in [`Source::Folders`].
    Folder(usize),
    Command(Command),
    /// A line, and a column in characters. Both count from 0.
    Line(usize, usize),
    Match(Match),
    /// An index in [`theme::all`].
    Theme(usize),
    /// `None` for the one that fits the name of the file, and an empty name for plain text.
    Language(Option<String>),
    /// An index in [`Source::Fonts`].
    Font(usize),
    /// An index in [`Source::References`].
    Reference(usize),
    /// An index in the symbols of the document.
    Symbol(usize),
    /// An index in [`Source::Symbols`].
    FolderSymbol(usize),
    /// An index in [`Source::Commits`].
    Commit(usize),
    /// An index in [`Source::Branches`].
    Branch(usize),
    /// The name of a new one.
    NewBranch(String),
    /// The message, or nothing.
    Stash(String),
    /// The new name.
    Rename(String),
    /// An index in [`Source::Offers`].
    Action(usize),
    Condition(String),
    Join(String),
    Ex(Ex),
    Pattern(String),
}

pub struct Picker {
    pub kind: PickerKind,
    pub source: Source,
    pub query: TextEdit,
    pub choices: Rc<[Choice]>,
    pub active: usize,
    pub searching: bool,
    pub truncated: bool,
    /// The query is not a regular expression.
    pub mistake: bool,
}

impl App {
    pub fn open_picker(&mut self, kind: PickerKind, tx: &mut Tx) {
        let mut query = String::new();
        if kind == PickerKind::Search
            && let Some(doc) = self.active_doc()
            && !doc.edit.selected().contains('\n')
        {
            query = doc.edit.selected().to_owned();
        }
        self.open_picker_with(kind, Source::None, &query, tx);
    }

    /// Opens a picker with `query` selected in it.
    pub fn open_picker_with(&mut self, kind: PickerKind, source: Source, query: &str, tx: &mut Tx) {
        let mut query = TextEdit::new(query);
        query.set_selection(0, query.text.len());
        self.picker = Some(Picker {
            kind,
            source,
            query,
            choices: Rc::new([]),
            active: 0,
            searching: false,
            truncated: false,
            mistake: false,
        });
        self.update_picker();
        tx.focus_when_shown("picker-query", false);
    }

    pub fn close_picker(&mut self, tx: &mut Tx) {
        self.picker = None;
        self.search_generation.fetch_add(1, Ordering::Relaxed);
        self.focus_editor(tx);
    }

    /// Lists what matches the query.
    pub fn update_picker(&mut self) {
        let Some(picker) = &self.picker else { return };
        let query = picker.query.text.clone();
        let choices = match picker.kind {
            PickerKind::Files => search::fuzzy(&self.paths, &query, MAX_FILES)
                .into_iter()
                .map(|index| Choice::File(self.paths[index].clone()))
                .collect(),
            PickerKind::Folders => {
                let Source::Folders(folders) = &picker.source else {
                    return;
                };
                let names: Vec<_> = folders.iter().map(|f| f.display().to_string()).collect();
                let found = search::fuzzy(&names, &query, names.len());
                found.into_iter().map(Choice::Folder).collect()
            }
            PickerKind::Commands => {
                let commands: Vec<_> = Command::ALL
                    .iter()
                    .filter(|&&c| c != Command::ShowCommands)
                    .collect();
                let titles: Vec<_> = commands.iter().map(|command| command.title()).collect();
                let found = search::fuzzy(&titles, &query, titles.len());
                found
                    .into_iter()
                    .map(|index| Choice::Command(*commands[index]))
                    .collect()
            }
            PickerKind::Themes => {
                let names: Vec<_> = theme::all().iter().map(|theme| &theme.name).collect();
                let found = search::fuzzy(&names, &query, names.len());
                found.into_iter().map(Choice::Theme).collect()
            }
            PickerKind::Languages => {
                let all = self.languages.all();
                let names = all
                    .into_iter()
                    .map(|(_, language)| Some(language.name.clone()));
                let first = [None, Some(String::new())];
                let all: Vec<_> = first.into_iter().chain(names).collect();
                let titles: Vec<_> = all
                    .iter()
                    .map(|name| language_title(name.as_deref()))
                    .collect();
                let found = search::fuzzy(&titles, &query, titles.len()).into_iter();
                found
                    .map(|index| Choice::Language(all[index].clone()))
                    .collect()
            }
            PickerKind::Fonts | PickerKind::TerminalFonts => {
                let Source::Fonts(names) = &picker.source else {
                    return;
                };
                let found = search::fuzzy(names, &query, names.len());
                found.into_iter().map(Choice::Font).collect()
            }
            PickerKind::References => {
                let Source::References(_, list) = &picker.source else {
                    return;
                };
                let row = |r: &Reference| format!("{} {}", r.path.display(), r.line);
                let rows: Vec<_> = list.iter().map(row).collect();
                let found = search::fuzzy(&rows, &query, rows.len());
                found.into_iter().map(Choice::Reference).collect()
            }
            PickerKind::Symbols => {
                let symbols = self.active_doc().map_or(&[][..], |doc| doc.symbols.all());
                let names: Vec<_> = symbols.iter().map(|symbol| &symbol.name).collect();
                let found = search::fuzzy(&names, &query, names.len());
                found.into_iter().map(Choice::Symbol).collect()
            }
            PickerKind::FolderSymbols => return self.search_symbols(query),
            PickerKind::History => {
                let Source::Commits(_, list) = &picker.source else {
                    return;
                };
                let row = |c: &Commit| format!("{} {} {} {}", c.title, c.author, c.date, c.id);
                let rows: Vec<_> = list.iter().map(row).collect();
                let found = search::fuzzy(&rows, &query, rows.len());
                found.into_iter().map(Choice::Commit).collect()
            }
            PickerKind::Branches | PickerKind::Merge | PickerKind::Rebase => {
                let Source::Branches(list) = &picker.source else {
                    return;
                };
                let names: Vec<_> = list.iter().map(|branch| &branch.name).collect();
                let found = search::fuzzy(&names, &query, names.len()).into_iter();
                let name = branch_name(&query);
                let creates = picker.kind == PickerKind::Branches;
                let new = creates && !name.is_empty() && !names.contains(&&name);
                let found = found.map(Choice::Branch);
                found
                    .chain(new.then_some(Choice::NewBranch(name)))
                    .collect()
            }
            PickerKind::NewBranch => {
                let name = Some(branch_name(&query)).filter(|name| !name.is_empty());
                name.map(Choice::NewBranch).into_iter().collect()
            }
            PickerKind::Actions => {
                let Source::Offers(offers) = &picker.source else {
                    return;
                };
                let titles: Vec<_> = offers.actions.iter().map(|a| &a.title).collect();
                let found = search::fuzzy(&titles, &query, titles.len());
                found.into_iter().map(Choice::Action).collect()
            }
            PickerKind::Rename => {
                let name = query.trim();
                let same = matches!(&picker.source, Source::Name(old) if **old == *name);
                let new = (!name.is_empty() && !same).then(|| Choice::Rename(name.into()));
                new.into_iter().collect()
            }
            PickerKind::JoinRoom => {
                let link = Some(query).filter(|link| Invite::parse(link).is_ok());
                link.map(Choice::Join).into_iter().collect()
            }
            PickerKind::Stash => vec![Choice::Stash(query.trim().into())].into(),
            PickerKind::Condition => vec![Choice::Condition(query.trim().into())].into(),
            PickerKind::Ex => Ex::parse(&query).map(Choice::Ex).into_iter().collect(),
            PickerKind::Pattern { .. } => {
                let typed = (!query.is_empty()).then_some(query.clone());
                typed.map(Choice::Pattern).into_iter().collect()
            }
            PickerKind::Line => parse_line(&query).into_iter().collect(),
            PickerKind::Search => return self.search_folder(&query),
        };
        if let Some(picker) = &mut self.picker {
            picker.choices = choices;
            // These lists start at the one in use. The one of themes also shows the active one.
            let settings = &self.config.settings;
            let font = match picker.kind {
                PickerKind::TerminalFonts => &settings.terminal_font,
                _ => &settings.font,
            };
            let doc = self
                .active
                .and_then(|id| self.docs.iter().find(|doc| doc.id == id));
            let language = doc.and_then(|doc| doc.language.as_ref());
            let language = language.map_or("", |language| &language.name);
            let is_used = |choice: &Choice| match (choice, &picker.source) {
                (Choice::Language(name), _) => name.as_deref() == Some(language),
                (Choice::Theme(index), _) => *index == self.config.theme,
                (Choice::Font(index), Source::Fonts(names)) => {
                    names[*index].eq_ignore_ascii_case(font)
                }
                _ => false,
            };
            let at = picker.choices.iter().position(is_used);
            let typed = !picker.query.text.is_empty();
            picker.active = at.filter(|_| !typed).unwrap_or(0);
        }
    }

    /// `kind` says for what.
    pub fn choose_font(&mut self, kind: PickerKind, tx: &mut Tx) {
        self.open_picker(kind, tx);
        if let Some(picker) = &mut self.picker {
            picker.searching = true;
        }
        self.spawn(self.list_fonts());
    }

    pub fn fonts_listed(&mut self, mut names: Vec<String>) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.kind == PickerKind::TerminalFonts {
            names.insert(0, String::new());
        }
        if matches!(picker.kind, PickerKind::Fonts | PickerKind::TerminalFonts) {
            picker.source = Source::Fonts(names.into());
            picker.searching = false;
            self.update_picker();
        }
    }

    pub fn is_searching_folder(&self) -> bool {
        let picker = self.picker.as_ref();
        picker.is_some_and(|picker| picker.kind == PickerKind::Search)
    }

    fn search_folder(&mut self, text: &str) {
        let current = Arc::clone(&self.search_generation);
        let generation = current.fetch_add(1, Ordering::Relaxed) + 1;
        let query = Query::new(text, self.find.options);
        let mistake = query.is_err();
        let query = query.ok().flatten();
        let in_room = query.is_some() && self.search_room(generation, text);
        let job = query.zip(self.local_root().cloned());
        if let Some(picker) = &mut self.picker {
            picker.searching = job.is_some() || in_room;
            picker.mistake = mistake;
            if job.is_none() && !in_room {
                picker.choices = Rc::new([]);
                picker.truncated = false;
            }
        }
        let Some((query, root)) = job else { return };
        let unsaved = self.docs.iter().filter(|doc| doc.dirty);
        let unsaved = unsaved
            .filter_map(|doc| Some((doc.path.clone()?, doc.edit.text.clone())))
            .collect();
        self.spawn_after(SEARCH_DELAY, move || {
            let cancelled = || current.load(Ordering::Relaxed) != generation;
            let result = search::search_folder(&root, &query, &unsaved, cancelled);
            Message::Searched { generation, result }
        });
    }

    pub fn searched(&mut self, generation: u64, result: Matches) {
        if self.search_generation.load(Ordering::Relaxed) != generation {
            return;
        }
        if let Some(picker) = &mut self.picker {
            picker.choices = result.matches.into_iter().map(Choice::Match).collect();
            picker.truncated = result.truncated;
            picker.searching = false;
            picker.active = 0;
        }
    }

    /// Handles the keys that work while the query has the focus.
    pub fn picker_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(picker) = &mut self.picker else {
            return false;
        };
        // The keys belong to the input method while it is composing.
        let replacement = &self.find.replacement;
        if picker.query.preedit().is_some() || replacement.preedit().is_some() {
            return false;
        }
        let replaces = picker.kind == PickerKind::Search && self.find.replacing;
        let in_replacement = replaces && tx.focus_within(FOLDER_REPLACE_KEY);
        let step = match event.key {
            Key::Tab if replaces => {
                let next = if in_replacement {
                    "picker-query"
                } else {
                    FOLDER_REPLACE_KEY
                };
                tx.focus(next, false);
                return true;
            }
            Key::Enter if in_replacement => {
                self.plan_replace();
                return true;
            }
            Key::Escape => {
                self.close_picker(tx);
                return true;
            }
            Key::Enter => {
                let active = picker.active;
                self.choose(active, tx);
                return true;
            }
            Key::Down => 1,
            Key::Up => -1,
            Key::PageDown => PAGE,
            Key::PageUp => -PAGE,
            _ => return false,
        };
        let count = picker.choices.len() as isize;
        if count > 0 {
            let next = picker.active as isize + step;
            let next = if step.abs() == 1 {
                next.rem_euclid(count)
            } else {
                next.clamp(0, count - 1)
            };
            picker.active = next as usize;
        }
        true
    }

    pub fn choose(&mut self, index: usize, tx: &mut Tx) {
        let Some(picker) = &self.picker else { return };
        let Some(choice) = picker.choices.get(index).cloned() else {
            return;
        };
        let (source, kind) = (picker.source.clone(), picker.kind);
        self.close_picker(tx);
        match choice {
            Choice::Reference(index) => {
                if let Source::References(_, list) = source {
                    self.go_to_reference(list[index].clone(), tx);
                }
            }
            Choice::Symbol(index) => self.go_to_symbol(index, tx),
            Choice::FolderSymbol(index) => {
                if let Source::Symbols(list) = source {
                    self.go_to_folder_symbol(&list[index], tx);
                }
            }
            Choice::Commit(index) => {
                if let Source::Commits(path, list) = source {
                    self.open_diff(path, Start::Commit(list[index].clone()), tx);
                }
            }
            Choice::Branch(index) => {
                if let Source::Branches(list) = source
                    && !list[index].current
                {
                    let branch = list[index].clone();
                    match kind {
                        PickerKind::Merge => self.merge(branch.name),
                        PickerKind::Rebase => self.ask_rebase(branch.name),
                        _ => self.switch_branch(branch),
                    }
                }
            }
            Choice::NewBranch(name) => {
                let from = match source {
                    Source::Name(from) => Some(from.to_string()),
                    _ => None,
                };
                self.create_branch(name, from);
            }
            Choice::Stash(message) => self.stash(message),
            Choice::Rename(name) => self.rename(name),
            Choice::Join(link) => self.ask_join(&link),
            Choice::Ex(command) => self.run_ex(command, tx),
            Choice::Pattern(pattern) => {
                let split = kind == PickerKind::Pattern { split: true };
                self.select_pattern(&pattern, split, tx);
            }
            Choice::Condition(condition) => self.set_condition(condition),
            Choice::Action(index) => {
                if let Source::Offers(offers) = source {
                    self.run_action(&offers, index);
                }
            }
            Choice::Folder(index) => {
                if let Source::Folders(folders) = source {
                    self.enter_folder(folders[index].clone());
                }
            }
            Choice::File(path) => self.open_entry(&path, None, tx),
            Choice::Command(command) => self.run(command, tx),
            Choice::Line(line, column) => self.go_to_line(line, column, tx),
            Choice::Theme(index) => {
                self.change_setting("theme", theme::all()[index].name.as_str());
            }
            Choice::Language(name) => self.set_language(name.as_deref()),
            Choice::Font(index) => {
                if let Source::Fonts(names) = source {
                    let setting = match kind {
                        PickerKind::TerminalFonts => "terminal_font",
                        _ => "font",
                    };
                    self.change_setting(setting, names[index].as_str());
                }
            }
            Choice::Match(found) => {
                self.open_entry(&found.path, Some(Place::new(found.line, found.columns)), tx);
            }
        }
    }
}

/// Branches can't have spaces in their names.
fn branch_name(typed: &str) -> String {
    typed.split_whitespace().collect::<Vec<_>>().join("-")
}

pub fn language_title(name: Option<&str>) -> &str {
    match name {
        None => "Detect From File Name",
        Some("") => "Plain Text",
        Some(name) => name,
    }
}

/// Reads `12` or `12:5`.
fn parse_line(query: &str) -> Option<Choice> {
    let (line, column) = query.trim().split_once(':').unwrap_or((query.trim(), "1"));
    let line: usize = line.parse().ok()?;
    let column: usize = if column.is_empty() {
        1
    } else {
        column.parse().ok()?
    };
    Some(Choice::Line(
        line.saturating_sub(1),
        column.saturating_sub(1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_line_numbers() {
        assert_eq!(parse_line("12"), Some(Choice::Line(11, 0)));
        assert_eq!(parse_line(" 12:5 "), Some(Choice::Line(11, 4)));
        assert_eq!(parse_line("12:"), Some(Choice::Line(11, 0)));
        assert_eq!(parse_line("0"), Some(Choice::Line(0, 0)));
        assert_eq!(parse_line(""), None);
        assert_eq!(parse_line("a"), None);
    }
}
