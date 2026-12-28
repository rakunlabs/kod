//! The side of the window for git: what has changed, what the next commit has, and commits.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use kod_core::command::Command;
use kod_core::file::{LoadError, Loaded};
use kod_core::git::repo::{self, Branch};
use kod_core::git::{Entry, FileState, with_change};
use rune::{El, Icon, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, IconButton, IconButtonVariant, Kit, TextArea,
    file_icon,
};

use crate::app::{App, DocId, Message, Prompt};
use crate::git;
use crate::history::Start;
use crate::picker::{PickerKind, Source};

const ROW: f32 = 24.0;
pub const MESSAGE_KEY: &str = "commit-message";

macro_rules! icons {
    ($($name:ident, $id:literal, $path:literal;)*) => {
        $(pub static $name: Icon = Icon {
            name: $id,
            view: 16.0,
            body: concat!(
                "<path d=\"", $path,
                "\" fill=\"none\" stroke=\"currentColor\" stroke-linejoin=\"miter\"/>"
            ),
        };)*
    };
}

icons! {
    FILES, "kod-files", "M5.5 4.5V2.5H10L13.5 6V11.5H10.5M2.5 4.5H7.5L10.5 7.5V13.5H2.5Z";
    BRANCH, "kod-branch", "M4.5 5.5V10.5M3 2.5H6V5.5H3ZM3 10.5H6V13.5H3ZM10 2.5H13V5.5H10ZM11.5 5.5V8H4.5";
    GRAPH, "kod-graph", "M4.5 2V14M3 4H6V7H3ZM10 9H13V12H10ZM4.5 7L10 10.5";
    STAGE, "kod-stage", "M8 3V13M3 8H13";
    UNSTAGE, "kod-unstage", "M3 8H13";
    DISCARD, "kod-discard", "M6 3L3 6L6 9M3 6H12.5V12.5H6";
    OPEN, "kod-open", "M9.5 13.5H3.5V2.5H9.5L12.5 5.5V8";
    FETCH, "kod-fetch", "M13 5A5.5 5.5 0 0 0 3 6M3 2.5V6H6.5M3 11A5.5 5.5 0 0 0 13 10M13 13.5V10H9.5";
    PULL, "kod-pull", "M8 2V12M4 8L8 12L12 8M3 14H13";
    PUSH, "kod-push", "M8 14V4M4 8L8 4L12 8M3 2H13";
}

/// What the side of the window shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    #[default]
    Files,
    Git,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Conflicts,
    Staged,
    Changed,
    Untracked,
}

type Work = Box<dyn FnOnce(&Path) -> Result<(), String> + Send>;

struct Job {
    /// What the panel says while it runs.
    label: &'static str,
    /// It may change files that are open.
    files: bool,
    commits: bool,
    work: Work,
}

pub struct Scm {
    pub side: Side,
    pub message: TextEdit,
    pub amend: bool,
    /// What [`Prompt::Discard`] is about.
    pub asked: Vec<Entry>,
    /// They run one after the other, as git locks the repository.
    jobs: VecDeque<Job>,
    /// The label, `files` and `commits` of the job that runs.
    running: Option<(&'static str, bool, bool)>,
}

impl Default for Scm {
    fn default() -> Self {
        Self {
            side: Side::Files,
            message: TextEdit::new(""),
            amend: false,
            asked: Vec::new(),
            jobs: VecDeque::new(),
            running: None,
        }
    }
}

/// A path that git names, as one of the system.
pub fn full_path(top: &Path, path: &str) -> PathBuf {
    path.split('/')
        .fold(top.to_owned(), |all, part| all.join(part))
}

impl Group {
    fn title(self) -> &'static str {
        match self {
            Self::Conflicts => "Conflicts",
            Self::Staged => "Staged",
            Self::Changed => "Changes",
            Self::Untracked => "Untracked",
        }
    }
}

impl App {
    fn entries(&self, group: Group) -> &[Entry] {
        let Some(repo) = &self.git.repo else {
            return &[];
        };
        match group {
            Group::Conflicts => &repo.changes.conflicts,
            Group::Staged => &repo.changes.staged,
            Group::Changed => &repo.changes.changed,
            Group::Untracked => &repo.changes.untracked,
        }
    }

    pub fn can_run_scm(&self, command: Command) -> bool {
        let Some(repo) = &self.git.repo else {
            return false;
        };
        let changes = &repo.changes;
        match command {
            Command::StageFile => !self.own_entries(false).is_empty(),
            Command::UnstageFile => !self.own_entries(true).is_empty(),
            Command::StageAll => !changes.changed.is_empty() || !changes.untracked.is_empty(),
            Command::UnstageAll => !changes.staged.is_empty(),
            _ => true,
        }
    }

    /// What git says about the active file.
    fn own_entries(&self, staged: bool) -> Vec<Entry> {
        let path = self.active_doc().and_then(|doc| doc.path.as_deref());
        let (Some(path), Some(repo)) = (path, &self.git.repo) else {
            return Vec::new();
        };
        let changes = &repo.changes;
        let lists: &[&Vec<Entry>] = if staged {
            &[&changes.staged]
        } else {
            &[&changes.conflicts, &changes.changed, &changes.untracked]
        };
        let own = lists.iter().copied().flatten();
        own.filter(|entry| full_path(&repo.top, &entry.path) == path)
            .cloned()
            .collect()
    }

    pub fn run_scm(&mut self, command: Command, tx: &mut Tx) {
        match command {
            Command::StageFile => self.stage(self.own_entries(false)),
            Command::UnstageFile => self.unstage(self.own_entries(true)),
            Command::StageAll => self.stage_all(),
            Command::UnstageAll => self.unstage(self.entries(Group::Staged).to_vec()),
            Command::Commit => self.commit(tx),
            Command::GitFetch => self.git_do("Fetching", false, repo::fetch),
            Command::GitPull => self.git_do("Pulling", true, repo::pull),
            Command::GitPush => self.git_do("Pushing", false, repo::push),
            Command::SwitchBranch => {
                if let Some(repo) = &self.git.repo {
                    let top = repo.top.clone();
                    self.spawn(move || Message::Branches(repo::branches(&top)));
                }
            }
            Command::NewBranch => self.open_picker(PickerKind::NewBranch, tx),
            _ => {}
        }
    }

    pub fn show_side(&mut self, side: Side, tx: &mut Tx) {
        self.scm.side = side;
        self.sidebar.set_open(true);
        if side == Side::Git {
            self.refresh_git();
            tx.focus_when_shown(MESSAGE_KEY, false);
        }
    }

    /// Runs git at the top of the repository, after what runs already.
    fn git_do(
        &mut self,
        label: &'static str,
        files: bool,
        work: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
    ) {
        self.scm.jobs.push_back(Job {
            label,
            files,
            commits: false,
            work: Box::new(work),
        });
        self.next_job();
    }

    fn next_job(&mut self) {
        let Some(top) = self.git.repo.as_ref().map(|repo| repo.top.clone()) else {
            self.scm.jobs.clear();
            return;
        };
        if self.scm.running.is_some() {
            return;
        }
        if let Some(job) = self.scm.jobs.pop_front() {
            self.scm.running = Some((job.label, job.files, job.commits));
            self.spawn(move || Message::GitDone((job.work)(&top)));
        }
    }

    pub fn git_done(&mut self, result: Result<(), String>) {
        let Some((_, files, commits)) = self.scm.running.take() else {
            return;
        };
        match result {
            Ok(()) if commits => {
                self.scm.message = TextEdit::new("");
                self.scm.amend = false;
            }
            Ok(()) => {}
            Err(e) => {
                // What comes next may count on this.
                self.scm.jobs.clear();
                self.notice = Some(e);
            }
        }
        if files {
            self.reread_files();
        }
        self.refresh_git();
        self.next_job();
    }

    /// Reads the open files again that have no changes here.
    fn reread_files(&mut self) {
        self.refresh_files();
        let docs = self.docs.iter().filter(|doc| !doc.dirty);
        let docs = docs.filter_map(|doc| Some((doc.id, doc.path.clone()?)));
        for (id, path) in docs.collect::<Vec<_>>() {
            if self.doc(id).is_some_and(|doc| doc.viewer.is_none()) {
                self.spawn(move || Message::Reread {
                    id,
                    result: kod_core::file::load(&path),
                });
            }
        }
    }

    pub fn reread(&mut self, id: DocId, result: Result<Loaded, LoadError>) {
        let (Some(doc), Ok(loaded)) = (self.doc_mut(id), result) else {
            return;
        };
        if doc.dirty || loaded.stamp.is_none() || loaded.stamp == doc.stamp {
            return;
        }
        if loaded.text == doc.edit.text && loaded.format == doc.format {
            doc.stamp = loaded.stamp;
        } else {
            self.reloaded(id, Ok(loaded));
        }
    }

    fn stage(&mut self, entries: Vec<Entry>) {
        if !entries.is_empty() {
            self.git_do("Staging", false, move |top| repo::stage(top, &entries));
        }
    }

    /// Conflicts are left out, because staging one says that it is resolved.
    fn stage_all(&mut self) {
        let mut all = self.entries(Group::Changed).to_vec();
        all.extend_from_slice(self.entries(Group::Untracked));
        self.stage(all);
    }

    fn unstage(&mut self, entries: Vec<Entry>) {
        if !entries.is_empty() {
            self.git_do("Unstaging", false, move |top| repo::unstage(top, &entries));
        }
    }

    /// Asks before changes are lost. New files go to the trash.
    fn ask_discard(&mut self, group: Group, entries: Vec<Entry>) {
        let Some(repo) = self.git.repo.as_ref().filter(|_| !entries.is_empty()) else {
            return;
        };
        if group == Group::Untracked {
            let paths = entries
                .iter()
                .map(|entry| full_path(&repo.top, &entry.path));
            let paths = paths.collect();
            self.ask_delete(paths, false);
        } else {
            self.scm.asked = entries;
            self.prompt = Some(Prompt::Discard);
        }
    }

    pub fn discard_asked(&mut self) {
        let entries = std::mem::take(&mut self.scm.asked);
        self.git_do("Discarding", true, move |top| repo::discard(top, &entries));
    }

    pub fn commit(&mut self, tx: &mut Tx) {
        let message = self.scm.message.text.trim().to_owned();
        if message.is_empty() {
            self.notice = Some("Write a message for the commit first".into());
            self.show_side(Side::Git, tx);
            return;
        }
        if !self.entries(Group::Conflicts).is_empty() {
            self.notice = Some("Resolve the conflicts and stage them first".into());
            return;
        }
        let amend = self.scm.amend;
        let all = self.commits_all();
        self.scm.jobs.push_back(Job {
            label: "Committing",
            files: false,
            commits: true,
            work: Box::new(move |top| repo::commit(top, &message, all, amend)),
        });
        self.next_job();
    }

    /// Without anything staged, a commit takes everything, but not when it changes the last one.
    fn commits_all(&self) -> bool {
        self.entries(Group::Staged).is_empty() && !self.scm.amend
    }

    fn toggle_amend(&mut self) {
        self.scm.amend = !self.scm.amend;
        let repo = self.git.repo.as_ref().filter(|_| self.scm.amend);
        if let Some(repo) = repo.filter(|_| self.scm.message.text.trim().is_empty()) {
            let top = repo.top.clone();
            self.spawn(move || Message::LastCommit(repo::last_message(&top)));
        }
    }

    pub fn last_message_came(&mut self, message: Option<String>) {
        if self.scm.amend && self.scm.message.text.trim().is_empty() {
            self.scm.message = TextEdit::new(message.unwrap_or_default());
        }
    }

    pub fn branches_came(&mut self, branches: Vec<Branch>, tx: &mut Tx) {
        if !self.has_dialog() {
            let source = Source::Branches(branches.into());
            self.open_picker_with(PickerKind::Branches, source, "", tx);
        }
    }

    pub fn switch_branch(&mut self, branch: Branch) {
        self.git_do("Switching", true, move |top| repo::switch(top, &branch));
    }

    /// `from` is a commit, or `None` for the current one.
    pub fn create_branch(&mut self, name: String, from: Option<String>) {
        self.git_do("Switching", true, move |top| {
            repo::create_branch(top, &name, from.as_deref())
        });
    }

    fn init_repository(&mut self) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if !self.is_trusted(&root) {
            return self.ask_trust();
        }
        if self.scm.running.is_none() {
            self.scm.running = Some(("Initializing", false, false));
            self.spawn(move || Message::GitDone(repo::init(&root)));
        }
    }

    /// Stages the change at the caret, or takes it back.
    pub fn change_here(&mut self, discard: bool) {
        let Some(doc) = self.active_doc() else { return };
        let (Some(base), Some(path)) = (doc.base.text(), doc.path.clone()) else {
            self.notice = Some("Git has no version of this file".into());
            return;
        };
        if doc.mixed_endings {
            self.notice = Some("The file has different line endings, so use all of it".into());
            return;
        }
        let line = doc.edit.line_of_byte(doc.edit.focus);
        let Some(new) = with_change(base, &doc.edit.text, line, discard) else {
            self.notice = Some("Nothing has changed at the cursor".into());
            return;
        };
        if discard {
            let start = doc.line(line).start;
            if let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) {
                doc.set_text(&new, start.min(new.len()));
            }
        } else {
            self.git_do("Staging", false, move |_| repo::stage_text(&path, &new));
        }
    }

    fn open_entry_changes(&mut self, group: Group, entry: &Entry, tx: &mut Tx) {
        let Some(repo) = &self.git.repo else { return };
        let path = full_path(&repo.top, &entry.path);
        match group {
            Group::Untracked | Group::Conflicts => self.glance_at(path, None),
            Group::Staged => self.open_diff(path, Start::Staged, tx),
            Group::Changed => self.open_diff(path, Start::Unstaged, tx),
        }
    }
}

fn small_button(glyph: &'static Icon, label: &str) -> IconButton {
    IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(label)
}

/// The buttons at the top that choose what the side shows.
pub fn switches(app: &App, k: &Kit) -> El {
    let count = app.git.repo.as_ref().map_or(0, |repo| {
        let changes = &repo.changes;
        let lists = [
            &changes.conflicts,
            &changes.staged,
            &changes.changed,
            &changes.untracked,
        ];
        lists.iter().map(|list| list.len()).sum::<usize>()
    });
    let button = |side: Side, glyph, command: Command| {
        let on = app.scm.side == side;
        let ink = if on { k.c.text_base } else { k.c.text_faint };
        row()
            .key(format!("side-{side:?}"))
            .role("button")
            .label(command.title())
            .help(command.title())
            .h_full()
            .px(7.0)
            .gap(4.0)
            .center_y()
            .hover(k.c.hover)
            .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
            .child(rune::icon(glyph, 16.0).color(ink))
            .children((side == Side::Git && count > 0).then(|| {
                text(count.to_string())
                    .font(k.ty.small)
                    .color(k.c.text_muted)
            }))
    };
    row()
        .h_full()
        .child(button(Side::Files, &FILES, Command::ShowFiles))
        .child(button(Side::Git, &BRANCH, Command::ShowGit))
}

enum Row {
    Title(Group, usize),
    File(Group, Entry),
}

pub fn panel(app: &App, k: &Kit) -> El {
    let faint = |label: &str| {
        text(label.to_owned())
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap()
    };
    let Some(repo) = &app.git.repo else {
        let page = col().key("scm").w_full().grow(1.0).padding(16.0).gap(12.0);
        if app
            .root
            .as_deref()
            .is_some_and(|root| !app.is_trusted(root))
        {
            return page.child(faint("Git is off, because the folder is not trusted."));
        }
        if !app.git.known {
            return page;
        }
        let init = Button::new("Initialize Repository")
            .variant(ButtonVariant::Neutral)
            .on_press(|app: &mut App, _: &mut Tx| app.init_repository())
            .build(k)
            .key("git-init");
        return page
            .child(faint(
                "This folder is not in a git repository, or git is not installed.",
            ))
            .child(init);
    };
    let button = |glyph, command: Command, label: String| {
        small_button(glyph, &label)
            .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
            .build(k)
            .key(format!("scm-{}", command.id()))
    };
    let counted = |name: &str, count: usize| match count {
        0 => name.to_owned(),
        1 => format!("{name} 1 Commit"),
        _ => format!("{name} {count} Commits"),
    };
    let head = if app.git.head.is_empty() {
        "No branch".to_owned()
    } else {
        app.git.head.clone()
    };
    let small = |label: String| text(label).font(k.ty.small).color(k.c.text_muted);
    let count = |sign: &str, count: usize| (count > 0).then(|| small(format!("{sign}{count}")));
    let branch = row()
        .key("scm-branch")
        .role("button")
        .label("Switch Branch")
        .help("Switch Branch")
        .grow(1.0)
        .min_w(0.0)
        .h(ROW)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .hover(k.c.hover)
        .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::SwitchBranch, tx))
        .child(rune::icon(&BRANCH, 14.0).color(k.c.text_muted))
        .child(small(head).color(k.c.text_base).truncate().min_w(0.0))
        .children(count("↓", repo.behind))
        .children(count("↑", repo.ahead));
    let remote = row()
        .w_full()
        .gap(2.0)
        .center_y()
        .child(branch)
        .child(button(&FETCH, Command::GitFetch, "Fetch".into()))
        .child(button(
            &PULL,
            Command::GitPull,
            counted("Pull", repo.behind),
        ))
        .child(button(&PUSH, Command::GitPush, counted("Push", repo.ahead)))
        .child(button(&GRAPH, Command::GitGraph, "Git Graph".into()));

    let message = TextArea::new(&app.scm.message)
        .label("Commit message")
        .placeholder("Message")
        .auto_grow(2, 8)
        .width(None)
        .on_edit(|app: &mut App| &mut app.scm.message)
        .on_key(|app: &mut App, event: &KeyEvent, tx| {
            let commits = event.key == Key::Enter && event.mods.primary();
            if commits {
                app.commit(tx);
            }
            commits
        })
        .build(k)
        .key(MESSAGE_KEY);
    let label = match (app.scm.amend, app.commits_all()) {
        (true, _) => "Amend Commit",
        (_, true) => "Commit All",
        _ => "Commit",
    };
    let commit = Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Small)
        .disabled(app.scm.running.is_some())
        .on_press(|app: &mut App, tx: &mut Tx| app.commit(tx))
        .build(k)
        .key("commit");
    let amend = Checkbox::new(app.scm.amend)
        .label("Amend")
        .on_toggle(App::toggle_amend)
        .build(k)
        .key("amend");
    let unsaved = app.docs.iter().filter(|doc| {
        let path = doc.path.as_deref();
        doc.dirty && path.is_some_and(|path| path.starts_with(&repo.top))
    });
    let unsaved = match unsaved.count() {
        0 => None,
        1 => Some("1 file is not saved".to_owned()),
        count => Some(format!("{count} files are not saved")),
    };
    let top = col()
        .w_full()
        .px(8.0)
        .pt(8.0)
        .gap(6.0)
        .child(remote)
        .child(message)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(commit)
                .child(amend),
        )
        .children(unsaved.map(|note| faint(&note).color(k.c.warning.fg)));

    let mut rows = Vec::new();
    for group in [
        Group::Conflicts,
        Group::Staged,
        Group::Changed,
        Group::Untracked,
    ] {
        let entries = app.entries(group);
        if !entries.is_empty() {
            rows.push(Row::Title(group, entries.len()));
            rows.extend(entries.iter().map(|entry| Row::File(group, entry.clone())));
        }
    }
    let nothing = rows.is_empty();
    let rows: Rc<[Row]> = rows.into();
    let (keys, kit) = (Rc::clone(&rows), k.clone());
    let list = col().key("scm-rows").w_full().virtual_rows(
        rows.len(),
        ROW,
        move |_: &App, at| match &keys[at] {
            Row::Title(group, _) => format!("scm-{group:?}").into(),
            Row::File(group, entry) => format!("scm-{group:?}-{}", entry.path).into(),
        },
        move |_: &App, at| match &rows[at] {
            Row::Title(group, count) => title_row(*group, *count, &kit),
            Row::File(group, entry) => file_row(*group, entry, &kit),
        },
    );
    let list = col()
        .key("scm-list")
        .w_full()
        .h_full()
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(list);
    let running = app.scm.running.map(|(label, ..)| {
        row()
            .key("scm-running")
            .w_full()
            .h(ROW)
            .px(14.0)
            .center_y()
            .child(faint(&format!("{label}…")))
    });
    col()
        .key("scm")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(top)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .pt(8.0)
                .children(nothing.then(|| {
                    row()
                        .px(14.0)
                        .py(4.0)
                        .child(faint("There is nothing to commit"))
                }))
                .child(k.scroll_bar(list)),
        )
        .children(running)
}

fn title_row(group: Group, count: usize, k: &Kit) -> El {
    let button = |glyph, label: &str, id: &str, act: fn(&mut App, Group)| {
        small_button(glyph, label)
            .on_press(move |app: &mut App, _: &mut Tx| act(app, group))
            .build(k)
            .key(format!("scm-{id}-{group:?}"))
    };
    let discard = || {
        button(&DISCARD, "Discard All", "discard", |app, group| {
            app.ask_discard(group, app.entries(group).to_vec());
        })
    };
    let stage = || {
        button(&STAGE, "Stage All", "stage", |app, group| {
            app.stage(app.entries(group).to_vec());
        })
    };
    let buttons = match group {
        Group::Conflicts => vec![],
        Group::Staged => vec![button(&UNSTAGE, "Unstage All", "unstage", |app, group| {
            app.unstage(app.entries(group).to_vec());
        })],
        Group::Changed | Group::Untracked => vec![discard(), stage()],
    };
    row()
        .w_full()
        .h(ROW)
        .pl(14.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .child(
            text(group.title())
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
        .child(
            text(count.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
        .child(el().grow(1.0))
        .children(buttons)
}

fn file_row(group: Group, entry: &Entry, k: &Kit) -> El {
    let (folder, name) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
    let (letter, color) = git::badge(entry.state, k);
    let button = |glyph, label: &str, id: &str, act: fn(&mut App, Group, Entry)| {
        let own = entry.clone();
        small_button(glyph, label)
            .on_press(move |app: &mut App, _: &mut Tx| act(app, group, own.clone()))
            .build(k)
            .key(format!("scm-{id}-{group:?}-{}", entry.path))
    };
    let mut buttons = Vec::new();
    if entry.state != FileState::Deleted {
        buttons.push(button(&OPEN, "Open File", "open", |app, _, entry| {
            if let Some(repo) = &app.git.repo {
                let path = full_path(&repo.top, &entry.path);
                app.open_file(path, None);
            }
        }));
    }
    if matches!(group, Group::Changed | Group::Untracked) {
        buttons.push(button(
            &DISCARD,
            "Discard Changes",
            "discard",
            |app, group, entry| {
                app.ask_discard(group, vec![entry]);
            },
        ));
    }
    buttons.push(if group == Group::Staged {
        button(&UNSTAGE, "Unstage", "unstage", |app, _, entry| {
            app.unstage(vec![entry])
        })
    } else {
        button(&STAGE, "Stage", "stage", |app, _, entry| {
            app.stage(vec![entry])
        })
    });
    let own = entry.clone();
    let full = match &entry.from {
        Some(from) => format!("{from} → {}", entry.path),
        None => entry.path.clone(),
    };
    row()
        .role("button")
        .label(full.clone())
        .w_full()
        .h(ROW)
        .pl(14.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .hover(k.c.hover)
        .hover_group()
        .on_press(move |app: &mut App, tx: &mut Tx| app.open_entry_changes(group, &own, tx))
        .child(rune::icon(file_icon(name), 14.0))
        .child(
            text(name.to_owned())
                .font(k.ty.small)
                .color(color)
                .help(full),
        )
        .child(
            text(folder.to_owned())
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(row().group_opacity(0.0, 1.0).children(buttons))
        .child(text(letter).font(k.ty.small_medium).color(color).w(12.0))
}
