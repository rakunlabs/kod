//! Buttons that run or debug a test or a program next to where it is written. The language packs
//! say what to look for and how to run it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kod_core::runnable::{Finder, Found, command_line};
use kod_core::wsl;
use kod_lang::Run;
use kod_rpc::Paths;
use rune::{El, Tx, icon, row, text};
use rune_kit::Kit;

use crate::app::{App, Doc, DocId, Message};
use crate::guides::{PAD_X, PAD_Y};
use crate::online::is_remote;
use crate::theme;

/// Larger texts get no buttons.
const MAX_BYTES: usize = 1024 * 1024;
const GAP: f32 = 24.0;
/// The width of the buttons with the space around them.
pub const ROOM: f32 = 170.0;

/// For the path that the document had: how to run what is found.
pub type Known = (PathBuf, Vec<Run>, Arc<Finder>);

/// What can be run in a document.
#[derive(Default)]
pub struct Runnables {
    /// For the path that the document had.
    finder: Option<Known>,
    /// The path that this was asked for.
    asked: Option<PathBuf>,
    revision: Option<u64>,
    found: Vec<Found>,
}

impl Runnables {
    pub fn copy(&mut self, from: &Self) -> bool {
        let other = self.found != from.found;
        if other {
            self.found.clone_from(&from.found);
        }
        other
    }

    /// Returns whether something else can run now.
    fn set(&mut self, mut found: Vec<Found>) -> bool {
        // A line break would end the command in the terminal.
        found.retain(|found| !found.name.contains(char::is_control));
        let changed = self.found != found;
        self.found = found;
        changed
    }

    pub fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    pub fn is_at(&self, line: usize) -> bool {
        self.found.iter().any(|found| found.line == line)
    }
}

/// A command for the terminal that waits until everything is saved.
pub struct Job {
    project: PathBuf,
    folder: PathBuf,
    line: String,
}

/// Puts the values in place of names such as `${file}`.
pub fn fill(text: &str, values: &[(&str, String)]) -> String {
    values.iter().fold(text.to_owned(), |text, (name, value)| {
        text.replace(&format!("${{{name}}}"), value)
    })
}

/// What the names in a language pack stand for, as the programs in the project see it.
pub fn values(file: &Path, project: &Path, name: &str) -> Vec<(&'static str, String)> {
    let paths = Paths::for_root(project);
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    vec![
        ("file", paths.to_program(file)),
        (
            "fileDir",
            paths.to_program(file.parent().unwrap_or(project)),
        ),
        ("fileStem", stem.into_owned()),
        ("root", paths.to_program(project)),
        // The last one, as nothing in it is to be replaced.
        ("name", name.to_owned()),
    ]
}

impl App {
    /// Looks for what can be run in the active document when its text is new.
    pub fn sync_runs(&mut self) -> bool {
        let shown = self.config.settings.run_buttons && !self.is_guest();
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return false;
        };
        let revision = doc.edit.content_revision();
        let same_file = doc.runs.finder.as_ref().map(|(path, ..)| path) == doc.path.as_ref();
        if !shown || (same_file && doc.runs.revision == Some(revision)) || !doc.has_rested() {
            return false;
        }
        let (Some(language), Some(path), Some(project)) = (&doc.language, &doc.path, &doc.project)
        else {
            return false;
        };
        if language.run.is_empty() {
            return false;
        }
        if !same_file {
            if doc.runs.asked.as_ref() == Some(path) {
                return false;
            }
            let (path, project, mut runs) = (path.clone(), project.clone(), language.run.clone());
            doc.runs.asked = Some(path.clone());
            let id = doc.id;
            self.spawn(move || {
                runs.retain(|run| {
                    !run.command.contains('/') || project.join(&run.command).exists()
                });
                let patterns = runs.iter().map(|run| (&*run.pattern, run.files.as_deref()));
                let name = path.display().to_string().replace('\\', "/");
                let finder = Finder::new(patterns, &name);
                Message::RunsKnown {
                    id,
                    finder: (path, runs, Arc::new(finder)),
                }
            });
            return false;
        }
        if doc.is_large()
            && doc.edit.text.len() <= MAX_BYTES
            && let Some((.., finder)) = &doc.runs.finder
        {
            let (id, finder, text) = (doc.id, Arc::clone(finder), doc.edit.text.clone());
            doc.runs.revision = Some(revision);
            self.spawn(move || Message::RunsFound {
                id,
                revision,
                found: finder.find(&text),
            });
            return false;
        }
        let found = match &doc.runs.finder {
            Some((.., finder)) if doc.edit.text.len() <= MAX_BYTES => finder.find(&doc.edit.text),
            _ => Vec::new(),
        };
        doc.runs.revision = Some(revision);
        doc.runs.set(found)
    }

    pub fn runs_known(&mut self, id: DocId, known: Known) {
        if let Some(doc) = self.doc_mut(id)
            && doc.runs.asked.as_ref() == Some(&known.0)
        {
            doc.runs.finder = Some(known);
            doc.runs.revision = None;
        }
    }

    pub fn runs_found(&mut self, id: DocId, revision: u64, found: Vec<Found>) {
        if let Some(doc) = self.doc_mut(id)
            && doc.edit.content_revision() == revision
        {
            doc.runs.set(found);
        }
    }

    /// Runs what is at a line.
    fn run_at(&mut self, id: DocId, line: usize, debug: bool, tx: &mut Tx) {
        let Some(doc) = self.doc(id) else { return };
        let found = doc.runs.found.iter().find(|found| found.line == line);
        let (Some(found), Some((path, runs, _)), Some(project)) =
            (found, &doc.runs.finder, &doc.project)
        else {
            return;
        };
        let (run, path, project) = (&runs[found.pattern], path.clone(), project.clone());
        let name = found.name.clone();
        if debug {
            let debugger = doc.language.as_ref().and_then(|l| l.debugger.clone());
            let own = run.debug.clone();
            if let Some(debugger) = debugger {
                self.debug_run(debugger, own, name, path, project, tx);
            }
            return;
        }
        let values = values(&path, &project, &name);
        let args: Vec<_> = run.args.iter().map(|arg| fill(arg, &values)).collect();
        let folder = match run.folder.as_str() {
            "${fileDir}" => path.parent().unwrap_or(&project).to_owned(),
            folder => project
                .join(fill(folder.trim_start_matches("${root}"), &values).trim_start_matches('/')),
        };
        let command = if run.command.contains('/') {
            Path::new("./").join(&run.command).display().to_string()
        } else {
            run.command.clone()
        };
        let powershell = cfg!(windows) && wsl::linux_path(&folder).is_none();
        let line = command_line(&command, &args, powershell);
        if self.save_to_run(&project, tx) {
            self.job = Some(Job {
                project,
                folder,
                line,
            });
        }
    }

    /// Runs the last one that starts at the caret or above it.
    pub fn run_at_caret(&mut self, debug: bool, tx: &mut Tx) {
        let found = self.active_doc().and_then(|doc| {
            let caret = doc.edit.line_of_byte(doc.edit.focus);
            let mut above = doc.runs.found.iter().filter(|found| found.line <= caret);
            Some((doc.id, above.next_back()?.line))
        });
        match found {
            Some((id, line)) => self.run_at(id, line, debug, tx),
            None => self.notice = Some("There is no test or program to run here".into()),
        }
    }

    /// Starts what was waiting for files to be saved.
    pub fn sync_job(&mut self, tx: &mut Tx) -> bool {
        let Some(job) = self.job.as_ref() else {
            return false;
        };
        let Some(saved) = self.is_saved(&job.project) else {
            return false;
        };
        if let Some(job) = self.job.take().filter(|_| saved) {
            self.run_in_terminal(job.folder, job.line, tx);
        }
        true
    }

    /// Saves the files of a project before something runs in it. Returns whether that is allowed.
    pub fn save_to_run(&mut self, project: &Path, tx: &mut Tx) -> bool {
        if is_remote(project) {
            self.notice = Some("Programs only run on the computer of the owner".into());
            return false;
        }
        if !self.is_trusted(project) {
            self.notice = Some("Trust the folder to run a program in it".into());
            self.ask_trust();
            return false;
        }
        for id in self.unsaved_of(project) {
            self.save(id, tx);
        }
        true
    }

    fn unsaved_of(&self, project: &Path) -> Vec<DocId> {
        let unsaved = self.docs.iter().filter(|doc| {
            let path = doc.path.as_deref();
            doc.dirty && path.is_some_and(|path| path.starts_with(project))
        });
        unsaved.map(|doc| doc.id).collect()
    }

    /// `None` while files are being saved, and `false` when that has failed. Then there is a
    /// message about it.
    pub fn is_saved(&self, project: &Path) -> Option<bool> {
        let saving = self.docs.iter().any(|doc| doc.is_saving());
        (!saving).then(|| self.unsaved_of(project).is_empty())
    }
}

/// The buttons at the ends of the lines. They come after the text, to be over it.
pub fn buttons(app: &App, doc: &Doc, lines: &[usize], k: &Kit) -> Vec<El> {
    if !app.config.settings.run_buttons {
        return Vec::new();
    }
    let (id, style) = (doc.id, app.config.style);
    let shown = doc
        .runs
        .found
        .iter()
        .filter(|found| lines.contains(&found.line));
    let buttons = shown.filter_map(|found| {
        let line = found.line;
        let range = doc.line(line);
        let end = doc.edit.text[range.clone()].trim_end().len();
        let end = range.start + end;
        let [x, y] = doc.position(end, style)?;
        let x = x + doc.hint_space(end..end + 1, style);
        let button = |debug: bool, label: &'static str, glyph| {
            row()
                .key(format!("{}-{line}", if debug { "debug" } else { "run" }))
                .role("button")
                .label(format!("{label} {}", found.name))
                .h_full()
                .px(6.0)
                .gap(4.0)
                .center_y()
                .cursor(rune::Cursor::Pointer)
                .hover(k.c.hover)
                .on_press(move |app: &mut App, tx: &mut Tx| app.run_at(id, line, debug, tx))
                .child(icon(glyph, 12.0).color(k.c.success.fg))
                .child(text(label).font(k.ty.small).color(k.c.text_muted))
        };
        let debugs = doc.has_debugger();
        Some(
            row()
                .key(format!("runs-{line}"))
                .pin(Some(PAD_X + x + GAP), Some(PAD_Y + y), None, None)
                .h(style.line_height)
                .child(button(false, "Run", &theme::RUN))
                .children(debugs.then(|| button(true, "Debug", &theme::DEBUG))),
        )
    });
    buttons.collect()
}
