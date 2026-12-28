//! What git knows about the active file: its changes, its past, who wrote a line, and its page on
//! the web.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use kod_core::command::Command;
use kod_core::file;
use kod_core::git::{self, Author, Commit};
use rune::{El, Icon, Tx, col, el, row, text};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, SegmentedControl};

use crate::app::{App, DocId, Message};
use crate::picker::{PickerKind, Source};
use crate::scm;
use crate::view::shortcut;
use crate::viewer::Viewer;

/// Larger files are not compared, and git is not asked who wrote them.
const MAX_BYTES: usize = 2 * 1024 * 1024;
/// How long typing has to pause before git is asked who wrote the lines.
const AUTHORS_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

const BAR: f32 = 34.0;
/// What leads from the key of a `DiffView` to the part of it that scrolls.
pub const SCROLL: &str = "/scroll-scroll-area/scroll";

pub static OLDER: Icon = Icon {
    name: "kod-older",
    view: 16.0,
    body: r#"<path d="M9.5 3.5L5 8L9.5 12.5" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};
pub static NEWER: Icon = Icon {
    name: "kod-newer",
    view: 16.0,
    body: r#"<path d="M6.5 3.5L11 8L6.5 12.5" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};

/// The comparisons that tabs show.
pub struct Diffs {
    open: HashMap<DocId, Diff>,
    /// Both versions are in one column.
    unified: bool,
    /// For a tab that is gone.
    none: DiffState,
}

impl Default for Diffs {
    fn default() -> Self {
        Self {
            open: HashMap::new(),
            unified: false,
            none: DiffState::new(Vec::new()),
        }
    }
}

/// Where to start in the past of a file.
#[derive(Clone, Debug)]
pub enum Start {
    /// What is not staged, or without that, the last commit.
    Newest,
    Unstaged,
    Staged,
    Commit(Commit),
}

/// Which change of a file is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    Unstaged,
    Staged,
    /// An index in the history.
    Commit(usize),
}

/// One change of a file, and the way to the others.
struct Diff {
    path: PathBuf,
    at: At,
    /// The commits that changed the file, once they are known.
    history: Option<Arc<[Commit]>>,
    /// There may be new commits, so the next answer has to have the history too.
    outdated: bool,
    /// Compares a commit with the file as it is now, not with the version before.
    with_current: bool,
    state: DiffState,
    /// The versions that are shown.
    texts: [String; 2],
    /// Why there is nothing to see.
    note: Option<&'static str>,
    /// Counts the questions, so that an older answer can tell.
    asked: u64,
}

/// A change that was read in the background.
pub struct Compared {
    id: DocId,
    asked: u64,
    at: At,
    history: Arc<[Commit]>,
    texts: [String; 2],
    file: Option<FileDiff>,
    note: Option<&'static str>,
}

impl At {
    fn older(self, history: &[Commit]) -> Option<Self> {
        let next = match self {
            Self::Unstaged | Self::Staged => 0,
            Self::Commit(index) => index + 1,
        };
        (next < history.len()).then_some(Self::Commit(next))
    }

    fn newer(self) -> Option<Self> {
        match self {
            Self::Unstaged | Self::Staged => None,
            Self::Commit(0) => Some(Self::Unstaged),
            Self::Commit(index) => Some(Self::Commit(index - 1)),
        }
    }
}

/// Who last changed each line of a document.
#[derive(Default)]
pub struct Authors {
    lines: Vec<Arc<Author>>,
    /// The text that git was last asked about.
    asked: Option<u64>,
    running: bool,
}

impl Authors {
    /// Has git asked again.
    pub fn forget(&mut self) {
        self.asked = None;
    }

    pub fn of(&self, line: usize) -> Option<&Author> {
        self.lines.get(line).map(|author| &**author)
    }
}

impl App {
    /// Git has a version of the active file.
    pub fn can_use_git(&self) -> bool {
        self.active_doc()
            .is_some_and(|doc| doc.path.is_some() && doc.base.text().is_some())
    }

    pub fn run_git(&mut self, command: Command, tx: &mut Tx) {
        let doc = self.active_doc().filter(|_| self.can_use_git());
        let Some((doc, path)) = doc.and_then(|doc| Some((doc, doc.path.clone()?))) else {
            self.notice = Some("Git has no version of this file".into());
            return;
        };
        match command {
            Command::OpenChanges => self.open_diff(path, Start::Newest, tx),
            Command::FileHistory => self.spawn(move || Message::History {
                commits: git::history(&path, None),
                path,
            }),
            Command::OpenOnWeb | Command::CopyWebLink => {
                let (start, end) = doc.edit.range();
                let lines = doc.edit.line_of_byte(start) + 1..doc.edit.line_of_byte(end) + 1;
                let copy = command == Command::CopyWebLink;
                self.spawn(move || Message::WebPage {
                    url: git::web_page(&path, lines),
                    copy,
                });
            }
            _ => {}
        }
    }

    pub fn web_page_found(&mut self, url: Option<String>, copy: bool, tx: &mut Tx) {
        match url {
            None => self.notice = Some("The repository has no page on the web".into()),
            Some(url) if copy => tx.copy(url),
            Some(url) => {
                if tx.open_url(&url).is_err() {
                    self.notice = Some(format!("Could not open {url}"));
                }
            }
        }
    }

    pub fn history_came(&mut self, path: PathBuf, commits: Option<Vec<Commit>>, tx: &mut Tx) {
        let commits = commits.unwrap_or_default();
        if commits.is_empty() {
            self.notice = Some("No commit has changed this file".into());
        } else if !self.has_dialog() {
            let source = Source::Commits(path, commits.into());
            self.open_picker_with(PickerKind::History, source, "", tx);
        }
    }

    /// Shows a change of a file in a tab. A temporary one is used again.
    pub fn open_diff(&mut self, path: PathBuf, start: Start, tx: &mut Tx) {
        let mut docs = self.docs.iter();
        let open = docs.find(|doc| match &doc.viewer {
            Some(Viewer::Changes { path: own, .. }) => doc.temporary || *own == path,
            _ => false,
        });
        let title = path.file_name().unwrap_or_default().to_string_lossy();
        let viewer = Viewer::Changes {
            title: title.into_owned(),
            path: path.clone(),
        };
        let id = match open.map(|doc| doc.id) {
            Some(id) => id,
            None => {
                let id = self.add_page(Viewer::Settings);
                let temporary = self.config.settings.temporary_tabs;
                if let Some(doc) = self.doc_mut(id) {
                    doc.temporary = temporary;
                }
                id
            }
        };
        if let Some(doc) = self.doc_mut(id) {
            doc.viewer = Some(viewer);
        }
        self.scrolls.forget(id, "");
        let known = self.diffs.open.remove(&id);
        let diff = Diff {
            path,
            at: At::Unstaged,
            history: None,
            outdated: false,
            with_current: false,
            state: DiffState::new(Vec::new()),
            texts: Default::default(),
            note: None,
            asked: known.map_or(0, |diff| diff.asked),
        };
        self.diffs.open.insert(id, diff);
        self.load_diff(id, start);
        self.select(id, tx);
    }

    /// Reads the change that a tab should show.
    fn load_diff(&mut self, id: DocId, start: Start) {
        let shown = self.root.clone();
        let Some(diff) = self.diffs.open.get_mut(&id) else {
            return;
        };
        diff.asked += 1;
        let (asked, path, known) = (diff.asked, diff.path.clone(), diff.history.clone());
        let known = known.filter(|_| !diff.outdated);
        let with_current = diff.with_current;
        let mut docs = self.docs.iter();
        let open = docs.find(|doc| doc.path.as_ref() == Some(&path) && doc.viewer.is_none());
        let open = open.map(|doc| doc.edit.text.clone());
        self.spawn(move || {
            let now = || {
                let text = open.clone();
                let read = || file::load(&path).map_or(String::new(), |loaded| loaded.text);
                text.unwrap_or_else(read).replace("\r\n", "\n")
            };
            let mut history = known.unwrap_or_else(|| {
                let found = git::history(&path, None);
                found.unwrap_or_default().into()
            });
            let find = |history: &[Commit], id: &str| history.iter().position(|c| c.id == id);
            let unstaged = || [git::base(&path).unwrap_or_default(), now()];
            let of_commit = |commit: &Commit| {
                let folder = path.parent().unwrap_or(&path);
                let [before, after] = git::versions(folder, commit);
                if with_current {
                    [after, now()]
                } else {
                    [before, after]
                }
            };
            let (at, texts) = match start {
                Start::Staged => {
                    let of = |text: Option<String>| text.unwrap_or_default();
                    (At::Staged, [of(git::head(&path)), of(git::base(&path))])
                }
                Start::Unstaged => (At::Unstaged, unstaged()),
                Start::Newest => match (unstaged(), history.first()) {
                    ([old, new], Some(last)) if old == new => (At::Commit(0), of_commit(last)),
                    (texts, _) => (At::Unstaged, texts),
                },
                Start::Commit(commit) => {
                    if find(&history, &commit.id).is_none() {
                        // It is on another branch.
                        let found = git::history(&path, Some(&commit.id));
                        history = found.unwrap_or_default().into();
                    }
                    if find(&history, &commit.id).is_none() {
                        history = [commit.clone()].into();
                    }
                    let at = find(&history, &commit.id).unwrap_or(0);
                    (At::Commit(at), of_commit(&commit))
                }
            };
            let [old, new] = &texts;
            let note = if old == new {
                Some("Nothing is different")
            } else if old.len().max(new.len()) > MAX_BYTES {
                Some("The file is too large to compare")
            } else if old.contains('\0') || new.contains('\0') {
                Some("The file is not text")
            } else {
                None
            };
            let shown = shown
                .as_deref()
                .and_then(|root| path.strip_prefix(root).ok());
            let shown = shown.unwrap_or(&path).display().to_string();
            Message::Compared(Compared {
                id,
                asked,
                at,
                history,
                file: note
                    .is_none()
                    .then(|| FileDiff::from_texts(shown, old, new)),
                note,
                texts,
            })
        });
    }

    pub fn compared(&mut self, found: Compared) {
        let mode = self.diffs.mode();
        let Some(diff) = self.diffs.open.get_mut(&found.id) else {
            return;
        };
        if diff.asked != found.asked {
            return;
        }
        // Otherwise it would scroll back to the top.
        if diff.texts != found.texts || diff.at != found.at {
            diff.state = DiffState::new(found.file.into_iter().collect());
            diff.state.set_mode(mode);
            diff.texts = found.texts;
        }
        diff.at = found.at;
        diff.note = found.note;
        let which = match found.at {
            At::Unstaged => "changes".to_owned(),
            At::Staged => "staged".to_owned(),
            At::Commit(index) => found.history[index].id.chars().take(8).collect(),
        };
        diff.history = Some(found.history);
        diff.outdated = false;
        let name = diff.path.file_name().unwrap_or_default().to_string_lossy();
        let new = format!("{name} ({which})");
        if let Some(Viewer::Changes { title, .. }) =
            self.doc_mut(found.id).and_then(|doc| doc.viewer.as_mut())
        {
            *title = new;
        }
    }

    /// Reads the changes again that may be others now. `moved` is whether another commit is the
    /// current one.
    pub fn reload_diffs(&mut self, moved: bool) {
        let open = self.diffs.open.iter_mut();
        let stale = open.filter_map(|(id, diff)| {
            // There may be new commits, and what is shown can be in another place then.
            let start = match (diff.at, &diff.history) {
                (At::Unstaged, _) => Start::Unstaged,
                (At::Staged, _) => Start::Staged,
                (At::Commit(index), Some(history)) => Start::Commit(history[index].clone()),
                _ => return None,
            };
            // The first answer has not come yet.
            diff.history.as_ref()?;
            diff.outdated |= moved;
            let same = matches!(diff.at, At::Commit(_)) && !diff.with_current;
            (moved || !same).then_some((*id, start))
        });
        for (id, start) in stale.collect::<Vec<_>>() {
            self.load_diff(id, start);
        }
    }

    /// The versions in the active tab.
    #[cfg(test)]
    pub fn shown_texts(&self) -> Option<&[String; 2]> {
        let diff = self.diffs.open.get(&self.active?)?;
        diff.history.as_ref().map(|_| &diff.texts)
    }

    pub fn can_step_change(&self, older: bool) -> bool {
        self.stepped(older).is_some()
    }

    fn stepped(&self, older: bool) -> Option<At> {
        let diff = self.diffs.open.get(&self.active?)?;
        if older {
            diff.at.older(diff.history.as_deref()?)
        } else {
            diff.at.newer()
        }
    }

    /// Shows the change before the one in the active tab, or the one after it.
    pub fn step_change(&mut self, older: bool) {
        let (Some(at), Some(id)) = (self.stepped(older), self.active) else {
            return;
        };
        self.show_change(id, at);
    }

    fn show_change(&mut self, id: DocId, at: At) {
        let history = self
            .diffs
            .open
            .get(&id)
            .and_then(|diff| diff.history.as_ref());
        let start = match (at, history) {
            (At::Commit(index), Some(history)) => Start::Commit(history[index].clone()),
            (At::Staged, _) => Start::Staged,
            _ => Start::Unstaged,
        };
        self.load_diff(id, start);
    }

    fn compare_with_current(&mut self, id: DocId, on: bool) {
        if let Some(diff) = self.diffs.open.get_mut(&id) {
            diff.with_current = on;
            let at = diff.at;
            self.show_change(id, at);
        }
    }

    fn unify_diffs(&mut self, unified: bool) {
        self.diffs.unified = unified;
        let mode = self.diffs.mode();
        for diff in self.diffs.open.values_mut() {
            diff.state.set_mode(mode);
        }
    }

    /// Asks git who wrote the lines of the active document, if that is shown.
    pub fn sync_authors(&mut self) {
        let open: Vec<_> = self.docs.iter().map(|doc| doc.id).collect();
        self.diffs.open.retain(|id, _| open.contains(id));
        if !self.config.settings.line_author || !self.can_use_git() {
            return;
        }
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        let revision = doc.edit.content_revision();
        let large = doc.edit.text.len() > MAX_BYTES;
        if doc.authors.running || doc.authors.asked == Some(revision) || large {
            return;
        }
        let Some(path) = doc.path.clone() else { return };
        doc.authors.running = true;
        doc.authors.asked = Some(revision);
        let (id, format, text) = (doc.id, doc.format, doc.edit.text.clone());
        self.spawn_after(AUTHORS_DELAY, move || Message::Authors {
            id,
            lines: git::authors(&path, &text, format).unwrap_or_default(),
        });
    }

    pub fn authors_came(&mut self, id: DocId, lines: Vec<Arc<Author>>) {
        if let Some(doc) = self.doc_mut(id) {
            doc.authors.running = false;
            doc.authors.lines = lines;
        }
    }
}

impl Diffs {
    fn mode(&self) -> DiffMode {
        if self.unified {
            DiffMode::Unified
        } else {
            DiffMode::Split
        }
    }
}

pub fn view(app: &App, id: DocId, height: f32, k: &Kit) -> El {
    let Some(diff) = app.diffs.open.get(&id) else {
        return col();
    };
    let small = |label: String| text(label).font(k.ty.small).color(k.c.text_muted);
    let step = |older: bool, command: Command, glyph| {
        IconButton::new(glyph)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label(format!("{} ({})", command.title(), shortcut(command)))
            .disabled(!app.can_step_change(older))
            .on_press(move |app: &mut App, _: &mut Tx| app.step_change(older))
            .build(k)
            .key(if older {
                "change-older"
            } else {
                "change-newer"
            })
    };
    let count = diff.history.as_ref().map_or(0, |history| history.len());
    let commit = match (diff.at, &diff.history) {
        (At::Commit(index), Some(history)) => history.get(index).map(|commit| (index, commit)),
        _ => None,
    };
    let (what, about) = match (commit, diff.at) {
        (Some((index, commit)), _) => (
            commit.title.clone(),
            format!(
                "{}, {} · {} of {count}",
                commit.author,
                commit.date,
                index + 1
            ),
        ),
        (None, At::Staged) => ("Staged changes".into(), String::new()),
        (None, _) => ("Changes that are not staged".into(), String::new()),
    };
    let choice = |labels: [&'static str; 2], on: bool, name: &'static str| {
        let at = usize::from(on);
        SegmentedControl::new(&labels, Some(at))
            .segment_active_fill(at, k.c.layer_04)
            .label(name)
            .fit()
            .flat()
    };
    let with = commit.is_some().then(|| {
        choice(
            ["Version Before", "File Now"],
            diff.with_current,
            "Compare with",
        )
        .on_pick(move |app: &mut App, at, _| app.compare_with_current(id, at == 1))
        .build(k)
        .key("change-with")
    });
    let mode = choice(["Split", "Unified"], app.diffs.unified, "Columns")
        .on_pick(|app: &mut App, at, _| app.unify_diffs(at == 1))
        .build(k)
        .key("change-mode");
    let path = diff.path.clone();
    let open = IconButton::new(&scm::OPEN)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Open File")
        .on_press(move |app: &mut App, _: &mut Tx| app.open_file(path.clone(), None))
        .build(k)
        .key("change-open");
    let bar = row()
        .key("change-bar")
        .w_full()
        .h(BAR)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.page)
        .child(step(true, Command::OlderChange, &OLDER))
        .child(step(false, Command::NewerChange, &NEWER))
        .child(small(what).color(k.c.text_base).truncate().min_w(0.0))
        .child(small(about).color(k.c.text_faint).truncate().min_w(0.0))
        .child(el().grow(1.0))
        .children(with)
        .child(mode)
        .child(open);
    let page = col()
        .w_full()
        .h(height)
        .child(bar)
        .child(el().w_full().h(1.0).fill(k.c.border_base));
    if diff.history.is_none() && diff.state.files().is_empty() {
        return page;
    }
    if let Some(note) = diff.note {
        let note = small(note.into()).color(k.c.text_faint);
        return page.child(col().w_full().grow(1.0).center().child(note));
    }
    let view = DiffView::new(
        move |app: &App| match app.diffs.open.get(&id) {
            Some(diff) => &diff.state,
            None => &app.diffs.none,
        },
        move |app: &mut App| match app.diffs.open.get_mut(&id) {
            Some(diff) => &mut diff.state,
            None => &mut app.diffs.none,
        },
    );
    let key = format!("changes-{id}");
    let keep = app.scrolls.keep(id, format!("{key}{SCROLL}"));
    let view = view.key(key).scroll_bar(true).on_scroll_offset(keep);
    page.child(
        col()
            .w_full()
            .h(height - BAR - 1.0)
            .child(view.build(app, k)),
    )
}
