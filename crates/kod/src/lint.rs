//! Runs linters on files when they are opened and saved.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use kod_core::git::follow_lines;
use kod_core::lint::{self, Level, Problem};
use kod_lang::Linter;
use kod_lsp::Severity;
use kod_rpc::{Launch, Paths};
use serde_json::Value;

use crate::app::{App, Doc, DocId, Message};
use crate::lsp::{Mark, Origin, word_at};

/// What a shell says when there is no such command.
pub const NOT_FOUND: i32 = 127;

/// Tells linters apart. Some have the same command, such as `npx`.
pub fn key(linter: &Linter) -> String {
    let args = linter.args.iter().map(String::as_str);
    let words: Vec<_> = std::iter::once(linter.command.as_str())
        .chain(args)
        .collect();
    words.join(" ")
}

/// The [`key`] of a linter and the file or folder it checks.
type Job = (String, PathBuf);

#[derive(Default)]
pub struct Linters {
    running: HashSet<Job>,
    /// To run once more, because a file was saved in the meantime.
    again: HashMap<Job, DocId>,
    /// Why linters have failed, by their [`key`].
    pub failed: HashMap<String, String>,
}

pub struct Report {
    job: Job,
    /// The documents that were checked, with their texts then.
    checked: Vec<(DocId, String)>,
    /// `None` when the linter is not installed.
    result: Result<Option<Vec<Problem>>, String>,
}

/// Runs a linter. `file` is what it is asked about.
fn run(linter: &Linter, file: &Path, root: &Path) -> Result<Option<Vec<Problem>>, String> {
    let paths = Paths::for_root(root);
    let folder = paths.to_program(file.parent().unwrap_or(root));
    let own = paths.to_program(file);
    let args = linter.args.iter();
    let args = args.map(|arg| arg.replace("${fileDir}", &folder).replace("${file}", &own));
    let launch = Launch {
        command: linter.command.clone(),
        args: args.collect(),
        root: root.to_owned(),
    };
    let output = match launch.run() {
        Ok(output) if output.status.code() == Some(NOT_FOUND) => return Ok(None),
        Ok(output) => output,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let found = lint::problems(&output.output, &linter.pattern)?;
    // Linters also fail when they have found something.
    if found.is_empty() && !output.status.success() {
        let said = format!("{}\n{}", output.output, output.errors);
        let last = said.lines().rev().find(|line| !line.trim().is_empty());
        return Err(last.unwrap_or("it failed").trim().to_owned());
    }
    Ok(Some(found))
}

impl App {
    /// Checks the files that are new or were saved.
    pub fn sync_linters(&mut self) {
        if !self.config.settings.lint {
            return;
        }
        let mut wanted = Vec::new();
        for doc in &self.docs {
            let Some(project) = &doc.project else {
                continue;
            };
            let known = doc.stamp.is_none() || doc.linted == doc.stamp;
            if !known && !doc.dirty && self.is_trusted(project) {
                wanted.push(doc.id);
            }
        }
        for id in wanted {
            if let Some(doc) = self.doc_mut(id) {
                doc.linted = doc.stamp;
            }
            self.lint(id, None);
        }
    }

    /// `only` leaves out all other jobs.
    fn lint(&mut self, id: DocId, only: Option<&Job>) {
        let Some(doc) = self.docs.iter().find(|doc| doc.id == id) else {
            return;
        };
        let (Some(language), Some(file), Some(root)) = (&doc.language, &doc.path, &doc.project)
        else {
            return;
        };
        let mut jobs = Vec::new();
        for linter in &language.linter {
            // Some check a whole folder, with the other open files in it.
            let folder = file.parent().filter(|_| {
                let mut args = linter.args.iter();
                args.any(|arg| arg.contains("${fileDir}"))
            });
            let job = (key(linter), folder.unwrap_or(file).to_owned());
            if only.is_some_and(|only| *only != job) {
                continue;
            }
            if self.linters.running.contains(&job) {
                self.linters.again.insert(job, id);
                continue;
            }
            self.linters.running.insert(job.clone());
            let is_checked = |other: &&Doc| {
                let path = other.path.as_deref();
                let beside = folder.is_some() && path.and_then(Path::parent) == folder;
                other.id == id || (beside && other.language.as_ref() == Some(language))
            };
            let checked = self.docs.iter().filter(is_checked);
            let checked: Vec<_> = checked.map(|d| (d.id, d.edit.text.clone())).collect();
            jobs.push((job, checked, linter.clone()));
        }
        let (file, root) = (file.clone(), root.clone());
        for (job, checked, linter) in jobs {
            let (file, root) = (file.clone(), root.clone());
            self.spawn(move || {
                Message::Linted(Report {
                    job,
                    checked,
                    result: run(&linter, &file, &root),
                })
            });
        }
    }

    pub fn linted(&mut self, report: Report) {
        let Report {
            job,
            checked,
            result,
        } = report;
        self.linters.running.remove(&job);
        if let Some(id) = self.linters.again.remove(&job) {
            // The others may run now, and asking them again as well would never end.
            self.lint(id, Some(&job));
        }
        let command = job.0;
        self.linters.failed.remove(&command);
        let found = match result {
            Ok(found) if self.config.settings.lint => found.unwrap_or_default(),
            Ok(_) => Vec::new(),
            Err(e) => {
                self.linters.failed.insert(command.clone(), e);
                Vec::new()
            }
        };
        let origin = Origin::Linter(command);
        for (id, text) in checked {
            let Some(doc) = self.docs.iter_mut().find(|doc| doc.id == id) else {
                continue;
            };
            let (Some(path), Some(root)) = (&doc.path, &doc.project) else {
                continue;
            };
            let paths = Paths::for_root(root);
            let own: Vec<_> = found
                .iter()
                .filter(|problem| match &problem.file {
                    None => true,
                    // A relative one starts at the project.
                    Some(file) if Path::new(file).is_relative() && !file.starts_with('/') => {
                        paths.same(&root.join(file), path)
                    }
                    Some(file) => paths.same(&paths.from_program(file), path),
                })
                .collect();
            // The text may have changed since then.
            let lines: Vec<_> = own.iter().map(|problem| problem.line).collect();
            let lines = if doc.edit.text == text {
                lines.into_iter().map(Some).collect()
            } else {
                follow_lines(&text, &doc.edit.text, &lines)
            };
            doc.marks.retain(|mark| mark.origin != origin);
            for (problem, line) in own.into_iter().zip(lines) {
                let Some(line) = line else { continue };
                doc.marks.push(mark(doc, problem, line, origin.clone()));
            }
            doc.marks
                .sort_by_key(|mark| (mark.range.start, mark.severity));
        }
    }

    /// Checks all open files again, also with linters that were installed since.
    pub fn restart_linters(&mut self) {
        self.linters.failed.clear();
        for doc in &mut self.docs {
            doc.linted = None;
        }
    }
}

fn mark(doc: &Doc, problem: &Problem, line: usize, origin: Origin) -> Mark {
    let line = doc.edit.line_range(line);
    let text = &doc.edit.text[line.clone()];
    let indent = text.len() - text.trim_start().len();
    let range = match problem.column {
        Some(column) => {
            let byte = text.char_indices().nth(column);
            let start = line.start + byte.map_or(text.trim_end().len(), |(byte, _)| byte);
            start..word_at(&doc.edit.text, start).end.max(start)
        }
        None => line.start + indent..line.start + text.trim_end().len().max(indent),
    };
    Mark {
        origin,
        range,
        severity: match problem.level {
            Level::Error => Severity::Error,
            Level::Warning => Severity::Warning,
            Level::Information => Severity::Information,
        },
        message: problem.message.clone(),
        raw: Value::Null,
    }
}
