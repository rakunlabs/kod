use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use kod_core::command::Command;
use kod_core::file::{self, Format, LoadError, Loaded, SaveError, Stamp};
use kod_core::git::graph::{Details, Node, Touched};
use kod_core::git::plan::Plan;
use kod_core::git::repo::Branch;
use kod_core::git::{Author, Change, Commit, Status};
use kod_core::runnable::Found;
use kod_core::search::{Matches, Replacement};
use kod_core::text::toggle_comment;
use kod_core::update::Version;
use kod_core::workspace::{self, Listing};
use kod_lang::{Indent, Language, Registry};
use kod_lsp::{Encoding, Position};
use rune::{
    CloseResponse, FileDialogOptions, Key, KeyEvent, Mods, QuitResponse, TextEdit, Tx, Waker,
};
use rune_kit::code_editor::CodeLayoutHandle;
use rune_kit::diff::FileDiff;
use rune_kit::shell::PaneState;
use rune_kit::{FileNode, FileTree, MenubarState, TreeModel};

use crate::agents::Agents;
use crate::columns::Columns;
use crate::conflicts::Conflicts;
use crate::copies::Written;
use crate::debug::{Debug, FoundFrame, Prepared, SessionId};
use crate::files::{Changes, Files, TREE};
use crate::find::{self, Find};
use crate::folds::Folds;
use crate::git::{Base, Git};
use crate::graph::Graph;
use crate::guides::Outline;
use crate::helpers::Helpers;
use crate::history::{Authors, Compared, Diffs};
use crate::keys::Shortcuts;
use crate::lines::Steps;
use crate::lint::{Linters, Report};
use crate::long::LongLines;
use crate::lsp::hints::Hints;
use crate::lsp::{
    ALL_ACTIONS, Lsp, Mark, REFACTORS, Reference, SOURCE_ACTIONS, ServerId, Show, Stops, Symbols,
    What, Words,
};
use crate::minimap::Minimap;
use crate::modes::Modes;
use crate::online::{self, Linked, Online, Seen};
use crate::paints::Paints;
use crate::panes::{Panes, tabs_key};
use crate::peek::Peek;
use crate::picker::{Choice, Picker, PickerKind};
use crate::places::Places;
use crate::preview::{self, Preview};
use crate::rebase::Rebase;
use crate::rows::Layout;
use crate::runs::{self, Job, Runnables};
use crate::scm::{Scm, Side};
use crate::scrolls::Scrolls;
use crate::sessions::{Restored, Sessions};
use crate::settings::{Appearance, AutoSave, Config, SettingsPage};
use crate::shared::{Hunk, Shared, moved, moved_range};
use crate::status::{StatusMenus, Zoom};
use crate::tabs::ContextMenu;
use crate::terminal::{TerminalId, Terminals};
use crate::trust::Trust;
use crate::updates::Updates;
use crate::viewer::{self, Page, Pictures, Viewer};

pub type DocId = u64;

/// From this size on, what is found in a text waits until typing pauses.
const LARGE: usize = 64 * 1024;
const REST: Duration = Duration::from_millis(150);
const AUTO_SAVE_DELAY: Duration = Duration::from_secs(1);

/// A place in a file that may not be open yet.
pub struct Place {
    pub range: kod_lsp::Range,
    pub encoding: Encoding,
}

impl Place {
    /// A line and the bytes in it, counted from 0.
    pub fn new(line: usize, columns: Range<usize>) -> Self {
        let at = |column| Position {
            line: line as u32,
            character: column as u32,
        };
        let range = kod_lsp::Range {
            start: at(columns.start),
            end: at(columns.end),
        };
        Self {
            range,
            encoding: Encoding::Utf8,
        }
    }
}

pub struct Doc {
    pub id: DocId,
    /// Its editor in the window. Each twin has another one.
    pub view: DocId,
    /// Where it is.
    pub pane: usize,
    /// The same document in other panes.
    pub twins: Vec<Doc>,
    /// `None` until a new file is first saved.
    pub path: Option<PathBuf>,
    pub edit: TextEdit,
    /// Set once an agent has changed the text too.
    pub shared: Option<Box<Shared>>,
    /// Set while the file is in a room.
    pub linked: Option<Linked>,
    /// Where others in the room are in the text.
    pub seen: Vec<Seen>,
    pub paints: Paints,
    /// Set for a file that is not text. Then `edit` is empty and must not be saved.
    pub viewer: Option<Viewer>,
    pub preview: Preview,
    pub language: Option<Language>,
    /// The name of the language that the user has chosen in place of the one for the file. Empty for
    /// plain text.
    pub chosen_language: Option<String>,
    pub format: Format,
    /// The indentation chosen for this file, in place of its language's.
    pub chosen_indent: Option<Indent>,
    /// Some lines end in `\r\n` and others don't.
    pub mixed_endings: bool,
    pub dirty: bool,
    /// The next file that is opened that way replaces it.
    pub temporary: bool,
    pub layout: CodeLayoutHandle,
    /// The directory a language server for the file works in.
    pub project: Option<PathBuf>,
    /// Problems in the text, by position.
    pub marks: Vec<Mark>,
    /// The places to fill in after a completion.
    pub stops: Option<Stops>,
    pub steps: Steps,
    /// The steps to undo that belong to one command of Vim or Helix.
    pub commands: Vec<Range<usize>>,
    pub command_start: usize,
    /// How many steps to undo the text has forgotten, as it only keeps the last ones.
    forgotten: usize,
    /// The number of the last step, and how many there were, when [`Self::changed`] last ran.
    history: (u64, usize),
    /// Where the text differs from the version in git.
    pub changes: Rc<[Change]>,
    pub base: Base,
    pub minimap: Minimap,
    pub outline: Outline,
    pub long: LongLines,
    pub folds: Folds,
    pub shape: Layout,
    pub symbols: Symbols,
    pub words: Words,
    pub hints: Hints,
    pub authors: Authors,
    /// The text for which a wait was started, and the last one that stayed the same during it.
    pub rest: (Option<u64>, Option<u64>),
    pub runs: Runnables,
    pub conflicts: Conflicts,
    /// For a file such as CSV.
    pub columns: Option<Columns>,
    /// The text that is going to be saved by itself.
    auto_saving: Option<(u64, Format)>,
    /// The length of the text when [`Self::changed`] last ran.
    len: usize,
    /// The text on disk, as last read or written.
    saved: String,
    saved_format: Format,
    pub stamp: Option<Stamp>,
    /// The version that linters have checked.
    pub linted: Option<Stamp>,
    saving: bool,
    /// It is being formatted, and saved after that. Each time has another number.
    pub formatting: Option<u64>,
    /// Saving was asked for again while a save was running.
    save_again: bool,
    close_after_save: bool,
}

impl Doc {
    fn new(id: DocId, view: DocId, pane: usize, loaded: Loaded) -> Self {
        let mut edit = TextEdit::new(loaded.text.clone());
        edit.set_caret(0);
        Self {
            id,
            view,
            pane,
            twins: Vec::new(),
            language: None,
            chosen_language: None,
            path: None,
            edit,
            shared: None,
            linked: None,
            seen: Vec::new(),
            paints: Paints::default(),
            viewer: None,
            preview: Preview::default(),
            format: loaded.format,
            chosen_indent: None,
            mixed_endings: loaded.text.contains("\r\n"),
            dirty: false,
            temporary: false,
            layout: CodeLayoutHandle::new(),
            project: None,
            marks: Vec::new(),
            stops: None,
            steps: Steps::default(),
            commands: Vec::new(),
            command_start: 0,
            forgotten: 0,
            history: (0, 0),
            changes: Rc::new([]),
            base: Base::default(),
            minimap: Minimap::default(),
            outline: Outline::default(),
            long: LongLines::default(),
            folds: Folds::default(),
            shape: Layout::default(),
            symbols: Symbols::default(),
            words: Words::default(),
            hints: Hints::default(),
            authors: Authors::default(),
            rest: (None, None),
            runs: Runnables::default(),
            conflicts: Conflicts::default(),
            columns: None,
            auto_saving: None,
            len: loaded.text.len(),
            saved: loaded.text,
            saved_format: loaded.format,
            stamp: loaded.stamp,
            linted: None,
            saving: false,
            formatting: None,
            save_again: false,
            close_after_save: false,
        }
    }

    pub fn empty(id: DocId, view: DocId, pane: usize) -> Self {
        let empty = Loaded {
            text: String::new(),
            format: Format::default(),
            stamp: None,
        };
        Self::new(id, view, pane, empty)
    }

    pub fn is_settings(&self) -> bool {
        matches!(self.viewer, Some(Viewer::Settings))
    }

    pub fn name(&self) -> String {
        match &self.viewer {
            Some(Viewer::Settings) => return "Settings".into(),
            Some(Viewer::Changes { title, .. } | Viewer::Preview { title, .. }) => {
                return title.clone();
            }
            Some(Viewer::Graph) => return "Git Graph".into(),
            Some(Viewer::Rebase) => return "Interactive Rebase".into(),
            _ => {}
        }
        match self.path.as_deref().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => "Untitled".into(),
        }
    }

    pub fn indent(&self) -> Indent {
        self.chosen_indent
            .or(self.language.as_ref().map(|language| language.indent))
            .unwrap_or_default()
    }

    pub fn has_debugger(&self) -> bool {
        let language = self.language.as_ref();
        let is_remote = self.path.as_deref().is_some_and(online::is_remote);
        let is_text = self.viewer.is_none() && !is_remote;
        is_text && language.is_some_and(|language| language.debugger.is_some())
    }

    /// How many steps to undo there were, with those that are forgotten.
    pub fn undo_steps(&self) -> usize {
        let own = || self.forgotten + self.edit.history_len().0;
        self.shared_steps().unwrap_or_else(own)
    }

    /// Looking through all of it for each letter that is typed would slow typing down.
    pub fn is_large(&self) -> bool {
        self.edit.text.len() > LARGE
    }

    /// Whether typing has paused, for a large text.
    pub fn has_rested(&self) -> bool {
        !self.is_large() || self.rest.1 == Some(self.edit.content_revision())
    }

    pub fn is_saving(&self) -> bool {
        self.saving || self.formatting.is_some()
    }

    /// Replaces the whole text in one step to undo.
    pub fn set_text(&mut self, text: &str, caret: usize) {
        self.show_long_lines();
        self.edit.clear_extra_carets();
        self.edit.set_selection(0, self.edit.text.len());
        self.edit.insert(text);
        self.edit.set_caret(text.floor_char_boundary(caret));
        self.changed();
    }

    /// The text on the disk, as it is known here.
    pub fn saved_text(&self) -> &str {
        &self.saved
    }

    pub fn set_saved(&mut self, text: String, format: Format) {
        (self.saved, self.saved_format) = (text, format);
        self.changed();
    }

    /// An answer about saving does not come any more.
    pub fn saving_ended(&mut self) {
        (self.saving, self.save_again) = (false, false);
        self.close_after_save = false;
    }

    /// Follows changes that did not come from the editor.
    pub fn others_changed(&mut self, hunks: &[Hunk]) {
        let to = |at: usize| moved(at, hunks, false);
        for mark in &mut self.marks {
            mark.range = moved_range(&mark.range, hunks);
        }
        self.words.move_tokens(to);
        self.hints.follow(to);
        self.paints.follow(hunks, &self.edit.text);
        if let Some(stops) = &mut self.stops {
            for hunk in hunks.iter().rev() {
                stops.replaced(hunk.old.clone(), hunk.new.len());
            }
        }
        // These steps are not the user's, and the marks are where they belong.
        self.history = (self.edit.history_group_id(), self.edit.history_len().0);
        self.len = self.edit.text.len();
        let stops = self.stops.take();
        self.changed();
        self.stops = stops;
    }

    /// Has to run after every edit. Returns how much longer the text is.
    pub fn changed(&mut self) -> isize {
        let (id, count) = (self.edit.history_group_id(), self.edit.history_len().0);
        let added = id.saturating_sub(self.history.0) as usize;
        if added > 0 {
            self.forgotten += (self.history.1 + added).saturating_sub(count);
        }
        self.history = (id, count);
        self.share(added > 0);
        self.follow_paints();
        self.dirty = match &mut self.linked {
            // What is saved is known there.
            Some(linked) => {
                linked.dirty |= linked.has_changes();
                linked.dirty
            }
            None => self.edit.text != self.saved || self.format != self.saved_format,
        };
        self.temporary &= !self.dirty;
        self.mixed_endings = self.edit.text.contains("\r\n");
        let grown = self.edit.text.len() as isize - self.len as isize;
        self.len = self.edit.text.len();
        self.hide_long_lines();
        self.move_marks(grown);
        self.move_folds();
        self.update_twins();
        let caret = self.edit.focus;
        self.stops.take_if(|stops| !stops.typed(grown, caret));
        grown
    }
}

/// A question that has to be answered before the user can go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prompt {
    CloseTab(DocId),
    /// Those in [`App::closing`].
    CloseTabs,
    Quit,
    /// Whether to delete [`Files::asked`], for good or to the trash.
    Delete {
        permanent: bool,
    },
    /// Whether to move [`Files::asked`].
    Move,
    /// Whether to do [`Find::plan`].
    Replace,
    /// Whether to lose the changes of [`Scm::asked`].
    Discard,
    /// Whether to lose what was done since a merge or rebase began.
    Abort,
    /// Whether to lose the commit that a rebase is at, and what was done since.
    Skip,
    /// Whether to put the current branch on [`Scm::onto`].
    Rebase,
    /// Whether to replace the branch on the remote.
    ForcePush,
    /// Whether to lose [`Scm::asked_stash`].
    DeleteStash,
    /// The file changed on disk since it was opened.
    Overwrite(DocId),
    /// Whether [`Trust::asking`] may run code.
    Trust,
    /// Whether guests may write in the new room.
    CreateRoom,
    /// Whether to go into [`Online::asked`].
    JoinRoom,
    /// Whether the computers of [`Online::inviting`] may read the invitation.
    InviteFriend,
}

/// Something to do in the window.
pub type GoOn = Box<dyn FnOnce(&mut App, &mut Tx) + Send>;

pub enum Message {
    /// One that is only good while the same folder is open.
    OfFolder {
        folder: u64,
        message: Box<Message>,
    },
    Listed {
        root: PathBuf,
        listing: Listing,
    },
    Loaded {
        path: PathBuf,
        project: PathBuf,
        place: Option<Place>,
        result: Result<Loaded, LoadError>,
    },
    Reloaded {
        id: DocId,
        result: Result<Loaded, LoadError>,
    },
    Saved {
        id: DocId,
        path: PathBuf,
        project: PathBuf,
        text: String,
        format: Format,
        result: Result<Stamp, SaveError>,
    },
    Searched {
        generation: u64,
        result: Matches,
    },
    ReplacePlanned {
        generation: u64,
        plan: Vec<Replacement>,
    },
    Replaced {
        written: Vec<PathBuf>,
        errors: Vec<String>,
    },
    Server {
        server: ServerId,
        event: kod_lsp::Event,
    },
    Viewed {
        id: DocId,
        path: PathBuf,
        result: Result<Viewer, String>,
    },
    PageDrawn {
        id: DocId,
        index: usize,
        page: Page,
    },
    /// Nothing was typed for a while.
    Rested {
        id: DocId,
        revision: u64,
    },
    /// The changes of a large text.
    Marked {
        id: DocId,
        revision: u64,
        changes: Vec<Change>,
    },
    RunsFound {
        id: DocId,
        revision: u64,
        found: Vec<Found>,
    },
    /// What can be run in a file, by the programs that its project has.
    RunsKnown {
        id: DocId,
        finder: runs::Known,
    },
    /// Files that are open but not on the disk any more.
    Gone(Vec<(DocId, PathBuf)>),
    /// The first of some calls whose file is there.
    FrameFound {
        session: SessionId,
        found: Option<FoundFrame>,
    },
    /// A job of git has ended.
    GitDone(Result<(), String>),
    /// The commits for an interactive rebase.
    RebasePlanned(Result<Plan, String>),
    /// A file that git may have changed.
    Reread {
        id: DocId,
        result: Result<Loaded, LoadError>,
    },
    /// What the last commit says.
    LastCommit(Option<String>),
    /// For a picker that chooses one of them.
    Branches(PickerKind, Vec<Branch>),
    StashFiles {
        id: String,
        files: Vec<(String, Touched)>,
    },
    Graph {
        count: usize,
        nodes: Option<Vec<Node>>,
    },
    CommitDetails {
        id: String,
        details: Option<Details>,
    },
    CommitDiff {
        id: String,
        files: Vec<FileDiff>,
        /// It is not too large.
        whole: bool,
    },
    Compared(Compared),
    GitStatus {
        root: PathBuf,
        status: Option<Status>,
    },
    GitBase {
        id: DocId,
        path: PathBuf,
        text: Option<String>,
    },
    /// The program to debug is built, or there is nothing to build.
    Prepared {
        session: SessionId,
        result: Result<Prepared, String>,
    },
    Debugger {
        session: SessionId,
        event: kod_dap::Event,
    },
    /// Something happened in the room with a number.
    Room {
        number: u64,
        event: kod_room::Event,
    },
    /// An agent wants something.
    Agent(kod_mcp::Call),
    /// It is time to look again at what agents wait for.
    AgentsDue,
    /// Goes on in the window after some work elsewhere.
    Then(GoOn),
    /// A piece of a file for a copy of the room.
    CopyWritten {
        id: u64,
        written: Written,
    },
    CopySaved {
        id: u64,
        note: String,
    },
    /// A file that an agent needs.
    AgentOpened {
        path: PathBuf,
        project: PathBuf,
        result: Result<Loaded, LoadError>,
    },
    Terminal {
        id: TerminalId,
        event: crate::terminal::Event,
    },
    /// A command in a terminal had some time to run.
    CommandRan,
    AutoSave {
        id: DocId,
        version: (u64, Format),
    },
    FontChecked {
        font: String,
        installed: bool,
    },
    FontsListed(Vec<String>),
    HoverRested {
        generation: u64,
    },
    Places {
        doc: DocId,
        what: What,
        show: Show,
        found: Vec<Reference>,
    },
    History {
        path: PathBuf,
        commits: Option<Vec<Commit>>,
    },
    Authors {
        id: DocId,
        lines: Vec<Arc<Author>>,
    },
    WebPage {
        url: Option<String>,
        copy: bool,
    },
    Linted(Report),
    FilesDone(Changes),
    /// Files that are not open were changed for a server.
    FilesChanged {
        server: ServerId,
        written: Vec<PathBuf>,
        error: Option<String>,
    },
    FormatTimedOut {
        id: DocId,
        formatting: u64,
    },
    /// The answer of a formatter that is not a language server. `None` when it is not installed.
    Formatted {
        id: DocId,
        revision: u64,
        result: Result<Option<String>, String>,
    },
    /// The tabs of a session that has ended.
    Restored(Restored),
    /// It is time to write the session.
    SessionDue,
    SessionWritten(Result<(), String>),
    /// It is time to look for a new version.
    UpdateDue,
    /// The version that is newer than this one.
    UpdateChecked(Result<Option<Version>, String>),
    UpdateInstalled {
        version: Version,
        result: Result<(), String>,
    },
}

pub struct App {
    pub root: Option<PathBuf>,
    /// Counts the folders that were opened.
    folder: u64,
    pub files: TreeModel<FileNode<()>>,
    /// Every file in the folder, relative to the root.
    pub paths: Vec<String>,
    pub file_ops: Files,
    pub docs: Vec<Doc>,
    pub active: Option<DocId>,
    pub panes: Panes,
    pub context: Option<ContextMenu>,
    /// The files that are being opened in a temporary tab.
    pub glances: HashSet<PathBuf>,
    /// The tabs to close once they are saved.
    pub closing: Vec<DocId>,
    pub sidebar: PaneState,
    pub menu: MenubarState,
    pub status_menus: StatusMenus,
    pub zoom: Zoom,
    /// What is kept for the next start.
    pub state_file: Option<PathBuf>,
    pub sessions: Sessions,
    pub trust: Trust,
    pub updates: Updates,
    pub terminals: Terminals,
    pub debug: Debug,
    pub config: Config,
    pub notice: Option<String>,
    pub prompt: Option<Prompt>,
    pub find: Find,
    pub places: Places,
    /// The line that was last copied without selecting it.
    pub copied_line: Option<String>,
    pub picker: Option<Picker>,
    pub peek: Option<Peek>,
    pub job: Option<Job>,
    pub diffs: Diffs,
    pub settings_page: SettingsPage,
    pub modes: Modes,
    pub lsp: Lsp,
    pub agents: Agents,
    pub online: Online,
    pub linters: Linters,
    pub git: Git,
    pub helpers: Helpers,
    pub scm: Scm,
    pub graph: Graph,
    pub scrolls: Scrolls,
    pub rebase: Option<Rebase>,
    pub pictures: Option<Rc<Pictures>>,
    /// Tells when formulas in Markdown are drawn.
    math: rune_kit::math::Client,
    /// Counts folder searches, so that an outdated one can tell and stop.
    pub search_generation: Arc<AtomicU64>,
    pub languages: Registry,
    /// Where the user's own language packs are.
    pub language_dir: Option<PathBuf>,
    pub shortcuts: Shortcuts,
    next_id: DocId,
    /// Quit once every document is saved.
    quitting: bool,
    startup: Vec<PathBuf>,
    /// The invitation that kod was started with.
    pub invited: Option<String>,
    waker: Option<Waker>,
    sender: Sender<Message>,
    messages: Receiver<Message>,
}

impl App {
    /// `paths` are the files and folders to open at startup.
    pub fn new(paths: Vec<PathBuf>, language_dir: Option<&Path>) -> Self {
        let mut languages = Registry::builtin();
        let errors = language_dir
            .map(|dir| languages.load_dir(dir))
            .unwrap_or_default();
        let (sender, messages) = channel();
        Self {
            root: None,
            folder: 0,
            files: TreeModel::new().multi_select(true),
            file_ops: Files::default(),
            paths: Vec::new(),
            docs: Vec::new(),
            active: None,
            panes: Panes::default(),
            context: None,
            glances: HashSet::new(),
            closing: Vec::new(),
            sidebar: PaneState::new(240.0).range(160.0, 600.0),
            menu: MenubarState::new(),
            status_menus: StatusMenus::default(),
            zoom: Zoom::default(),
            state_file: None,
            sessions: Sessions::default(),
            trust: Trust::default(),
            updates: Updates::default(),
            terminals: Terminals::default(),
            debug: Debug::default(),
            config: Config::default(),
            notice: errors
                .first()
                .map(|e| format!("Could not load a language pack: {e}")),
            prompt: None,
            find: Find::default(),
            places: Places::default(),
            copied_line: None,
            picker: None,
            peek: None,
            job: None,
            diffs: Diffs::default(),
            settings_page: SettingsPage::default(),
            modes: Modes::default(),
            lsp: Lsp::default(),
            agents: Agents::default(),
            online: Online::default(),
            linters: Linters::default(),
            git: Git::default(),
            helpers: Helpers::default(),
            scm: Scm::default(),
            graph: Graph::default(),
            scrolls: Scrolls::default(),
            rebase: None,
            pictures: None,
            math: rune_kit::math::Client::default(),
            search_generation: Arc::default(),
            languages,
            language_dir: language_dir.map(Path::to_owned),
            shortcuts: Shortcuts::default(),
            next_id: 1,
            quitting: false,
            startup: paths,
            invited: None,
            waker: None,
            sender,
            messages,
        }
    }

    pub fn start(&mut self, waker: Waker) {
        self.pictures = Some(Rc::new(Pictures::new(waker.clone())));
        self.math.set_waker(waker.clone());
        self.waker = Some(waker);
        let paths = std::mem::take(&mut self.startup);
        let mut files = Vec::new();
        for path in &paths {
            if path.is_dir() {
                self.open_folder(path.clone());
            } else {
                self.open_file(path.clone(), None);
                files.push(path);
            }
        }
        let invited = self.invited.take();
        self.restore_start(!files.is_empty() || invited.is_some());
        if let Some(link) = invited {
            self.ask_join(&link);
        }
    }

    pub fn doc(&self, id: DocId) -> Option<&Doc> {
        self.docs.iter().find(|doc| doc.id == id)
    }

    pub fn doc_mut(&mut self, id: DocId) -> Option<&mut Doc> {
        self.docs.iter_mut().find(|doc| doc.id == id)
    }

    pub fn active_doc(&self) -> Option<&Doc> {
        self.doc(self.active?)
    }

    /// Does work off the UI thread and delivers what it returns to [`Self::poll`].
    pub fn spawn(&mut self, work: impl FnOnce() -> Message + Send + 'static) {
        self.spawn_after(Duration::ZERO, work);
    }

    pub fn spawn_after(
        &mut self,
        delay: Duration,
        work: impl FnOnce() -> Message + Send + 'static,
    ) {
        let deliver = self.deliver();
        let work = move || deliver(work());
        let spawned = if delay.is_zero() {
            rune::task::spawn("kod-work", work)
        } else {
            rune::task::spawn_after("kod-work", delay, work)
        };
        if let Err(e) = spawned {
            self.notice = Some(format!("Could not start a background task: {e}"));
        }
    }

    /// As [`Self::spawn`], for an answer that means nothing once another folder is open.
    pub fn spawn_here(&mut self, work: impl FnOnce() -> Message + Send + 'static) {
        let folder = self.folder;
        self.spawn(move || Message::OfFolder {
            folder,
            message: Box::new(work()),
        });
    }

    /// Sends messages to [`Self::poll`] from any thread.
    pub fn deliver(&self) -> impl Fn(Message) + Send + 'static {
        let sender = self.sender.clone();
        let waker = self.waker.clone();
        move |message| {
            if sender.send(message).is_ok()
                && let Some(wake) = &waker
            {
                wake();
            }
        }
    }

    /// What [`Self::deliver`] uses, for what has to be cloned.
    pub fn outside(&self) -> (Sender<Message>, Option<Waker>) {
        (self.sender.clone(), self.waker.clone())
    }

    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        while let Ok(message) = self.messages.try_recv() {
            changed = true;
            let message = match message {
                Message::OfFolder { folder, message } if folder == self.folder => *message,
                Message::OfFolder { .. } => continue,
                message => message,
            };
            match message {
                Message::OfFolder { .. } => {}
                Message::Listed { root, listing } => self.listed(root, listing, tx),
                Message::Loaded {
                    path,
                    project,
                    place,
                    result,
                } => self.loaded(path, project, place, result, tx),
                Message::Reloaded { id, result } => self.reloaded(id, result),
                Message::Saved {
                    id,
                    path,
                    project,
                    text,
                    format,
                    result,
                } => self.saved(id, path, project, (text, format), result, tx),
                Message::Searched { generation, result } => self.searched(generation, result),
                Message::ReplacePlanned { generation, plan } => {
                    self.replace_planned(generation, plan);
                }
                Message::Replaced { written, errors } => self.replaced(&written, &errors),
                Message::Server { server, event } => self.on_server(server, event, tx),
                Message::Viewed { id, path, result } => self.viewed(id, path, result, tx),
                Message::PageDrawn { id, index, page } => self.page_drawn(id, index, page),
                Message::GitStatus { root, status } => self.git_status(root, status, tx),
                Message::GitBase { id, path, text } => self.git_base(id, path, text),
                Message::Prepared { session, result } => self.prepared(session, result, tx),
                Message::Debugger { session, event } => self.on_debugger(session, event),
                Message::Terminal { id, event } => self.on_terminal(id, event, tx),
                Message::Room { number, event } => self.on_room(number, event, tx),
                Message::Agent(call) => self.agent_called(call),
                Message::AgentsDue => self.agents_due(),
                Message::Then(go_on) => go_on(self, tx),
                Message::CopyWritten { id, written } => self.copy_written(id, written),
                Message::CopySaved { id, note } => self.copy_saved(id, note),
                Message::AgentOpened {
                    path,
                    project,
                    result,
                } => self.agent_opened(path, project, result, tx),
                Message::CommandRan => self.command_ran(),
                Message::AutoSave { id, version } => self.auto_save(id, version),
                Message::FontChecked { font, installed } => {
                    if !installed {
                        self.notice = Some(format!("The font {font} is not installed"));
                    }
                }
                Message::FontsListed(names) => self.fonts_listed(names),
                Message::HoverRested { generation } => self.hover_rested(generation),
                Message::FilesDone(done) => self.files_done(done),
                Message::Linted(report) => self.linted(report),
                Message::Places {
                    doc,
                    what,
                    show,
                    found,
                } => self.show_places(doc, what, show, found, tx),
                Message::History { path, commits } => self.history_came(path, commits, tx),
                Message::Compared(found) => self.compared(found),
                Message::Rested { id, revision } => {
                    if let Some(doc) = self.doc_mut(id) {
                        doc.rest.1 = Some(revision);
                    }
                }
                Message::Marked {
                    id,
                    revision,
                    changes,
                } => self.marked(id, revision, changes),
                Message::RunsFound {
                    id,
                    revision,
                    found,
                } => self.runs_found(id, revision, found),
                Message::RunsKnown { id, finder } => self.runs_known(id, finder),
                Message::Gone(gone) => self.close_these(gone, tx),
                Message::FrameFound { session, found } => self.frame_found(session, found, tx),
                Message::GitDone(result) => self.git_done(result, tx),
                Message::RebasePlanned(plan) => self.rebase_planned(plan, tx),
                Message::Reread { id, result } => self.reread(id, result),
                Message::LastCommit(message) => self.last_message_came(message),
                Message::Branches(kind, branches) => self.branches_came(kind, branches, tx),
                Message::StashFiles { id, files } => self.stash_files_came(&id, files),
                Message::Graph { count, nodes } => self.graph_came(count, nodes),
                Message::CommitDetails { id, details } => self.details_came(&id, details),
                Message::CommitDiff { id, files, whole } => self.diff_came(&id, files, whole),
                Message::Authors { id, lines } => self.authors_came(id, lines),
                Message::WebPage { url, copy } => self.web_page_found(url, copy, tx),
                Message::FilesChanged {
                    server,
                    written,
                    error,
                } => self.files_changed(server, written, error),
                Message::Formatted {
                    id,
                    revision,
                    result,
                } => self.formatter_done(id, revision, result),
                Message::Restored(found) => self.restored(found, tx),
                Message::SessionDue => self.write_session(),
                Message::SessionWritten(result) => self.session_written(result),
                Message::UpdateDue => self.updates.due = true,
                Message::UpdateChecked(found) => self.update_checked(found),
                Message::UpdateInstalled { version, result } => {
                    self.update_installed(version, result);
                }
                Message::FormatTimedOut { id, formatting } => {
                    let doc = self.doc(id);
                    if doc.is_some_and(|doc| doc.formatting == Some(formatting)) {
                        self.save_formatted(id);
                    }
                }
            }
        }
        self.sync_modes();
        changed |= self.sync_folds(tx);
        changed |= self.sync_long_lines(tx);
        self.sync_files();
        self.sync_places();
        self.sync_font(tx);
        changed |= self.sync_trust();
        self.sync_servers();
        self.sync_agents(tx);
        changed |= self.sync_room(tx);
        self.sync_symbols();
        self.sync_words();
        self.sync_hints();
        self.sync_link(tx);
        self.sync_graph(tx);
        self.sync_authors();
        self.sync_linters();
        self.sync_terminals();
        self.sync_covered(tx);
        self.sync_tab_drag();
        changed |= self.sync_previews(tx);
        changed |= self.math.changed();
        changed |= self.sync_columns();
        changed |= self.sync_typing();
        changed |= self.sync_shown_find();
        changed |= self.sync_peek();
        changed |= self.sync_conflicts(tx);
        self.sync_rest();
        changed |= self.sync_debug();
        changed |= self.sync_runs();
        changed |= self.sync_job(tx);
        changed |= self.sync_changes();
        changed |= self.for_other_panes(|app| {
            app.sync_symbols();
            app.sync_words();
            app.sync_hints();
            app.sync_rest();
            let columns = app.sync_columns();
            let runs = app.sync_runs();
            app.sync_changes() | runs | columns
        });
        for doc in &mut self.docs {
            changed |= doc.update_twins();
        }
        self.schedule_auto_save();
        self.sync_session();
        self.sync_updates();
        changed
    }

    pub fn on_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if !self.has_dialog() && self.record_key(event, tx) {
            return true;
        }
        self.follow_focus();
        if self.prompt.is_some() {
            // This one can come while the user types, and a space would press its button.
            let types = matches!(&event.key, Key::Text(text) if text == " ");
            return types && !tx.text_focused() && self.prompt == Some(Prompt::Trust);
        }
        // The editor keeps the focus while text in a card is selected.
        if event.is_command('c')
            && let Some(selected) = tx.text_selection()
            && !selected.text.is_empty()
        {
            let text = selected.text.clone();
            tx.copy(text);
            return true;
        }
        let command = self.shortcuts.find(event, tx);
        if self.picker.is_some() {
            use Command::{GoToFile, GoToLine, ReplaceInFolder, SearchFolder, ShowCommands};
            let searching = self.is_searching_folder();
            return match command {
                Some(
                    command @ (GoToFile | GoToLine | SearchFolder | ReplaceInFolder | ShowCommands),
                ) => {
                    self.run(command, tx);
                    true
                }
                Some(command) if searching && command.is_for_find() => {
                    self.run_find(command, tx);
                    true
                }
                // The others act on what is behind the picker.
                Some(_) => true,
                None => self.picker_key(event, tx),
            };
        }
        let menus = self.menu.is_open() || self.status_menus.is_open() || self.context.is_some();
        if self.terminals.focused && !menus {
            return self.terminal_key(event, command, tx);
        }
        if !menus && self.files_key(event, tx) {
            return true;
        }
        if !menus && self.peek_key(event, tx) {
            return true;
        }
        if !menus && self.modes_key(event, tx) {
            return true;
        }
        let text_focused = self.active_doc().is_some_and(|doc| doc.edit.focused);
        let command = command.filter(|command| text_focused || !command.is_for_text());
        let finding = self.find.open && tx.focus_within(find::PLACE);
        let command = command.filter(|command| finding || !command.is_for_find());
        if let Some(command) = command {
            self.menu.close();
            self.status_menus.close();
            self.context = None;
            self.run(command, tx);
            return true;
        }
        if menus {
            return false;
        }
        if text_focused && self.undo_key(event, tx) {
            return true;
        }
        if self.folds_key(event) {
            return true;
        }
        if self.typing_key(event) || self.line_clipboard_key(event, tx) {
            return true;
        }
        let escape = event.key == Key::Escape && event.mods == Mods::NONE;
        if escape
            && self.find.open
            && self
                .active_doc()
                .is_some_and(|doc| !doc.edit.has_extra_carets())
        {
            self.close_find(tx);
            return true;
        }
        false
    }

    /// Whether a command has something to act on.
    pub fn can_run(&self, command: Command) -> bool {
        use Command::*;
        match command {
            command if command.is_for_text() => {
                self.active_doc().is_some_and(|doc| doc.viewer.is_none())
            }
            command if command.is_for_debugger() => self.can_debug(command),
            command if command.is_for_conflicts() => self.can_run_conflicts(),
            command if command.is_for_find() => self.find.open,
            command if command.is_for_panes() => self.can_run_panes(command),
            command if command.is_for_files() => self.can_run_files(command),
            command if command.is_for_rooms() => self.can_run_room(command),
            CloseTab | NextTab | PreviousTab => self.active.is_some(),
            CloseOtherTabs | CloseTabsRight | CloseTabsLeft | CloseSavedTabs | CloseAllTabs
            | KeepTab | CopyPath | CopyRelativePath => self
                .active
                .is_some_and(|id| self.can_run_on_tab(command, id)),
            UndoAgent => self
                .active_doc()
                .is_some_and(|doc| doc.can_step_agent(true)),
            RedoAgent => self
                .active_doc()
                .is_some_and(|doc| doc.can_step_agent(false)),
            ClearHighlights => self.docs.iter().any(|doc| !doc.paints.is_empty()),
            GoBack => self.can_go(true),
            GoForward => self.can_go(false),
            CloseTerminal => self.terminals.active().is_some(),
            AlignColumns | ShrinkColumns => {
                self.active_doc().is_some_and(|doc| doc.columns.is_some())
            }
            CheckUpdates => self.updates.can_check(),
            Update => self.updates.can_update(),
            TrustFolder => self.restricted().is_some(),
            TogglePreview => self
                .active_doc()
                .is_some_and(|doc| preview::has_preview(doc) || preview::source(doc).is_some()),
            Rename => self.server_can(|server| server.rename),
            Format => self.can_format(),
            FormatSelection => self.server_can(|server| server.range_formatting),
            GoToSymbol => self.server_can(|server| server.symbols),
            GoToFolderSymbol => self.server_can(|server| server.folder_symbols),
            FixProblem | Refactor | SourceAction => self.server_can(|server| server.actions),
            OlderChange => self.can_step_change(true),
            NewerChange => self.can_step_change(false),
            StageChange | DiscardChange => self.can_use_git(),
            StageFile | UnstageFile | StageAll | UnstageAll | Commit | GitFetch | GitPull
            | GitPush | ForcePush | SwitchBranch | NewBranch | MergeBranch | RebaseOnto
            | EditCommits | GoOn | SkipCommit | Abort | Stash | ApplyStash | PopStash => {
                self.can_run_scm(command)
            }
            CherryPick | RevertCommit | RebaseHere | EditFromHere | BranchHere | CopyCommitId => {
                self.selected_commit()
                    .is_some_and(|at| self.can_run_on_commit(command, at))
            }
            GitGraph => self.local_root().is_some(),
            ShowGit | ShowFiles => self.root.is_some(),
            OpenChanges | FileHistory | OpenOnWeb | CopyWebLink => self.can_use_git(),
            command if What::of(command).is_some() => {
                What::of(command).is_some_and(|(what, _)| self.can_find_places(what))
            }
            RunHere | DebugHere => self.active_doc().is_some_and(|doc| !doc.runs.is_empty()),
            Save | SaveAs | Undo | Redo | Cut | Copy | Paste | SelectAll | Find | Replace
            | FindNext | FindPrevious | GoToLine | Complete | ShowParameters | NextProblem
            | ChooseLanguage | ToggleComment => {
                self.active_doc().is_some_and(|doc| doc.viewer.is_none())
            }
            ReplaceInFolder | RefreshFiles => self.local_root().is_some(),
            GoToFile | SearchFolder | ToggleSidebar => self.root.is_some(),
            _ => true,
        }
    }

    pub fn run(&mut self, command: Command, tx: &mut Tx) {
        let viewing = self.active_doc().is_some_and(|doc| doc.viewer.is_some());
        if viewing && !self.can_run(command) {
            return;
        }
        match command {
            Command::NewFile => {
                let empty = Loaded {
                    text: String::new(),
                    format: Format::default(),
                    stamp: None,
                };
                let id = self.add_doc(None, None, empty);
                self.select(id, tx);
            }
            Command::OpenFile => {
                let options = self.dialog("Open File");
                tx.open_file(options, |app: &mut App, answer, _| match answer {
                    Ok(Some(path)) => app.open_file(path, None),
                    Ok(None) => {}
                    Err(e) => app.notice = Some(format!("Could not show the file dialog: {e}")),
                });
            }
            Command::OpenFolder => {
                let options = self.dialog("Open Folder");
                tx.open_folder(options, |app: &mut App, answer, _| match answer {
                    Ok(Some(path)) => app.enter_folder(path),
                    Ok(None) => {}
                    Err(e) => app.notice = Some(format!("Could not show the file dialog: {e}")),
                });
            }
            Command::OpenRecent => self.open_recent(tx),
            Command::Save => {
                if let Some(id) = self.active {
                    self.save(id, tx);
                }
            }
            Command::SaveAs => {
                if let Some(id) = self.active {
                    self.save_as(id, tx);
                }
            }
            Command::CloseTab => {
                if let Some(id) = self.active {
                    self.close(id, tx);
                }
            }
            Command::CloseOtherTabs
            | Command::CloseTabsRight
            | Command::CloseTabsLeft
            | Command::CloseSavedTabs
            | Command::CloseAllTabs
            | Command::KeepTab
            | Command::CopyPath
            | Command::CopyRelativePath => {
                if let Some(id) = self.active {
                    self.run_on_tab(command, id, tx);
                }
            }
            Command::NextTab => self.step_tab(1, tx),
            Command::PreviousTab => self.step_tab(-1, tx),
            Command::Undo => self.step_active(true, tx),
            Command::Redo => self.step_active(false, tx),
            Command::UndoAgent => self.step_agent(true, tx),
            Command::RedoAgent => self.step_agent(false, tx),
            Command::FollowAgent => self.agents.follow = !self.agents.follow,
            Command::ClearHighlights => self.clear_paints(),
            Command::Cut => {
                if self.copy(tx) {
                    self.edit_active(tx, |edit| edit.insert(""));
                }
            }
            Command::Copy => {
                self.copy(tx);
                self.focus_editor(tx);
            }
            Command::Paste => {
                tx.read_clipboard(|app: &mut App, content, tx| {
                    let text = content.text();
                    if !text.is_empty() {
                        app.edit_active(tx, |edit| {
                            edit.paste(text);
                        });
                    }
                });
            }
            Command::SelectAll => {
                if let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) {
                    doc.show_long_lines();
                    doc.edit.clear_extra_carets();
                    doc.edit.set_selection(0, doc.edit.text.len());
                }
                self.focus_editor(tx);
            }
            Command::Find => self.open_find(tx),
            Command::Replace => self.open_replace(tx),
            Command::FindNext => self.step_find(true, tx),
            Command::FindPrevious => self.step_find(false, tx),
            Command::GoToLine => {
                if self.active.is_some() {
                    self.open_picker(PickerKind::Line, tx);
                }
            }
            Command::GoToFile => self.open_picker(PickerKind::Files, tx),
            Command::SearchFolder => self.open_picker(PickerKind::Search, tx),
            Command::ReplaceInFolder => {
                self.find.replacing = true;
                self.open_picker(PickerKind::Search, tx);
            }
            Command::ShowCommands => self.open_picker(PickerKind::Commands, tx),
            Command::Complete => self.complete(),
            Command::ShowParameters => {
                if !self.show_call() {
                    self.notice = Some("No language server can show parameters here".into());
                }
            }
            Command::Format => self.format(),
            Command::FormatSelection => self.format_selection(),
            Command::GoToSymbol => self.open_symbols(PickerKind::Symbols, tx),
            Command::GoToFolderSymbol => self.open_symbols(PickerKind::FolderSymbols, tx),
            Command::Rename => self.start_rename(tx),
            Command::FixProblem => self.find_actions(ALL_ACTIONS),
            Command::Refactor => self.find_actions(REFACTORS),
            Command::SourceAction => self.find_actions(SOURCE_ACTIONS),
            Command::RunHere => self.run_at_caret(false, tx),
            Command::DebugHere => self.run_at_caret(true, tx),
            Command::OlderChange => self.step_change(true),
            Command::NewerChange => self.step_change(false),
            Command::StageChange => self.change_here(false),
            Command::DiscardChange => self.change_here(true),
            Command::StageFile
            | Command::UnstageFile
            | Command::StageAll
            | Command::UnstageAll
            | Command::Commit
            | Command::GitFetch
            | Command::GitPull
            | Command::GitPush
            | Command::ForcePush
            | Command::SwitchBranch
            | Command::NewBranch
            | Command::MergeBranch
            | Command::RebaseOnto
            | Command::EditCommits
            | Command::GoOn
            | Command::SkipCommit
            | Command::Abort
            | Command::Stash
            | Command::ApplyStash
            | Command::PopStash => {
                if self.can_run_scm(command) {
                    self.run_scm(command, tx);
                } else {
                    self.notice = Some("There is nothing for git to do here".into());
                }
            }
            Command::CherryPick
            | Command::RevertCommit
            | Command::RebaseHere
            | Command::EditFromHere
            | Command::BranchHere
            | Command::CopyCommitId => match self.selected_commit() {
                Some(at) => self.run_on_commit(command, at, tx),
                None => self.notice = Some("Choose a commit in the Git Graph first".into()),
            },
            Command::ShowGit => self.show_side(Side::Git, tx),
            Command::ShowFiles => self.show_side(Side::Files, tx),
            Command::GitGraph => self.open_graph(tx),
            Command::OpenChanges
            | Command::FileHistory
            | Command::OpenOnWeb
            | Command::CopyWebLink => self.run_git(command, tx),
            Command::ToggleLineAuthor => {
                self.change_setting("line_author", !self.config.settings.line_author);
            }
            Command::GoBack => self.go_through_places(true, tx),
            Command::GoForward => self.go_through_places(false, tx),
            Command::NextProblem => self.next_problem(tx),
            Command::RestartServers => self.restart_servers(),
            Command::ToggleComment => self.toggle_comment(),
            Command::ToggleSidebar => self.sidebar.toggle(),
            Command::TrustFolder => self.ask_trust(),
            Command::RefreshFiles => self.refresh_files(),
            Command::ChooseLanguage => self.open_picker(PickerKind::Languages, tx),
            Command::ChooseTheme => self.open_picker(PickerKind::Themes, tx),
            Command::ChooseTerminalFont => self.choose_font(PickerKind::TerminalFonts, tx),
            Command::ChooseFont => self.choose_font(PickerKind::Fonts, tx),
            Command::SwitchAppearance => {
                let next = match self.config.settings.appearance {
                    Appearance::Light => "dark",
                    Appearance::Dark | Appearance::System => "light",
                };
                self.change_setting("appearance", next);
            }
            Command::AlignColumns | Command::ShrinkColumns => self.change_columns(command, tx),
            Command::ToggleMinimap => self.change_setting("minimap", !self.config.settings.minimap),
            Command::ToggleWrap => {
                self.change_setting("wrap_lines", !self.config.settings.wrap_lines);
            }
            Command::ToggleTerminal => self.toggle_terminal(tx),
            Command::NewTerminal => self.new_terminal(tx),
            Command::MaximizeTerminal => self.maximize_terminal(tx),
            Command::CloseTerminal => self.close_active_terminal(tx),
            Command::TogglePreview => self.toggle_preview(tx),
            Command::ZoomIn => self.step_zoom(1),
            Command::ZoomOut => self.step_zoom(-1),
            Command::ResetZoom => self.set_zoom(100),
            Command::OpenSettings => self.open_settings(tx),
            Command::OpenShortcuts => self.open_shortcuts(tx),
            Command::About => self.open_about(tx),
            Command::CheckUpdates => {
                self.open_about(tx);
                self.check_updates();
            }
            Command::Update => self.update(tx),
            Command::OpenSettingsFile => {
                self.open_settings_file(tx);
            }
            Command::Quit => tx.request_quit(),
            _ if command.is_for_debugger() => self.run_debug(command, tx),
            _ if command.is_for_conflicts() => self.run_conflicts(command, tx),
            _ if command.is_for_folds() => self.run_folds(command, tx),
            _ if command.is_for_panes() => self.run_panes(command, tx),
            _ if command.is_for_find() => self.run_find(command, tx),
            _ if command.is_for_files() => self.run_files(command, tx),
            _ if command.is_for_rooms() => self.run_room(command, tx),
            _ => match What::of(command) {
                Some((what, show)) => self.find_places_at_caret(what, show),
                // The commands for the text itself.
                None => self.run_lines(command, tx),
            },
        }
    }

    pub fn dialog(&self, title: &str) -> FileDialogOptions {
        FileDialogOptions {
            title: title.into(),
            directory: self.local_root().cloned(),
            ..Default::default()
        }
    }

    pub fn open_folder(&mut self, root: PathBuf) {
        self.remember_folder(&root);
        self.set_root(root);
        self.refresh_files();
    }

    /// Shows no folder any more.
    pub fn forget_root(&mut self) {
        self.set_root(PathBuf::new());
        self.root = None;
    }

    pub fn set_root(&mut self, root: PathBuf) {
        self.files = TreeModel::new().multi_select(true);
        self.paths.clear();
        self.root = Some(root);
        self.git.files = Rc::default();
        self.git.head.clear();
        self.git.repo = None;
        self.git.known = false;
        self.folder += 1;
        self.git.commit.clear();
        self.scm.reset();
        self.graph.reset();
        self.rebase = None;
        self.stop_idle_servers();
    }

    pub fn refresh_files(&mut self) {
        self.list_room();
        if let Some(root) = self.local_root().cloned() {
            self.spawn(move || Message::Listed {
                listing: workspace::list(&root),
                root,
            });
            self.refresh_git();
        }
    }

    pub fn listed(&mut self, root: PathBuf, listing: Listing, tx: &mut Tx) {
        if self.root.as_ref() != Some(&root) || self.is_naming() {
            return;
        }
        if listing.truncated {
            self.notice = Some(format!(
                "The folder is too large: showing {} entries",
                listing.entries.len()
            ));
        }
        let entries = listing
            .entries
            .iter()
            .map(|entry| (&entry.path, (!entry.dir).then_some(())));
        let mut files = FileTree::new()
            .compact_folders(false)
            .build_entries(entries)
            .multi_select(true);
        for entry in listing.entries.iter().filter(|entry| entry.dir) {
            files.set_expanded(&entry.path, self.files.is_expanded(&entry.path));
        }
        if let Some(cursor) = self.files.cursor()
            && files.contains(cursor)
        {
            files.select(cursor);
            files.set_selected(cursor, self.files.is_selected(cursor));
        }
        for id in self.files.selected() {
            files.set_selected(id, true);
        }
        self.files = files;
        self.select_new(tx);
        let files = listing.entries.into_iter().filter(|entry| !entry.dir);
        self.paths = files.map(|entry| entry.path).collect();
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.kind == PickerKind::Files)
        {
            self.update_picker();
        }
    }

    /// Opens a file of the folder, by its path relative to the root.
    pub fn open_entry(&mut self, id: &str, place: Option<Place>, tx: &mut Tx) {
        let Some(root) = &self.root else { return };
        let clicks = tx.press_clicks();
        let keep = clicks > 1;
        // One component at a time gives the system's own separators.
        let path: PathBuf = root.iter().chain(Path::new(id).iter()).collect();
        let stays = clicks == 1 && tx.focus_within(TREE);
        self.file_ops.clicked.set(stays.then(|| path.clone()));
        match self
            .docs
            .iter()
            .find(|doc| doc.path.as_ref() == Some(&path))
        {
            Some(doc) => {
                let id = doc.id;
                self.show(id, place, tx);
                if keep {
                    self.keep_tab(id);
                }
            }
            None if keep => self.open_file(path, place),
            None => self.glance_at(path, place),
        }
    }

    pub fn open_file(&mut self, path: PathBuf, place: Option<Place>) {
        self.glances.remove(&path);
        if online::is_remote(&path) {
            if let Some(kind) = viewer::kind(&path) {
                return self.open_viewer(path, kind);
            }
            return self.open_in_room(path, place);
        }
        if let Some(kind) = viewer::kind(&path) {
            return self.open_viewer(path, kind);
        }
        let project = self.find_project(&path);
        self.spawn(move || Message::Loaded {
            result: file::load(&path),
            project: project(),
            path,
            place,
        });
    }

    /// Looks for a file's project. It reads the disk, so it is for background work.
    pub fn find_project(&self, path: &Path) -> impl FnOnce() -> PathBuf + Send + 'static {
        let markers = self
            .language_for(Some(path))
            .map(|language| language.root)
            .unwrap_or_default();
        let (path, folder) = (path.to_owned(), self.root.clone());
        move || workspace::project_root(&path, &markers, folder.as_deref())
    }

    pub fn loaded(
        &mut self,
        path: PathBuf,
        project: PathBuf,
        place: Option<Place>,
        result: Result<Loaded, LoadError>,
        tx: &mut Tx,
    ) {
        if let Some(doc) = self
            .docs
            .iter()
            .find(|doc| doc.path.as_ref() == Some(&path))
        {
            let id = doc.id;
            self.show(id, place, tx);
            if !self.glances.remove(&path) {
                self.keep_tab(id);
            }
            return;
        }
        if matches!(&result, Ok(loaded) if loaded.stamp.is_none()) && self.place_is_gone(&path, tx)
        {
            return;
        }
        match result {
            Ok(loaded) => {
                let id = self.add_doc(Some(path), Some(project), loaded);
                self.show(id, place, tx);
                self.load_base(id);
            }
            Err(e) => self.notice = Some(format!("Could not open {}: {e}", path.display())),
        }
    }

    pub fn add_doc(
        &mut self,
        path: Option<PathBuf>,
        project: Option<PathBuf>,
        loaded: Loaded,
    ) -> DocId {
        let id = self.take_id();
        let temporary = path.as_ref().is_some_and(|path| self.glances.remove(path));
        let replaced = self
            .docs
            .iter()
            .position(|doc| doc.temporary && doc.pane == self.panes.active);
        let at = match replaced.filter(|_| temporary) {
            Some(at) => {
                self.docs.remove(at);
                at
            }
            None => self.docs.len(),
        };
        let language = self.language_for(path.as_deref());
        let mut doc = Doc::new(id, id, self.panes.active, loaded);
        doc.path = path;
        doc.project = project;
        doc.language = language;
        doc.temporary = temporary;
        self.docs.insert(at, doc);
        self.docs[at].hide_long_lines();
        id
    }

    pub fn take_id(&mut self) -> DocId {
        self.next_id += 1;
        self.next_id - 1
    }

    /// Adds a tab that is not for a file.
    pub fn add_page(&mut self, viewer: Viewer) -> DocId {
        let empty = Loaded {
            text: String::new(),
            format: Format::default(),
            stamp: None,
        };
        let id = self.add_doc(None, None, empty);
        if let Some(doc) = self.doc_mut(id) {
            doc.viewer = Some(viewer);
        }
        id
    }

    pub fn add_viewer(&mut self, id: DocId, path: PathBuf, viewer: Viewer) {
        let empty = Loaded {
            text: String::new(),
            format: Format::default(),
            stamp: None,
        };
        let added = self.add_doc(Some(path), None, empty);
        if let Some(doc) = self.doc_mut(added) {
            doc.id = id;
            doc.view = id;
            doc.viewer = Some(viewer);
        }
    }

    fn language_for(&self, path: Option<&Path>) -> Option<Language> {
        self.languages.for_path(path?).cloned()
    }

    /// Uses another language for the active document. `None` goes by the name of the file again, and
    /// an empty name is for plain text.
    pub fn set_language(&mut self, name: Option<&str>) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        doc.chosen_language = name.map(str::to_owned);
        let id = doc.id;
        self.update_language(id);
    }

    /// Gives a document its language again, which may have changed.
    pub fn update_language(&mut self, id: DocId) {
        let Some(doc) = self.doc(id) else { return };
        let language = match &doc.chosen_language {
            Some(name) => {
                let mut all = self.languages.all().into_iter();
                let found = all.find(|(_, language)| language.name == *name);
                found.map(|(_, language)| language.clone())
            }
            None => self.language_for(doc.path.as_deref()),
        };
        if let Some(doc) = self.doc_mut(id).filter(|doc| doc.language != language) {
            doc.language = language;
            doc.marks.clear();
            doc.columns = None;
            doc.linted = None;
            doc.minimap = Minimap::default();
            doc.runs = Runnables::default();
            doc.forget_symbols();
        }
    }

    /// Gives a document the path that its file has now.
    pub fn set_path(&mut self, id: DocId, path: PathBuf) {
        let language = self.language_for(Some(&path));
        if let Some(doc) = self.doc_mut(id) {
            doc.path = Some(path);
            if doc.chosen_language.is_none() {
                doc.language = language;
            }
            doc.marks.clear();
            doc.columns = None;
            doc.forget_symbols();
            doc.linted = None;
        }
        self.load_base(id);
    }

    pub fn reload(&mut self, id: DocId) {
        if self.reload_in_room(id) {
            return;
        }
        if let Some(path) = self.doc(id).and_then(|doc| doc.path.clone()) {
            self.spawn(move || Message::Reloaded {
                id,
                result: file::load(&path),
            });
        }
    }

    pub fn reloaded(&mut self, id: DocId, result: Result<Loaded, LoadError>) {
        let Some(doc) = self.doc_mut(id) else { return };
        match result {
            Ok(loaded) => {
                let caret = loaded.text.floor_char_boundary(doc.edit.focus);
                // An edit rather than a new buffer, so undo brings the discarded text back.
                doc.show_long_lines();
                doc.edit.set_selection(0, doc.edit.text.len());
                doc.edit.insert(&loaded.text);
                doc.edit.set_caret(caret);
                doc.saved = loaded.text;
                doc.format = loaded.format;
                doc.saved_format = loaded.format;
                doc.stamp = loaded.stamp;
                doc.changed();
            }
            Err(e) => self.notice = Some(format!("Could not reload the file: {e}")),
        }
    }

    pub fn select(&mut self, id: DocId, tx: &mut Tx) {
        self.activate(id);
        let Some(doc) = self.doc(id) else { return };
        let [x, y] = doc.layout.scroll_offset();
        if doc.viewer.is_none() {
            tx.scroll_to_instant(scroll_key(doc.view), x, y);
        }
        self.scrolls.restore(id, tx);
        self.terminals.maximized = false;
        self.focus_editor(tx);
    }

    /// Shows the editor where it was, after the terminal had all of its space.
    fn sync_covered(&mut self, tx: &mut Tx) {
        let covers = self.terminals.covers_editor();
        let covered = std::mem::replace(&mut self.terminals.covered, covers);
        if !covered || covers {
            return;
        }
        for doc in self.all_shown() {
            if doc.viewer.is_none() {
                let [x, y] = doc.layout.scroll_offset();
                tx.scroll_to_instant(scroll_key(doc.view), x, y);
            }
            self.scrolls.restore(doc.id, tx);
        }
    }

    /// Selects a document, and `place` in it when given.
    pub fn show(&mut self, id: DocId, place: Option<Place>, tx: &mut Tx) {
        match (place, self.doc(id)) {
            (Some(place), Some(doc)) => {
                let range = place.range.to_bytes(&doc.edit.text, place.encoding);
                self.show_bytes(id, range, tx);
            }
            _ => self.select(id, tx),
        }
    }

    pub fn show_bytes(&mut self, id: DocId, range: Range<usize>, tx: &mut Tx) {
        self.activate(id);
        let Some(doc) = self.doc_mut(id) else { return };
        let byte = |at| doc.edit.text.floor_char_boundary(at);
        let (start, end) = (byte(range.start), byte(range.end));
        doc.show_folded(start..end);
        doc.show_long_lines();
        doc.edit.clear_extra_carets();
        doc.edit.set_selection(start, end);
        doc.hide_long_lines();
        self.terminals.maximized = false;
        self.focus_editor(tx);
        self.reveal_caret(tx);
    }

    /// Goes to a line and a column in characters, counted from 0.
    pub fn go_to_line(&mut self, line: usize, column: usize, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let bounds = line_bounds(&doc.edit, line);
        let text = &doc.edit.text[bounds.clone()];
        let column = text
            .char_indices()
            .nth(column)
            .map_or(text.len(), |(byte, _)| byte);
        let caret = bounds.start + column;
        self.show_bytes(doc.id, caret..caret, tx);
    }

    /// Whether something is over the window that waits for the user.
    pub fn has_dialog(&self) -> bool {
        self.picker.is_some() || self.prompt.is_some()
    }

    pub fn focus_editor(&self, tx: &mut Tx) {
        if self.active_doc().is_some_and(Doc::is_settings) {
            return self.focus_settings(tx);
        }
        let clicked = self.file_ops.clicked.take();
        let path = self.active_doc().and_then(|doc| doc.path.as_ref());
        if let Some(id) = self.active {
            let quiet = self.agents.quiet;
            if !quiet && (clicked.is_none() || clicked.as_ref() != path) {
                tx.focus_when_shown(self.editor_key(id), false);
            }
            self.show_tab(id, tx);
        }
    }

    /// Scrolls the tabs to that of the active document.
    pub fn show_tab(&self, id: DocId, tx: &mut Tx) {
        let tabs = tabs_key(self.panes.active);
        tx.scroll_into_view_in(format!("{tabs}-scroll"), format!("t-{id}"));
    }

    pub fn editor_key(&self, id: DocId) -> String {
        editor_key(self.doc(id).map_or(id, |doc| doc.view))
    }

    /// Scrolls the active document to its caret, unless it is in view.
    pub fn reveal_caret(&self, tx: &mut Tx) {
        if let Some(id) = self.active {
            tx.scroll_center_unless_visible_in_instant(self.editor_key(id), CARET_KEY);
        }
    }

    /// Undoes what the user did last in the active document, or does it again.
    fn step_active(&mut self, back: bool, tx: &mut Tx) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        doc.show_long_lines();
        doc.undo_own(back);
        doc.changed();
        self.focus_editor(tx);
        self.reveal_caret(tx);
    }

    /// The text field would undo its own steps, which are not those of a shared text.
    fn undo_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.active_doc().is_none_or(|doc| doc.shared.is_none()) {
            return false;
        }
        let back = match event.edit_command() {
            Some('z') => !event.mods.shift,
            Some('y') if !cfg!(target_os = "macos") => false,
            _ => return false,
        };
        self.close_card();
        self.lsp.menu = None;
        self.peek = None;
        self.step_active(back, tx);
        true
    }

    pub fn edit_active(&mut self, tx: &mut Tx, edit: impl FnOnce(&mut TextEdit)) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        doc.show_long_lines();
        edit(&mut doc.edit);
        doc.changed();
        self.focus_editor(tx);
        self.reveal_caret(tx);
    }

    /// Copies the selected text. Returns whether there was any.
    fn copy(&self, tx: &mut Tx) -> bool {
        let Some(doc) = self.active_doc().filter(|doc| doc.edit.has_any_selection()) else {
            return false;
        };
        if doc.edit.has_extra_carets() {
            tx.copy(doc.edit.selected_all());
        } else {
            tx.copy(doc.edit.selected());
        }
        true
    }

    fn toggle_comment(&mut self) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        let Some(token) = doc
            .language
            .as_ref()
            .and_then(|language| language.comment.clone())
        else {
            return;
        };
        doc.show_long_lines();
        let edit = &mut doc.edit;
        edit.clear_extra_carets();
        let (start, end) = edit.range();
        let first = edit.line_of_byte(start);
        let mut last = edit.line_of_byte(end);
        if last > first && edit.line_range(last).start == end {
            last -= 1;
        }
        let from = edit.line_range(first).start;
        let to = from
            + edit.text[from..edit.line_range(last).end]
                .trim_end_matches(['\n', '\r'])
                .len();
        let block = toggle_comment(&edit.text[from..to], &token);
        let caret_from_end = edit.text.len() - end;
        edit.set_selection(from, to);
        edit.insert(&block);
        if start == end {
            let caret = edit.text.len().saturating_sub(caret_from_end).max(from);
            edit.set_caret(edit.text.floor_char_boundary(caret));
        } else {
            edit.set_selection(from, from + block.len());
        }
        doc.changed();
    }

    pub fn save(&mut self, id: DocId, tx: &mut Tx) {
        let Some(doc) = self.doc(id) else { return };
        if doc.path.is_none() {
            return self.save_as(id, tx);
        }
        // Saving comes after the formatting that is still running.
        if doc.formatting.is_some() {
            return;
        }
        let formatting = self.format_first(id);
        if let Some(doc) = self.doc_mut(id) {
            doc.formatting = formatting;
        }
        if formatting.is_none() {
            self.write_again(id);
        }
    }

    pub fn save_and_close(&mut self, id: DocId, tx: &mut Tx) {
        let Some(doc) = self.doc_mut(id) else { return };
        if !doc.dirty {
            return self.close(id, tx);
        }
        if !doc.twins.is_empty() {
            self.save(id, tx);
            self.close_twin(id, tx);
            return;
        }
        doc.close_after_save = true;
        self.save(id, tx);
    }

    pub fn save_and_quit(&mut self, tx: &mut Tx) {
        self.quitting = true;
        self.continue_quit(tx);
    }

    /// Saves a document that was waiting for its formatting.
    pub fn save_formatted(&mut self, id: DocId) {
        if let Some(doc) = self.doc_mut(id)
            && doc.formatting.take().is_some()
        {
            self.write_again(id);
        }
    }

    fn save_as(&mut self, id: DocId, tx: &mut Tx) {
        let Some(doc) = self.doc(id) else { return };
        let mut options = self.dialog("Save As");
        if let Some(path) = &doc.path {
            options.directory = path.parent().map(Path::to_owned);
            options.file_name = Some(doc.name());
        }
        tx.save_file(options, move |app: &mut App, answer, _| match answer {
            // The dialog has already asked about replacing an existing file.
            Ok(Some(path)) => app.write(id, path, true),
            Ok(None) => app.save_failed(id),
            Err(e) => {
                app.notice = Some(format!("Could not show the file dialog: {e}"));
                app.save_failed(id);
            }
        });
    }

    fn write(&mut self, id: DocId, path: PathBuf, force: bool) {
        let Some(doc) = self.doc_mut(id) else { return };
        if doc.viewer.is_some() {
            return;
        }
        if doc.saving {
            doc.save_again = true;
            return;
        }
        if doc.linked.is_some() && doc.path.as_ref() != Some(&path) {
            // The tab stays with the file of the room.
            let (text, format) = (doc.edit.text.clone(), doc.format);
            return self.spawn(move || {
                let saved = file::save(&path, &text, format, None, true);
                let errors = saved.err().map(|e| format!("Could not save the copy: {e}"));
                Message::Replaced {
                    written: vec![path],
                    errors: errors.into_iter().collect(),
                }
            });
        }
        doc.saving = true;
        doc.temporary = false;
        if self.save_in_room(id, force) {
            return;
        }
        let Some(doc) = self.doc_mut(id) else { return };
        let (text, format, stamp) = (doc.edit.text.clone(), doc.format, doc.stamp);
        let project = self.find_project(&path);
        self.spawn(move || {
            let result = file::save(&path, &text, format, stamp, force);
            Message::Saved {
                id,
                path,
                project: project(),
                text,
                format,
                result,
            }
        });
    }

    pub fn save_failed(&mut self, id: DocId) {
        self.quitting = false;
        self.updates.restarting = false;
        self.closing.clear();
        if let Some(doc) = self.doc_mut(id) {
            doc.saving = false;
            doc.save_again = false;
            doc.close_after_save = false;
        }
    }

    pub fn saved(
        &mut self,
        id: DocId,
        path: PathBuf,
        project: PathBuf,
        (text, format): (String, Format),
        result: Result<Stamp, SaveError>,
        tx: &mut Tx,
    ) {
        let stamp = match result {
            Ok(stamp) => stamp,
            Err(e) => {
                self.save_failed(id);
                match e {
                    SaveError::Changed => self.prompt = Some(Prompt::Overwrite(id)),
                    SaveError::Io(e) => {
                        self.notice = Some(format!("Could not save {}: {e}", path.display()))
                    }
                }
                return;
            }
        };
        let language = self.language_for(Some(&path));
        let Some(doc) = self.doc_mut(id) else { return };
        let is_new = doc.stamp.is_none() || doc.path.as_ref() != Some(&path);
        doc.path = Some(path);
        doc.project = Some(project);
        if doc.chosen_language.is_none() {
            doc.language = language;
        }
        doc.stamp = Some(stamp);
        doc.saved = text;
        doc.saved_format = format;
        doc.saving = false;
        doc.changed();
        let save_again = std::mem::take(&mut doc.save_again) && doc.dirty;
        let close = doc.close_after_save && !doc.dirty;
        self.tell_saved(id);
        self.sync_breakpoints(true);
        self.keep_breakpoints();
        let path = self.doc(id).and_then(|doc| doc.path.clone());
        if path.is_some() && path == self.config.file() {
            self.reload_settings();
        }
        if path.is_some() && path == self.shortcuts_file() {
            self.reload_shortcuts();
        }
        let folder = self.doc(id).and_then(|doc| doc.path.as_ref()?.parent());
        if folder.is_some() && folder == self.language_dir.as_deref() {
            self.reload_languages();
        }
        if save_again {
            self.save(id, tx);
        } else if close {
            self.remove(id, tx);
        }
        if is_new {
            self.refresh_files();
        } else {
            self.refresh_git();
        }
        self.continue_closing(tx);
        if self.quitting {
            self.continue_quit(tx);
        }
    }

    pub fn focus_changed(&mut self, focused: bool) {
        if focused {
            // Another program may have used git in the meantime.
            self.refresh_git();
        } else if self.config.settings.auto_save == AutoSave::Focus {
            let unsaved = self.docs.iter().filter(|doc| self.can_auto_save(doc));
            let unsaved: Vec<_> = unsaved.map(|doc| doc.id).collect();
            for id in unsaved {
                self.write_again(id);
            }
        }
    }

    fn can_auto_save(&self, doc: &Doc) -> bool {
        // Half a setting would only give errors.
        let own = [self.config.file(), self.shortcuts_file()];
        // Without a connection to its room, it can't be saved.
        let cut_off = doc.linked.is_some() && self.would_lose(doc);
        doc.dirty
            && doc.path.is_some()
            && !own.contains(&doc.path)
            && !cut_off
            && self.can_write(doc)
    }

    fn write_again(&mut self, id: DocId) {
        if let Some(path) = self.doc(id).and_then(|doc| doc.path.clone()) {
            self.write(id, path, false);
        }
    }

    /// Waits for typing in a large text to pause.
    fn sync_rest(&mut self) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        let revision = doc.edit.content_revision();
        let waits = doc.is_large() || !doc.conflicts.is_empty() || doc.linked.is_some();
        if waits && doc.rest.0 != Some(revision) {
            // The first look at a file doesn't have to wait.
            let delay = if doc.rest.0.is_none() {
                Duration::ZERO
            } else {
                REST
            };
            doc.rest.0 = Some(revision);
            let id = doc.id;
            self.spawn_after(delay, move || Message::Rested { id, revision });
        }
    }

    fn schedule_auto_save(&mut self) {
        if self.config.settings.auto_save != AutoSave::Delay {
            return;
        }
        let unsaved = self.docs.iter().filter(|doc| self.can_auto_save(doc));
        let unsaved = unsaved.map(|doc| (doc.id, (doc.edit.content_revision(), doc.format)));
        for (id, version) in unsaved.collect::<Vec<_>>() {
            let Some(doc) = self.doc_mut(id) else {
                continue;
            };
            if doc.auto_saving.replace(version) != Some(version) {
                self.spawn_after(AUTO_SAVE_DELAY, move || Message::AutoSave { id, version });
            }
        }
    }

    fn auto_save(&mut self, id: DocId, version: (u64, Format)) {
        let Some(doc) = self.doc(id) else { return };
        let same = (doc.edit.content_revision(), doc.format) == version;
        if same && self.can_auto_save(doc) && self.prompt.is_none() {
            self.write_again(id);
        }
    }

    /// The theme to draw with: while choosing one, the one that is pointed at.
    pub fn theme(&self) -> usize {
        let choice = self.picker.as_ref();
        match choice.and_then(|picker| picker.choices.get(picker.active)) {
            Some(Choice::Theme(index)) => *index,
            _ => self.config.theme,
        }
    }

    pub fn close(&mut self, id: DocId, tx: &mut Tx) {
        if self.close_twin(id, tx) {
            return;
        }
        let asks = self.doc(id).is_some_and(|doc| self.would_lose(doc));
        match self.doc_mut(id) {
            Some(_) if asks => {
                self.activate(id);
                self.prompt = Some(Prompt::CloseTab(id));
            }
            Some(doc) if doc.saving => doc.close_after_save = true,
            Some(_) => self.remove(id, tx),
            None => {}
        }
    }

    pub fn remove(&mut self, id: DocId, tx: &mut Tx) {
        let Some(at) = self.docs.iter().position(|doc| doc.id == id) else {
            return;
        };
        self.docs.remove(at);
        self.scrolls.closed(id);
        if self.active == Some(id) {
            self.active = None;
        }
        self.settle_panes(at, tx);
    }

    /// Whether the app can close now. If not, asks what to do with unsaved documents.
    pub fn can_quit(&mut self) -> bool {
        if self.leave_to_quit() {
            return false;
        }
        if self.docs.iter().any(|doc| self.would_lose(doc)) {
            self.prompt = Some(Prompt::Quit);
            return false;
        }
        self.quitting = self.docs.iter().any(|doc| doc.saving);
        if !self.quitting {
            self.leave();
        }
        !self.quitting
    }

    pub fn on_close_request(&mut self) -> CloseResponse {
        if self.can_quit() {
            CloseResponse::Close
        } else {
            CloseResponse::Defer
        }
    }

    pub fn on_quit_request(&mut self) -> QuitResponse {
        if self.can_quit() {
            QuitResponse::Quit
        } else {
            QuitResponse::Defer
        }
    }

    /// Saves unsaved documents one at a time, then quits.
    fn continue_quit(&mut self, tx: &mut Tx) {
        if self.docs.iter().any(|doc| doc.is_saving()) {
            return;
        }
        let unsaved = self.docs.iter().find(|doc| self.would_lose(doc));
        match unsaved.map(|doc| doc.id) {
            Some(id) => {
                self.activate(id);
                self.save(id, tx);
            }
            None => {
                self.leave();
                tx.quit();
            }
        }
    }

    pub fn dismiss_prompt(&mut self, tx: &mut Tx) {
        match self.prompt.take() {
            Some(Prompt::Quit) => {
                self.updates.restarting = false;
                tx.cancel_quit();
            }
            Some(Prompt::CloseTabs) => self.closing.clear(),
            Some(Prompt::Replace) => self.find.plan.clear(),
            Some(Prompt::Discard) => self.scm.asked.clear(),
            Some(Prompt::Rebase) => self.scm.onto = None,
            Some(Prompt::DeleteStash) => self.scm.asked_stash = None,
            Some(Prompt::Trust) => self.answer_trust(false, tx),
            Some(Prompt::JoinRoom) => self.forget_asked_room(),
            Some(Prompt::InviteFriend) => self.online.inviting = None,
            _ => {}
        }
    }

    /// The prompt's main answer: save, or overwrite the file on disk.
    pub fn accept_prompt(&mut self, tx: &mut Tx) {
        match self.prompt.take() {
            Some(Prompt::CloseTab(id)) => {
                if let Some(doc) = self.doc_mut(id) {
                    doc.close_after_save = true;
                }
                self.save(id, tx);
            }
            Some(Prompt::CloseTabs) => self.continue_closing(tx),
            Some(Prompt::Quit) => self.save_and_quit(tx),
            Some(Prompt::Delete { permanent }) => self.delete_asked(permanent, tx),
            Some(Prompt::Move) => self.move_asked(),
            Some(Prompt::Replace) => self.replace_planned_files(tx),
            Some(Prompt::Discard) => self.discard_asked(),
            Some(Prompt::Abort) => self.abort_operation(),
            Some(Prompt::Skip) => self.go_on(true),
            Some(Prompt::Rebase) => self.rebase_asked(),
            Some(Prompt::ForcePush) => self.force_push(),
            Some(Prompt::DeleteStash) => self.delete_asked_stash(),
            Some(Prompt::Overwrite(id)) => {
                if let Some(path) = self.doc(id).and_then(|doc| doc.path.clone()) {
                    self.write(id, path, true);
                }
            }
            Some(Prompt::Trust) => self.answer_trust(true, tx),
            Some(Prompt::CreateRoom) => self.create_room(true),
            Some(Prompt::JoinRoom) => self.join_asked(),
            Some(Prompt::InviteFriend) => self.invite_asked(true),
            None => {}
        }
    }

    /// The prompt's other answer: lose the changes made here.
    pub fn discard_prompt(&mut self, tx: &mut Tx) {
        match self.prompt.take() {
            Some(Prompt::CloseTab(id)) => self.remove(id, tx),
            Some(Prompt::CloseTabs) => {
                for id in std::mem::take(&mut self.closing) {
                    self.remove(id, tx);
                }
            }
            Some(Prompt::Quit) => {
                self.leave();
                tx.quit();
            }
            Some(
                Prompt::Delete { .. }
                | Prompt::Move
                | Prompt::Replace
                | Prompt::Discard
                | Prompt::Abort
                | Prompt::Skip
                | Prompt::Rebase
                | Prompt::ForcePush
                | Prompt::DeleteStash,
            ) => {}
            Some(Prompt::Overwrite(id)) => self.reload(id),
            Some(Prompt::Trust) => self.answer_trust(false, tx),
            Some(Prompt::CreateRoom) => self.create_room(false),
            Some(Prompt::JoinRoom) => self.forget_asked_room(),
            Some(Prompt::InviteFriend) => self.invite_asked(false),
            None => {}
        }
    }
}

/// The key of an invisible mark at the caret, to scroll to.
pub const CARET_KEY: &str = "caret-mark";
/// The same at the start of the selection.
pub const START_KEY: &str = "selection-mark";

/// The bytes of a line without its line break. A line past the end gives the last one.
fn line_bounds(edit: &TextEdit, line: usize) -> Range<usize> {
    let range = edit.line_range(line.min(edit.line_of_byte(edit.text.len())));
    let text = &edit.text[range.clone()];
    range.start..range.start + text.trim_end_matches(['\n', '\r']).len()
}

pub fn editor_key(view: DocId) -> String {
    format!("editor-{view}")
}

/// The path CodeEditor gives its viewport when it draws a scroll bar.
pub fn scroll_key(view: DocId) -> String {
    format!("{}/scroll-scroll-area/scroll", editor_key(view))
}
