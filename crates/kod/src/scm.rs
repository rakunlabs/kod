//! The side of the window for git: what has changed, what the next commit has, and commits.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use kod_core::command::Command;
use kod_core::file::{LoadError, Loaded};
use kod_core::git::graph::Touched;
use kod_core::git::people::{self, CoAuthor};
use kod_core::git::plan::{self, Plan, Step};
use kod_core::git::repo::{self, Branch};
use kod_core::git::{Commit, Entry, FileState, Operation, Stash, with_change};
use rune::{El, Icon, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, IconButton, IconButtonVariant, Kit, TextArea,
    file_icon,
};

use crate::app::{App, Doc, DocId, Message, Prompt};
use crate::git::{self, Repo};
use crate::helpers::people_of;
use crate::history::Start;
use crate::picker::{PickerKind, Source};

const ROW: f32 = 24.0;
const OWNERS: &str = "Only the owner of the room can do this with git";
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

// Lines are sharp at 16 points when they run through the middle of pixels.
icons! {
    FILES, "kod-files", "M5.5 4.5V2.5H10L13.5 6V11.5H10.5M2.5 4.5H7.5L10.5 7.5V13.5H2.5Z";
    BRANCH, "kod-branch", "M4.5 5.5V10.5M2.5 1.5H6.5V5.5H2.5ZM2.5 10.5H6.5V14.5H2.5ZM9.5 1.5H13.5V5.5H9.5ZM11.5 5.5V8.5H4.5";
    GRAPH, "kod-graph", "M4.5 1V3.5M4.5 7.5V15M2.5 3.5H6.5V7.5H2.5ZM9.5 8.5H13.5V12.5H9.5ZM4.5 10.5H9.5";
    STAGE, "kod-stage", "M7.5 3V12M3 7.5H12";
    UNSTAGE, "kod-unstage", "M3 7.5H12";
    DISCARD, "kod-discard", "M6 2.5L3 5.5L6 8.5M3 5.5H12.5V12.5H6";
    OPEN, "kod-open", "M9.5 13.5H3.5V2.5H9.5L12.5 5.5V8";
    FETCH, "kod-fetch", "M13 5.5A6 6 0 0 0 2.5 6.5M2.5 2.5V6.5H6.5M3 10.5A6 6 0 0 0 13.5 9.5M13.5 13.5V9.5H9.5";
    PULL, "kod-pull", "M7.5 2V11.5M3.5 7.5L7.5 11.5L11.5 7.5M3 13.5H12";
    STASH, "kod-stash", "M2.5 9V13.5H12.5V9M7.5 2V9.5M4.5 6.5L7.5 9.5L10.5 6.5";
    UNSTASH, "kod-unstash", "M2.5 9V13.5H12.5V9M7.5 10V2.5M4.5 5.5L7.5 2.5L10.5 5.5";
    PUSH, "kod-push", "M7.5 14V4.5M3.5 8.5L7.5 4.5L11.5 8.5M3 2.5H12";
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

/// What to do after a job that went well.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Then {
    Nothing,
    /// The message is used up.
    ClearMessage,
    CloseRebase,
}

struct Job {
    /// What the panel says while it runs.
    label: &'static str,
    /// It may change files that are open.
    files: bool,
    then: Then,
    work: Work,
}

pub struct Scm {
    pub side: Side,
    pub message: TextEdit,
    pub amend: bool,
    /// Whether the next commit names those who have changed its files in a room.
    names_others: bool,
    /// What [`Prompt::Discard`] is about.
    pub asked: Vec<Entry>,
    /// What [`Prompt::Rebase`] is about: a branch or a commit.
    pub onto: Option<String>,
    /// What [`Prompt::DeleteStash`] is about.
    pub asked_stash: Option<Stash>,
    /// A document to stage once it is saved.
    pub resolving: Option<DocId>,
    /// The id of the stash that is open in the list, and its files once they are known. Each has
    /// the commit that it is in.
    open_stash: Option<(String, Vec<(String, Touched)>)>,
    /// They run one after the other, as git locks the repository.
    jobs: VecDeque<Job>,
    /// The message of the last commit that was asked for.
    committing: String,
    /// What the list shows, once it is known.
    rows: RefCell<Option<Rc<[Row]>>>,
    /// Counts the changes of `rows`.
    rows_version: u64,
    /// The label, `files` and `then` of the job that runs.
    running: Option<(&'static str, bool, Then)>,
}

impl Default for Scm {
    fn default() -> Self {
        Self {
            side: Side::Files,
            message: TextEdit::new(""),
            amend: false,
            names_others: true,
            asked: Vec::new(),
            onto: None,
            asked_stash: None,
            resolving: None,
            open_stash: None,
            jobs: VecDeque::new(),
            committing: String::new(),
            rows: RefCell::default(),
            rows_version: 0,
            running: None,
        }
    }
}

impl Scm {
    /// For another repository.
    pub fn reset(&mut self) {
        *self = Self {
            side: self.side,
            rows_version: self.rows_version + 1,
            ..Self::default()
        };
    }

    /// What the list shows is something else now.
    pub fn forget_rows(&mut self) {
        self.rows.take();
        self.rows_version += 1;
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
        if self.is_guest() {
            return false;
        }
        let Some(repo) = &self.git.repo else {
            return false;
        };
        let changes = &repo.changes;
        match command {
            Command::StageFile => !self.own_entries(false).is_empty(),
            Command::UnstageFile => !self.own_entries(true).is_empty(),
            Command::StageAll => !changes.changed.is_empty() || !changes.untracked.is_empty(),
            Command::UnstageAll => !changes.staged.is_empty(),
            Command::GoOn => repo.operation.is_some() && changes.conflicts.is_empty(),
            Command::SkipCommit => repo.operation.is_some_and(Operation::can_skip),
            Command::Abort => repo.operation.is_some(),
            Command::MergeBranch | Command::RebaseOnto | Command::EditCommits => {
                repo.operation.is_none()
            }
            Command::Stash => {
                let lists = [&changes.staged, &changes.changed, &changes.untracked];
                // During a merge, it would make git forget the merge.
                let free = repo.operation.is_none() && changes.conflicts.is_empty();
                free && lists.iter().any(|list| !list.is_empty())
            }
            Command::ApplyStash | Command::PopStash => !repo.stashes.is_empty(),
            Command::ForcePush => repo.upstream.is_some(),
            _ => true,
        }
    }

    /// What git says about the active file.
    fn own_entries(&self, staged: bool) -> Vec<Entry> {
        self.active_doc()
            .map_or(Vec::new(), |doc| self.entries_of(doc, staged))
    }

    /// Git says that the file has conflicts.
    pub fn git_waits_for(&self, doc: &Doc) -> bool {
        // This is asked all the time, and mostly there are none.
        let conflicts = self.entries(Group::Conflicts);
        let path = self.git_path(doc).filter(|_| !conflicts.is_empty());
        path.is_some_and(|path| conflicts.iter().any(|entry| entry.path == path))
    }

    pub fn stage_doc(&mut self, id: DocId) {
        let entries = self.doc(id).map(|doc| self.entries_of(doc, false));
        self.stage(entries.unwrap_or_default());
    }

    /// The path of a document as git names it.
    fn git_path(&self, doc: &Doc) -> Option<String> {
        let top = &self.git.repo.as_ref()?.top;
        let path = doc.path.as_deref()?.strip_prefix(top).ok()?;
        let parts = path.iter().map(|part| part.to_str());
        Some(parts.collect::<Option<Vec<_>>>()?.join("/"))
    }

    fn entries_of(&self, doc: &Doc, staged: bool) -> Vec<Entry> {
        let (Some(path), Some(repo)) = (self.git_path(doc), &self.git.repo) else {
            return Vec::new();
        };
        let changes = &repo.changes;
        let lists: &[&Vec<Entry>] = if staged {
            &[&changes.staged]
        } else {
            &[&changes.conflicts, &changes.changed, &changes.untracked]
        };
        let own = lists.iter().copied().flatten();
        own.filter(|entry| entry.path == path).cloned().collect()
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
            Command::ForcePush => self.prompt = Some(Prompt::ForcePush),
            Command::SwitchBranch => self.ask_branch(PickerKind::Branches),
            Command::MergeBranch => self.ask_branch(PickerKind::Merge),
            Command::RebaseOnto => self.ask_branch(PickerKind::Rebase),
            Command::EditCommits => {
                let at = self.selected_commit();
                let from = at.and_then(|at| self.graph.id(at));
                self.plan_rebase(from);
            }
            Command::Abort => self.prompt = Some(Prompt::Abort),
            Command::GoOn => self.go_on(false),
            Command::SkipCommit => self.prompt = Some(Prompt::Skip),
            Command::Stash => self.open_picker(PickerKind::Stash, tx),
            Command::ApplyStash | Command::PopStash => {
                let newest = self.git.repo.as_ref().and_then(|repo| repo.stashes.first());
                if let Some(stash) = newest.cloned() {
                    self.unstash(stash, command == Command::PopStash);
                }
            }
            Command::NewBranch => self.open_picker(PickerKind::NewBranch, tx),
            _ => {}
        }
    }

    /// Goes on with a rebase or something like it, with or without the commit it is at.
    pub fn go_on(&mut self, skip: bool) {
        if let Some(operation) = self.git.repo.as_ref().and_then(|repo| repo.operation) {
            self.git_do("Going on", true, move |top| {
                if skip {
                    operation.skip(top)
                } else {
                    operation.go_on(top)
                }
            });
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
        self.add_job(label, files, Then::Nothing, work);
    }

    fn add_job(
        &mut self,
        label: &'static str,
        files: bool,
        then: Then,
        work: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
    ) {
        if self.is_guest() {
            self.notice = Some(OWNERS.into());
            return;
        }
        self.scm.jobs.push_back(Job {
            label,
            files,
            then,
            work: Box::new(work),
        });
        self.next_job();
    }

    pub fn is_git_running(&self) -> bool {
        self.scm.running.is_some()
    }

    pub fn git_rebase(&mut self, plan: Plan, steps: Vec<Step>) {
        self.add_job("Rebasing", true, Then::CloseRebase, move |top| {
            plan::carry_out(top, &plan, &steps)
        });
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
            self.scm.running = Some((job.label, job.files, job.then));
            self.spawn_here(move || Message::GitDone((job.work)(&top)));
        }
    }

    pub fn git_done(&mut self, result: Result<(), String>, tx: &mut Tx) {
        let Some((_, files, then)) = self.scm.running.take() else {
            return;
        };
        match result {
            Ok(()) => match then {
                Then::Nothing => {}
                Then::ClearMessage => {
                    // Another one may have been typed since.
                    if self.scm.message.text.trim() == self.scm.committing {
                        self.scm.message = TextEdit::new("");
                    }
                    self.scm.amend = false;
                    self.scm.names_others = true;
                }
                Then::CloseRebase => self.close_rebase(tx),
            },
            Err(e) => {
                // What comes next may count on this.
                self.scm.jobs.clear();
                self.notice = Some(e);
            }
        }
        if files {
            self.reread_files();
        } else {
            self.refresh_git();
        }
        self.next_job();
    }

    /// Reads the open files again that have no changes here.
    fn reread_files(&mut self) {
        self.refresh_files();
        // The room reads its files by itself.
        let docs = self
            .docs
            .iter()
            .filter(|doc| !doc.dirty && doc.linked.is_none());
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
        // This is asked again when it is its turn, as staging may still run.
        let all = !amend;
        self.scm.committing.clone_from(&message);
        let helpers = self.scm.names_others.then(|| self.helpers.files());
        let helpers = helpers.unwrap_or_default();
        self.add_job("Committing", false, Then::ClearMessage, move |top| {
            if helpers.is_empty() {
                return repo::commit(top, &message, all, amend);
            }
            let named = people_of(&helpers, top, &people::next_commit(top, all));
            let message = people::name_co_authors(top, &message, &named);
            repo::commit(top, &message, all, amend)
        });
    }

    /// Who has changed the files of the next commit in a room, besides the user.
    pub fn next_co_authors(&self) -> Vec<CoAuthor> {
        let Some(repo) = self.git.repo.as_ref().filter(|_| !self.helpers.is_empty()) else {
            return Vec::new();
        };
        let entries = match self.commits_all() {
            true => [&*repo.changes.changed, &*repo.changes.untracked].concat(),
            false => repo.changes.staged.clone(),
        };
        self.helpers.of(&repo.top, &entries)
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
            self.spawn_here(move || Message::LastCommit(repo::last_message(&top)));
        }
    }

    pub fn last_message_came(&mut self, message: Option<String>) {
        if self.scm.amend && self.scm.message.text.trim().is_empty() {
            self.scm.message = TextEdit::new(message.unwrap_or_default());
        }
    }

    fn ask_branch(&mut self, kind: PickerKind) {
        if let Some(repo) = &self.git.repo {
            let top = repo.top.clone();
            self.spawn_here(move || {
                let mut branches = repo::branches(&top, kind != PickerKind::Branches);
                branches.retain(|branch| !branch.current || kind == PickerKind::Branches);
                Message::Branches(kind, branches)
            });
        }
    }

    pub fn branches_came(&mut self, kind: PickerKind, branches: Vec<Branch>, tx: &mut Tx) {
        if !self.has_dialog() {
            let source = Source::Branches(branches.into());
            self.open_picker_with(kind, source, "", tx);
        }
    }

    pub fn merge(&mut self, branch: String) {
        self.git_do("Merging", true, move |top| repo::merge(top, &branch));
    }

    /// `onto` is a branch or a commit.
    pub fn ask_rebase(&mut self, onto: String) {
        self.scm.onto = Some(onto);
        self.prompt = Some(Prompt::Rebase);
    }

    pub fn rebase_asked(&mut self) {
        if let Some(onto) = self.scm.onto.take() {
            self.git_do("Rebasing", true, move |top| repo::rebase(top, &onto));
        }
    }

    pub fn pick(&mut self, id: String, is_merge: bool, undo: bool) {
        let label = if undo { "Reverting" } else { "Cherry-picking" };
        self.git_do(label, true, move |top| repo::pick(top, &id, is_merge, undo));
    }

    pub fn abort_operation(&mut self) {
        if let Some(operation) = self.git.repo.as_ref().and_then(|repo| repo.operation) {
            self.git_do("Aborting", true, move |top| operation.abort(top));
        }
    }

    pub fn force_push(&mut self) {
        self.git_do("Pushing", false, repo::force_push);
    }

    pub fn stash(&mut self, message: String) {
        self.git_do("Stashing", true, move |top| repo::stash(top, &message));
    }

    fn unstash(&mut self, stash: Stash, delete: bool) {
        self.git_do("Applying", true, move |top| {
            if delete {
                stash.pop(top)
            } else {
                stash.apply(top)
            }
        });
    }

    fn ask_delete_stash(&mut self, stash: Stash) {
        self.scm.asked_stash = Some(stash);
        self.prompt = Some(Prompt::DeleteStash);
    }

    pub fn delete_asked_stash(&mut self) {
        if let Some(stash) = self.scm.asked_stash.take() {
            self.git_do("Deleting", false, move |top| stash.delete(top));
        }
    }

    /// Shows the files of a stash in the list, or hides them.
    fn toggle_stash(&mut self, stash: Stash) {
        self.scm.forget_rows();
        let open = self.scm.open_stash.take();
        let Some(repo) = &self.git.repo else { return };
        if open.is_some_and(|(id, _)| id == stash.id) {
            return;
        }
        let top = repo.top.clone();
        self.scm.open_stash = Some((stash.id.clone(), Vec::new()));
        self.spawn_here(move || Message::StashFiles {
            files: stash.files(&top),
            id: stash.id,
        });
    }

    pub fn stash_files_came(&mut self, id: &str, files: Vec<(String, Touched)>) {
        if let Some((open, known)) = &mut self.scm.open_stash
            && open == id
        {
            *known = files;
            self.scm.forget_rows();
        }
    }

    fn open_stashed(&mut self, stash: &Stash, id: String, file: &Touched, tx: &mut Tx) {
        let Some(repo) = &self.git.repo else { return };
        let path = full_path(&repo.top, &file.path);
        let commit = Commit {
            id,
            author: "Stash".into(),
            date: stash.date.clone(),
            title: stash.title.clone(),
            path: file.path.clone(),
            from: file.from.clone(),
        };
        self.open_diff(path, Start::Commit(commit), tx);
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
            self.scm.running = Some(("Initializing", false, Then::Nothing));
            self.spawn_here(move || Message::GitDone(repo::init(&root)));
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
        let Some(new) = with_change(base, &doc.edit.text, line, true) else {
            self.notice = Some("Nothing has changed at the cursor".into());
            return;
        };
        if discard {
            let start = doc.line(line).start;
            if let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) {
                doc.set_text(&new, start.min(new.len()));
            }
        } else {
            let text = doc.edit.text.clone();
            self.git_do("Staging", false, move |_| {
                repo::stage_change(&path, &text, line)
            });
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

impl App {
    /// The rows of the list. They are kept, as there can be many thousands.
    fn rows(&self, repo: &Repo) -> Rc<[Row]> {
        let mut known = self.scm.rows.borrow_mut();
        let rows = known.get_or_insert_with(|| {
            let mut rows = Vec::new();
            for group in [
                Group::Conflicts,
                Group::Staged,
                Group::Changed,
                Group::Untracked,
            ] {
                let entries = self.entries(group);
                if !entries.is_empty() {
                    rows.push(Row::Title(group, entries.len()));
                    rows.extend(entries.iter().map(|entry| Row::File(group, entry.clone())));
                }
            }
            if !repo.stashes.is_empty() {
                rows.push(Row::Stashes(repo.stashes.len()));
            }
            for stash in &repo.stashes {
                rows.push(Row::Stash(stash.clone()));
                let open = self.scm.open_stash.as_ref();
                let files = open.filter(|(id, _)| *id == stash.id);
                let files = files.into_iter().flat_map(|(_, files)| files);
                rows.extend(
                    files.map(|(id, file)| Row::Stashed(stash.clone(), id.clone(), file.clone())),
                );
            }
            rows.into()
        });
        Rc::clone(rows)
    }
}

fn small_button(glyph: &'static Icon, label: &str) -> IconButton {
    IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help(label)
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
    Stashes(usize),
    Stash(Stash),
    /// The commit that has the file, and the file.
    Stashed(Stash, String, Touched),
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
        if app.is_guest() {
            return page.children(app.git.known.then(|| {
                faint("The folder of the room is in no git repository, or git is off there.")
            }));
        }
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
        .child(rune::icon(&BRANCH, 16.0).color(k.c.text_muted))
        .child(
            small(head.clone())
                .color(k.c.text_base)
                .truncate()
                .min_w(0.0),
        )
        .children(count("↓", repo.behind))
        .children(count("↑", repo.ahead));
    let guest = app.is_guest();
    if guest {
        // The buttons are for the owner.
        let top = col()
            .key("scm-top")
            .w_full()
            .px(14.0)
            .pt(10.0)
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(rune::icon(&BRANCH, 16.0).color(k.c.text_muted))
                    .child(small(head).color(k.c.text_base).truncate().min_w(0.0))
                    .children(count("↓", repo.behind))
                    .children(count("↑", repo.ahead)),
            )
            .children(
                repo.operation
                    .map(|own| small(own.title()).color(k.c.warning.fg)),
            )
            .child(faint("Only the owner of the room can commit."));
        return changes_page(app, repo, top, k);
    }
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
    let (named, unnamed): (Vec<_>, Vec<_>) = app
        .next_co_authors()
        .into_iter()
        .partition(|person| !person.email.is_empty());
    let names = |people: Vec<CoAuthor>| {
        let names: Vec<_> = people.into_iter().map(|person| person.name).collect();
        names.join(", ")
    };
    let others = (!named.is_empty()).then(|| {
        let emails: Vec<_> = named.iter().map(|person| person.email.clone()).collect();
        Checkbox::new(app.scm.names_others)
            .label(format!("Co-authors: {}", names(named)))
            .on_toggle(|app: &mut App| app.scm.names_others = !app.scm.names_others)
            .build(k)
            .key("co-authors")
            .help(emails.join(", "))
    });
    let unnamed = (!unnamed.is_empty()).then(|| {
        let names = names(unnamed);
        let note = format!("Can't be named, without an email for commits in the settings: {names}");
        faint(&note).key("not-named")
    });
    let stash = small_button(&STASH, Command::Stash.title())
        .disabled(!app.can_run_scm(Command::Stash))
        .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::Stash, tx))
        .build(k)
        .key("scm-stash");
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
        .children(repo.operation.map(|operation| {
            let button = |command: Command, label: &str| {
                Button::new(label)
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .disabled(app.scm.running.is_some() || !app.can_run_scm(command))
                    .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
                    .build(k)
                    .key(command.id())
            };
            let skip = operation.can_skip();
            let buttons = row()
                .gap(4.0)
                .child(button(Command::GoOn, "Continue"))
                .children(skip.then(|| button(Command::SkipCommit, "Skip")))
                .child(button(Command::Abort, "Abort"));
            col()
                .key("scm-operation")
                .w_full()
                .gap(6.0)
                .child(small(operation.title()).color(k.c.warning.fg))
                .child(buttons)
        }))
        .child(message)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(commit)
                .child(amend)
                .child(el().grow(1.0))
                .child(stash),
        )
        .children(others)
        .children(unnamed)
        .children(unsaved.map(|note| faint(&note).color(k.c.warning.fg)));

    changes_page(app, repo, top, k)
}

/// The list of what has changed, under `top`.
fn changes_page(app: &App, repo: &Repo, top: El, k: &Kit) -> El {
    let faint = |label: &str| {
        text(label.to_owned())
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap()
    };
    let guest = app.is_guest();
    let rows = app.rows(repo);
    let changes = &repo.changes;
    let nothing = [
        &changes.conflicts,
        &changes.staged,
        &changes.changed,
        &changes.untracked,
    ];
    let nothing = nothing.iter().all(|list| list.is_empty());
    let (keys, kit) = (Rc::clone(&rows), k.clone());
    let list = col()
        .key("scm-rows")
        .w_full()
        .virtual_rows_version(app.scm.rows_version)
        .virtual_rows(
            rows.len(),
            ROW,
            move |_: &App, at| match &keys[at] {
                Row::Title(group, _) => format!("scm-{group:?}").into(),
                Row::File(group, entry) => format!("scm-{group:?}-{}", entry.path).into(),
                Row::Stashes(_) => "stashes".into(),
                Row::Stash(stash) => format!("stash-{}", stash.id).into(),
                Row::Stashed(_, id, file) => format!("stashed-{id}-{}", file.path).into(),
            },
            move |_: &App, at| match &rows[at] {
                Row::Title(group, count) => title_row(*group, *count, guest, &kit),
                Row::File(group, entry) => file_row(*group, entry, guest, &kit),
                Row::Stashes(count) => list_title("Stashes", *count, &kit),
                Row::Stash(stash) => stash_row(stash, &kit),
                Row::Stashed(stash, id, file) => stashed_row(stash, id, file, &kit),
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

fn title_row(group: Group, count: usize, guest: bool, k: &Kit) -> El {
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
        _ if guest => vec![],
        Group::Conflicts => vec![],
        Group::Staged => vec![button(&UNSTAGE, "Unstage All", "unstage", |app, group| {
            app.unstage(app.entries(group).to_vec());
        })],
        Group::Changed | Group::Untracked => vec![discard(), stage()],
    };
    list_title(group.title(), count, k).children(buttons)
}

fn stash_row(stash: &Stash, k: &Kit) -> El {
    let button = |glyph, label: &str, id: &str, act: fn(&mut App, Stash)| {
        let own = stash.clone();
        small_button(glyph, label)
            .on_press(move |app: &mut App, _: &mut Tx| act(app, own.clone()))
            .build(k)
            .key(format!("stash-{id}-{}", stash.id))
    };
    let buttons = [
        button(&DISCARD, "Delete Stash", "delete", App::ask_delete_stash),
        button(&UNSTASH, "Apply and Keep", "apply", |app, stash| {
            app.unstash(stash, false);
        }),
        button(&PUSH, "Apply and Delete", "pop", |app, stash| {
            app.unstash(stash, true);
        }),
    ];
    let own = stash.clone();
    row()
        .role("button")
        .label(stash.title.clone())
        .w_full()
        .h(ROW)
        .pl(14.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .hover(k.c.hover)
        .hover_group()
        .cursor(rune::Cursor::Pointer)
        .on_press(move |app: &mut App, _: &mut Tx| app.toggle_stash(own.clone()))
        .child(rune::icon(&STASH, 16.0).color(k.c.text_muted))
        .child(
            text(stash.title.clone())
                .font(k.ty.small)
                .color(k.c.text_base)
                .help(format!("{}\n{}", stash.title, stash.date))
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(row().group_opacity(0.0, 1.0).children(buttons))
}

fn stashed_row(stash: &Stash, id: &str, file: &Touched, k: &Kit) -> El {
    let (letter, color) = git::badge(file.state, k);
    let name = file.path.rsplit('/').next().unwrap_or_default();
    let (own, commit, touched) = (stash.clone(), id.to_owned(), file.clone());
    row()
        .role("button")
        .label(file.path.clone())
        .w_full()
        .h(ROW)
        .pl(34.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .hover(k.c.hover)
        .cursor(rune::Cursor::Pointer)
        .on_press(move |app: &mut App, tx: &mut Tx| {
            app.open_stashed(&own, commit.clone(), &touched, tx);
        })
        .child(rune::icon(file_icon(name), 16.0))
        .child(
            text(file.path.clone())
                .font(k.ty.small)
                .color(color)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(text(letter).font(k.ty.small_medium).color(color).w(12.0))
}

fn list_title(title: &'static str, count: usize, k: &Kit) -> El {
    row()
        .w_full()
        .h(ROW)
        .pl(14.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .child(text(title).font(k.ty.small_medium).color(k.c.text_base))
        .child(
            text(count.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
        .child(el().grow(1.0))
}

fn file_row(group: Group, entry: &Entry, guest: bool, k: &Kit) -> El {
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
    if !guest && matches!(group, Group::Changed | Group::Untracked) {
        buttons.push(button(
            &DISCARD,
            "Discard Changes",
            "discard",
            |app, group, entry| {
                app.ask_discard(group, vec![entry]);
            },
        ));
    }
    let stage = || match group {
        Group::Staged => button(&UNSTAGE, "Unstage", "unstage", |app, _, entry| {
            app.unstage(vec![entry])
        }),
        _ => button(&STAGE, "Stage", "stage", |app, _, entry| {
            app.stage(vec![entry])
        }),
    };
    buttons.extend((!guest).then(stage));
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
        .cursor(rune::Cursor::Pointer)
        .on_press(move |app: &mut App, tx: &mut Tx| app.open_entry_changes(group, &own, tx))
        .child(rune::icon(file_icon(name), 16.0))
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
