//! Linters and formatters for guests. They run where the files are, and only if language servers may
//! run too, as they can also run code from the project.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use kod_core::file::Stamp;
use kod_core::git::follow_lines;
use kod_core::lint::Problem;
use kod_lang::Linter;
use kod_rpc::Paths;
use tokio::sync::mpsc::UnboundedSender;

use crate::files::{Files, OpenText};
use crate::message::{Answer, Digest, Linted, ToGuest, digest};
use crate::programs::{checks_folder, linter_key, problems_of, run_formatter, run_linter};
use crate::servers::Servers;

/// Larger files are not checked.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// How many linters run at once.
const MAX_LINTERS: usize = 4;
/// How many formatters run at once.
const MAX_FORMATTERS: usize = 4;
/// More problems of a linter in a file are not sent.
const MAX_PROBLEMS: usize = 1000;

/// The key of a linter, and the file or folder that it checks.
type Job = (String, PathBuf);

pub enum Done {
    Linted {
        job: Job,
        name: String,
        project: PathBuf,
        /// The files that were checked, with their names and texts then.
        checked: Vec<(u32, String, String)>,
        result: Result<Option<Vec<Problem>>, String>,
    },
    Formatted {
        who: u32,
        id: u64,
        result: Result<Option<String>, String>,
    },
}

struct Waiting {
    job: Job,
    linter: Linter,
    file: u32,
}

struct Report {
    name: String,
    /// What was checked.
    text: String,
    result: Result<Vec<Problem>, String>,
}

struct Checked {
    path: String,
    stamp: Option<Stamp>,
    /// By the keys of the linters.
    reports: BTreeMap<String, Report>,
    /// The guests who know all of it.
    told: HashSet<u32>,
}

pub struct Tools {
    root: PathBuf,
    files: HashMap<u32, Checked>,
    /// Each job is only there once. One that already runs waits until that is done.
    waiting: VecDeque<Waiting>,
    running: HashSet<Job>,
    formatting: usize,
    done: UnboundedSender<Done>,
    pub out: Vec<(u32, ToGuest)>,
}

/// Leaves out where the folder is on the owner's computer.
fn without_root(root: &Path, text: &str) -> String {
    let mut text = text.to_owned();
    for own in [
        Paths::for_root(root).to_program(root),
        root.display().to_string(),
    ] {
        for end in ["/", "\\"] {
            text = text.replace(&format!("{own}{end}"), "");
        }
        text = text.replace(&own, ".");
    }
    text
}

impl Report {
    /// The problems where they are in the text now.
    fn now(&self, text: &str) -> Linted {
        let result = self.result.as_ref().map_err(Clone::clone).map(|found| {
            if self.text == text {
                return found.clone();
            }
            let lines: Vec<_> = found.iter().map(|problem| problem.line).collect();
            let lines = follow_lines(&self.text, text, &lines);
            let moved = found.iter().zip(lines).filter_map(|(problem, line)| {
                Some(Problem {
                    line: line?,
                    ..problem.clone()
                })
            });
            moved.collect()
        });
        Linted {
            name: self.name.clone(),
            result,
        }
    }
}

impl Tools {
    pub fn new(root: PathBuf, done: UnboundedSender<Done>) -> Self {
        Self {
            root,
            files: HashMap::new(),
            waiting: VecDeque::new(),
            running: HashSet::new(),
            formatting: 0,
            done,
            out: Vec::new(),
        }
    }

    /// Checks what is new or was saved, and tells the guests what was found. The servers have to be
    /// in sync.
    pub fn sync(&mut self, files: &Files, servers: &Servers) {
        if !servers.on {
            self.waiting.clear();
            for (file, checked) in self.files.drain() {
                for who in checked.told {
                    let none = ToGuest::Tools {
                        file,
                        formatter: false,
                        linters: Vec::new(),
                    };
                    self.out.push((who, none));
                }
            }
            return;
        }
        let open: HashMap<_, _> = files
            .texts()
            .filter(OpenText::is_for_guests)
            .map(|open| (open.file, open))
            .collect();
        let is_same = |file: &u32, path: &str| open.get(file).is_some_and(|own| own.path == path);
        self.files
            .retain(|file, checked| is_same(file, &checked.path));
        for open in open.values().filter(|open| open.text.len() <= MAX_BYTES) {
            let Some(language) = servers.place(open.file).and_then(|p| p.language.as_ref()) else {
                continue;
            };
            let checked = self.files.entry(open.file).or_insert_with(|| Checked {
                path: open.path.to_owned(),
                stamp: None,
                reports: BTreeMap::new(),
                told: HashSet::new(),
            });
            if open.dirty || checked.stamp == open.stamp {
                continue;
            }
            checked.stamp = open.stamp;
            let full = files.full(open.path);
            for linter in &language.linter {
                let folder = full.parent().filter(|_| checks_folder(linter));
                let job = (linter_key(linter), folder.unwrap_or(&full).to_owned());
                if self.waiting.iter().all(|waiting| waiting.job != job) {
                    self.waiting.push_back(Waiting {
                        job,
                        linter: linter.clone(),
                        file: open.file,
                    });
                }
            }
        }
        self.start_waiting(files, servers);
        for (file, checked) in &mut self.files {
            let Some(open) = open.get(file) else {
                continue;
            };
            checked.told.retain(|who| open.readers.contains(who));
            let guests = files.guests().filter(|who| open.readers.contains(who));
            for who in guests {
                if !checked.told.insert(who) {
                    continue;
                }
                let language = servers.place(*file).and_then(|p| p.language.as_ref());
                let reports = checked.reports.values();
                let tools = ToGuest::Tools {
                    file: *file,
                    formatter: language.is_some_and(|language| language.formatter.is_some()),
                    linters: reports.map(|report| report.now(open.text)).collect(),
                };
                self.out.push((who, tools));
            }
        }
    }

    fn start_waiting(&mut self, files: &Files, servers: &Servers) {
        let mut later = VecDeque::new();
        while let Some(next) = self.waiting.pop_front() {
            if self.running.len() >= MAX_LINTERS || self.running.contains(&next.job) {
                later.push_back(next);
                continue;
            }
            let Waiting { job, linter, file } = next;
            let place = servers.place(file);
            let Some((place, open)) = place.zip(files.texts().find(|open| open.file == file))
            else {
                continue;
            };
            let (full, project) = (files.full(open.path), place.project.clone());
            let is_checked = |other: &OpenText| {
                let language = servers.place(other.file).map(|place| &place.language);
                let path = files.full(other.path);
                other.file == file
                    || (checks_folder(&linter)
                        && language == Some(&place.language)
                        && path.parent() == Some(job.1.as_path()))
            };
            let checked = files.texts().filter(is_checked);
            let checked = checked.map(|own| (own.file, own.path.to_owned(), own.text.to_owned()));
            let checked = checked.collect();
            self.running.insert(job.clone());
            let done = self.done.clone();
            tokio::task::spawn_blocking(move || {
                let result = run_linter(&linter, &full, &project);
                let linted = Done::Linted {
                    job,
                    name: linter.command,
                    project,
                    checked,
                    result,
                };
                done.send(linted).ok();
            });
        }
        self.waiting = later;
    }

    pub fn finished(&mut self, files: &Files, done: Done) {
        let (job, name, project, checked, result) = match done {
            Done::Formatted { who, id, result } => {
                self.formatting -= 1;
                if files.is_here(who) {
                    let result = result.map_err(|e| without_root(&self.root, &e));
                    let answer = Answer::Formatted(result);
                    self.out.push((who, ToGuest::Told { id, answer }));
                }
                return;
            }
            Done::Linted {
                job,
                name,
                project,
                checked,
                result,
            } => (job, name, project, checked, result),
        };
        self.running.remove(&job);
        let result = result.map(Option::unwrap_or_default);
        for (file, path, text) in checked {
            let known = self.files.get_mut(&file);
            let Some(known) = known.filter(|known| known.path == path) else {
                continue;
            };
            let result = result.as_ref().map(|found| {
                let own = problems_of(found, &project, &files.full(&path)).into_iter();
                let own = own.take(MAX_PROBLEMS).map(|problem| Problem {
                    file: None,
                    message: without_root(&self.root, &problem.message),
                    ..problem.clone()
                });
                own.collect()
            });
            let result = result.map_err(|e| without_root(&self.root, e));
            let name = name.clone();
            let report = Report { name, text, result };
            known.reports.insert(job.0.clone(), report);
            known.told.clear();
        }
    }

    /// Formats a file as it is in the room, which has to be what the guest sees.
    pub fn format(
        &mut self,
        files: &Files,
        servers: &Servers,
        (who, id): (u32, u64),
        path: &str,
        text: Digest,
    ) {
        if let Err(e) = self.start_format(files, servers, (who, id), path, text) {
            let answer = Answer::Formatted(Err(e.into()));
            self.out.push((who, ToGuest::Told { id, answer }));
        }
    }

    fn start_format(
        &mut self,
        files: &Files,
        servers: &Servers,
        (who, id): (u32, u64),
        path: &str,
        text: Digest,
    ) -> Result<(), &'static str> {
        if !files.can_write(who) {
            return Err("guests can only read here");
        }
        if !servers.on {
            return Err("the owner doesn't let programs run for guests");
        }
        let open = files.texts().find(|open| open.path == path);
        let open = open.filter(|open| open.readers.contains(&who));
        let open = open.ok_or("the file is not open")?;
        if digest(open.text) != text {
            return Err("the file has just changed, so try again");
        }
        let place = servers.place(open.file);
        let tool = place.and_then(|p| Some((p, p.language.as_ref()?.formatter.clone()?)));
        let (place, tool) = tool.ok_or("there is no formatter for it")?;
        if self.formatting >= MAX_FORMATTERS || open.text.len() > MAX_BYTES {
            return Err("the room has too much to do");
        }
        self.formatting += 1;
        let (full, project) = (files.full(path), place.project.clone());
        let (text, done) = (open.text.to_owned(), self.done.clone());
        tokio::task::spawn_blocking(move || {
            let result = run_formatter(&tool, &full, &project, text);
            done.send(Done::Formatted { who, id, result }).ok();
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kod_core::lint::Level;

    use super::*;

    #[test]
    fn problems_follow_the_text() {
        let problem = |line| Problem {
            file: None,
            line,
            column: None,
            level: Level::Warning,
            message: "bad".into(),
        };
        let report = Report {
            name: "x".into(),
            text: "a\nb\nc\n".into(),
            result: Ok(vec![problem(0), problem(1), problem(2)]),
        };
        assert_eq!(
            report.now("new\na\nc\n").result.unwrap(),
            [problem(1), problem(2)]
        );
    }

    #[test]
    fn guests_dont_learn_where_the_folder_is() {
        let root = Path::new("/home/ada/shop");
        let text = "in /home/ada/shop/a.go of /home/ada/shop";
        assert_eq!(without_root(root, text), "in a.go of .");
    }
}
