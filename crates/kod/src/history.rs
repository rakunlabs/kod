//! What git knows about the active file: its changes, its past, who wrote a line, and its page on
//! the web.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use kod_core::command::Command;
use kod_core::git::{self, Author, Commit};
use rune::{El, Tx, col};
use rune_kit::Kit;
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff};

use crate::app::{App, DocId, Message};
use crate::picker::{PickerKind, Source};
use crate::viewer::Viewer;

/// Larger files are not compared, and git is not asked who wrote them.
const MAX_BYTES: usize = 2 * 1024 * 1024;
/// How long typing has to pause before git is asked who wrote the lines.
const AUTHORS_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

/// The comparisons that tabs show.
pub struct Diffs {
    open: HashMap<DocId, DiffState>,
    /// For a tab that is gone.
    none: DiffState,
}

impl Default for Diffs {
    fn default() -> Self {
        Self {
            open: HashMap::new(),
            none: DiffState::new(Vec::new()),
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
            Command::OpenChanges => {
                let title = format!("{} (changes)", doc.name());
                let base = doc.base.text().unwrap_or_default().to_owned();
                let now = doc.edit.text.replace("\r\n", "\n");
                self.show_changes(title, path, [base, now], tx);
            }
            Command::FileHistory => self.spawn(move || Message::History {
                commits: git::history(&path),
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

    pub fn open_commit(&mut self, path: PathBuf, commit: Commit) {
        self.spawn(move || Message::Versions {
            texts: git::versions(&path, &commit),
            path,
            commit,
        });
    }

    pub fn versions_came(
        &mut self,
        path: PathBuf,
        commit: &Commit,
        texts: Option<[String; 2]>,
        tx: &mut Tx,
    ) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let id = &commit.id[..commit.id.len().min(8)];
        match texts {
            Some(texts) => self.show_changes(format!("{name} ({id})"), path, texts, tx),
            None => self.notice = Some(format!("Could not read the commit {id}")),
        }
    }

    /// Compares two texts in a tab.
    fn show_changes(&mut self, title: String, path: PathBuf, [old, new]: [String; 2], tx: &mut Tx) {
        if old == new {
            self.notice = Some("Nothing has changed".into());
            return;
        }
        if old.len().max(new.len()) > MAX_BYTES {
            self.notice = Some("The file is too large to compare".into());
            return;
        }
        let shown = self.root.as_deref();
        let shown = shown.and_then(|root| path.strip_prefix(root).ok());
        let shown = shown.unwrap_or(&path).display().to_string();
        let mut state = DiffState::new(vec![FileDiff::from_texts(shown, &old, &new)]);
        state.set_mode(DiffMode::Split);
        let is_same = |viewer: &Viewer| matches!(viewer, Viewer::Changes { title: t, path: p } if (t, p) == (&title, &path));
        let mut docs = self.docs.iter();
        let open = docs.find(|doc| doc.viewer.as_ref().is_some_and(is_same));
        let id = match open.map(|doc| doc.id) {
            Some(id) => id,
            None => self.add_page(Viewer::Changes { title, path }),
        };
        self.diffs.open.insert(id, state);
        self.select(id, tx);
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
        let (id, crlf, text) = (doc.id, doc.format.crlf, doc.edit.text.clone());
        self.spawn_after(AUTHORS_DELAY, move || {
            let text = if crlf {
                text.replace('\n', "\r\n")
            } else {
                text
            };
            Message::Authors {
                id,
                lines: git::authors(&path, &text).unwrap_or_default(),
            }
        });
    }

    pub fn authors_came(&mut self, id: DocId, lines: Vec<Arc<Author>>) {
        if let Some(doc) = self.doc_mut(id) {
            doc.authors.running = false;
            doc.authors.lines = lines;
        }
    }
}

pub fn view(app: &App, id: DocId, height: f32, k: &Kit) -> El {
    let diff = DiffView::new(
        move |app: &App| app.diffs.open.get(&id).unwrap_or(&app.diffs.none),
        move |app: &mut App| match app.diffs.open.get_mut(&id) {
            Some(state) => state,
            None => &mut app.diffs.none,
        },
    );
    let diff = diff.key(format!("changes-{id}")).scroll_bar(true);
    col().w_full().h(height).child(diff.build(app, k))
}
