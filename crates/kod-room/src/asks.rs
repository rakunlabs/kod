//! What guests get from git, and files that are not text. Reading these takes long, so it runs apart
//! from the rest of the room. Nothing here changes the repository.

use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kod_core::file;
use kod_core::git::{self, Commit, Comparison, Entry, FileState, Start, Status};
use tokio::sync::mpsc::UnboundedSender;

use crate::files::{Files, is_visible};
use crate::message::{Answer, Copied, Question, StartAt, ToGuest, digest};

/// Larger texts are not compared.
const MAX_TEXT: usize = 2 * 1024 * 1024;
/// Larger files would hold up what others type.
const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// The largest piece of a file for a copy.
const MAX_PIECE: u32 = 1024 * 1024;
/// How often to read a piece again that changes at the same time.
const TRIES: usize = 3;
const MAX_RUNNING: usize = 4;
/// How many questions of a guest can wait.
const MAX_WAITING: usize = 256;

pub enum Done {
    Status(Option<Box<(Status, String)>>),
    Answer(u32, ToGuest),
}

type Work = Box<dyn FnOnce() -> Answer + Send>;

pub struct Asks {
    root: PathBuf,
    /// Whether git may run, as it can run code of the repository.
    pub git: bool,
    /// What git has said last. `None` before that.
    status: Option<Option<Status>>,
    /// The status has to be read again. `loud` tells the guests even if it is the same.
    stale: bool,
    loud: bool,
    reading: bool,
    told: HashSet<u32>,
    waiting: VecDeque<(u32, u64, Work)>,
    running: usize,
    done: UnboundedSender<Done>,
    pub out: Vec<(u32, ToGuest)>,
}

/// The name of a file in the room, from its path in the repository. `prefix` is where the folder of
/// the room is in that. `None` if guests must not know it.
fn name_of(path: &str, prefix: &str) -> Option<String> {
    let name = path.strip_prefix(prefix)?;
    is_visible(name).then(|| name.to_owned())
}

/// Leaves out what is not in the room.
fn for_guests(mut status: Status, prefix: &str, files: &Files) -> Status {
    let mut kept = HashSet::new();
    let mut keep = |entries: Vec<Entry>| {
        let entries = entries.into_iter().filter_map(|entry| {
            let name = name_of(&entry.path, prefix)?;
            // A file that is gone is in no list.
            if !files.is_allowed(&name) && entry.state != FileState::Deleted {
                return None;
            }
            kept.insert(name.clone());
            let folders = name.match_indices('/').map(|(at, _)| name[..at].to_owned());
            kept.extend(folders);
            let from = entry.from.and_then(|from| name_of(&from, prefix));
            Some(Entry {
                path: name,
                state: entry.state,
                from,
            })
        });
        entries.collect::<Vec<_>>()
    };
    status.changes.conflicts = keep(status.changes.conflicts);
    status.changes.staged = keep(status.changes.staged);
    status.changes.changed = keep(status.changes.changed);
    status.changes.untracked = keep(status.changes.untracked);
    status.files.retain(|name, _| kept.contains(name));
    status.top = PathBuf::new();
    status.stashes = Vec::new();
    status
}

/// The commits up to where the file had a name that guests must not know. With the names that they
/// know.
fn history_for_guests(path: &Path, prefix: &str) -> Vec<Commit> {
    let mut found = Vec::new();
    for mut commit in git::history(path, None).unwrap_or_default() {
        if name_of(&commit.path, prefix).is_none() {
            break;
        }
        let from = commit.from.take();
        let hidden = from
            .as_ref()
            .is_some_and(|from| name_of(from, prefix).is_none());
        commit.from = from.filter(|_| !hidden);
        found.push(commit);
        if hidden {
            break;
        }
    }
    found
}

fn with_names(commits: &[Commit], prefix: &str) -> Vec<Commit> {
    let commits = commits.iter().map(|commit| Commit {
        path: name_of(&commit.path, prefix).unwrap_or_default(),
        from: commit.from.as_ref().and_then(|from| name_of(from, prefix)),
        ..commit.clone()
    });
    commits.collect()
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        let most = MAX_BYTES / 1024 / 1024;
        return Err(format!("it is larger than {most} MB"));
    }
    fs::read(path).map_err(|e| e.to_string())
}

/// Reads a piece of a file from the disk, or from `unsaved`.
fn copy(path: &Path, unsaved: Option<&[u8]>, from: u64, length: u32) -> Result<Copied, String> {
    let length = length.min(MAX_PIECE);
    #[cfg(unix)]
    let executable = fs::metadata(path).is_ok_and(|meta| {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o100 != 0
    });
    #[cfg(not(unix))]
    let executable = false;
    if let Some(all) = unsaved {
        let start = usize::try_from(from).map_or(all.len(), |from| from.min(all.len()));
        let end = all.len().min(start + length as usize);
        return Ok(Copied {
            bytes: all[start..end].to_vec(),
            size: all.len() as u64,
            version: digest(all),
            executable,
        });
    }
    let failed = |e: io::Error| e.to_string();
    for _ in 0..TRIES {
        let mut file = File::open(path).map_err(failed)?;
        let before = file::stamp(path);
        let size = file.metadata().map_err(failed)?.len();
        file.seek(SeekFrom::Start(from)).map_err(failed)?;
        let mut bytes = Vec::new();
        let mut piece = file.take(length.into());
        piece.read_to_end(&mut bytes).map_err(failed)?;
        if before.is_some() && before == file::stamp(path) {
            return Ok(Copied {
                bytes,
                size,
                version: digest(format!("{before:?}")),
                executable,
            });
        }
    }
    Err("it changes all the time".into())
}

impl Asks {
    pub fn new(root: PathBuf, done: UnboundedSender<Done>) -> Self {
        Self {
            root,
            git: false,
            status: None,
            stale: true,
            loud: false,
            reading: false,
            told: HashSet::new(),
            waiting: VecDeque::new(),
            running: 0,
            done,
            out: Vec::new(),
        }
    }

    pub fn allow_git(&mut self, on: bool) {
        if self.git != on {
            self.git = on;
            self.look_again(true);
        }
    }

    pub fn look_again(&mut self, loud: bool) {
        self.stale = true;
        self.loud |= loud;
    }

    pub fn forget(&mut self, who: u32) {
        self.told.remove(&who);
        self.waiting.retain(|(own, ..)| *own != who);
    }

    /// Starts what can run now, and tells guests what is new.
    pub fn sync(&mut self, files: &Files) {
        if self.stale && !self.git {
            self.stale = false;
            self.take(None);
        }
        // Without guests, nobody wants to know.
        if self.stale && !self.reading && files.guests().next().is_some() {
            (self.stale, self.reading) = (false, true);
            let (root, done) = (self.root.clone(), self.done.clone());
            tokio::task::spawn_blocking(move || {
                let status = git::status(&root).zip(git::prefix(&root)).map(Box::new);
                done.send(Done::Status(status)).ok();
            });
        }
        while self.running < MAX_RUNNING
            && let Some((who, id, work)) = self.waiting.pop_front()
        {
            self.running += 1;
            let done = self.done.clone();
            tokio::task::spawn_blocking(move || {
                let answer = work();
                done.send(Done::Answer(who, ToGuest::Told { id, answer }))
                    .ok();
            });
        }
        if let Some(status) = &self.status {
            for who in files.guests() {
                if self.told.insert(who) {
                    self.out
                        .push((who, ToGuest::Git(status.clone().map(Box::new))));
                }
            }
        }
    }

    fn take(&mut self, status: Option<Status>) {
        let same = self.status.as_ref() == Some(&status);
        if !same || std::mem::take(&mut self.loud) {
            self.told.clear();
        }
        self.status = Some(status);
    }

    pub fn finished(&mut self, files: &Files, done: Done) {
        match done {
            Done::Status(status) => {
                self.reading = false;
                let status = status.filter(|_| self.git);
                self.take(status.map(|own| for_guests(own.0, &own.1, files)));
            }
            Done::Answer(who, answer) => {
                self.running -= 1;
                if files.is_here(who) {
                    self.out.push((who, answer));
                }
            }
        }
    }

    pub fn ask(&mut self, files: &Files, who: u32, id: u64, question: Question) {
        let count = self.waiting.iter().filter(|(own, ..)| *own == who).count();
        let work = match count < MAX_WAITING {
            true => self.work_for(files, question),
            false => Err("too many questions at once".into()),
        };
        match work {
            Ok(work) => self.waiting.push_back((who, id, work)),
            Err(e) => {
                let answer = Answer::Failed(e);
                self.out.push((who, ToGuest::Told { id, answer }));
            }
        }
    }

    fn work_for(&self, files: &Files, question: Question) -> Result<Work, String> {
        if let Question::Bytes(name) = question {
            let full = files.place(&name)?;
            return Ok(Box::new(move || match read(&full) {
                Ok(bytes) => Answer::Bytes(bytes),
                Err(e) => Answer::Failed(e),
            }));
        }
        if let Question::Copy { path, from, length } = question {
            let place = match files.copies {
                true => files.place(&path),
                false => Err("The owner doesn't let guests save a copy".into()),
            };
            let unsaved = files.unsaved(&path);
            return Ok(Box::new(move || {
                let copied = place.and_then(|full| copy(&full, unsaved.as_deref(), from, length));
                Answer::Copied(copied)
            }));
        }
        if let Question::Piece { path, from, length } = question {
            let place = files.place(&path);
            return Ok(Box::new(move || {
                Answer::Copied(place.and_then(|full| copy(&full, None, from, length)))
            }));
        }
        if let Question::Format { .. } = question {
            return Err("not asked here".into());
        }
        if !self.git {
            return Err("git is off in this room".into());
        }
        let root = self.root.clone();
        Ok(match question {
            Question::Bytes(_)
            | Question::Copy { .. }
            | Question::Piece { .. }
            | Question::Format { .. } => return Err("not reached".into()),
            Question::Base(name) => {
                let full = files.place(&name)?;
                Box::new(move || {
                    let base = git::base(&full);
                    Answer::Base(base.filter(|text| text.len() <= MAX_TEXT))
                })
            }
            Question::History(name) => {
                let full = files.place(&name)?;
                Box::new(move || {
                    let prefix = git::prefix(&root).unwrap_or_default();
                    Answer::History(with_names(&history_for_guests(&full, &prefix), &prefix))
                })
            }
            Question::Compare {
                path,
                start,
                with_current,
            } => {
                // Also one that was deleted.
                let full = files.place_of_any(&path)?;
                let now = files.read(&path).unwrap_or_default();
                Box::new(move || {
                    let prefix = git::prefix(&root).unwrap_or_default();
                    let known: Arc<[Commit]> = history_for_guests(&full, &prefix).into();
                    let start = match start {
                        StartAt::Newest => Start::Newest,
                        StartAt::Unstaged => Start::Unstaged,
                        StartAt::Staged => Start::Staged,
                        // Only the commits that the guest was told about.
                        StartAt::Commit(id) => match known.iter().find(|own| own.id == id) {
                            Some(commit) => Start::Commit(commit.clone()),
                            None => return Answer::Failed("The commit is not known here".into()),
                        },
                    };
                    let now = || now.replace("\r\n", "\n");
                    let Comparison { at, history, texts } =
                        git::compare(&full, start, with_current, Some(known), now);
                    if texts.iter().any(|text| text.len() > MAX_TEXT) {
                        return Answer::Failed("The file is too large to compare".into());
                    }
                    Answer::Compared {
                        at,
                        history: with_names(&history, &prefix),
                        texts,
                    }
                })
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::{Access, Rights};

    fn run(folder: &Path, args: &[&str]) {
        let own = ["-c", "user.name=Ada", "-c", "user.email=a@b.c"];
        let mut git = Command::new("git");
        let done = git.args(own).args(args).current_dir(folder).output();
        assert!(done.unwrap().status.success(), "{args:?}");
    }

    /// The folder `room` of a repository that also has files elsewhere.
    fn repository() -> (tempfile::TempDir, Files, Asks) {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let root = top.join("room");
        fs::create_dir(&root).unwrap();
        for name in ["outside.txt", "room/.env", "room/gone.txt", "room/a.txt"] {
            fs::write(top.join(name), format!("{name} is some text\n")).unwrap();
        }
        run(&top, &["init", "-q"]);
        run(&top, &["add", "-A"]);
        run(&top, &["commit", "-q", "-m", "First"]);
        // This one had a name that guests must not know.
        run(&top, &["mv", "outside.txt", "room/moved.txt"]);
        run(&top, &["commit", "-q", "-m", "Move"]);
        fs::write(top.join("outside2.txt"), "").unwrap();
        fs::write(root.join(".env"), "KEY=2\n").unwrap();
        fs::write(root.join("a.txt"), "new\n").unwrap();
        fs::remove_file(root.join("gone.txt")).unwrap();
        let rights = Rights {
            write: true,
            agents: Access::Write,
        };
        let files = Files::new(root.clone(), rights, false);
        let done = tokio::sync::mpsc::unbounded_channel().0;
        let mut asks = Asks::new(root, done);
        asks.git = true;
        (dir, files, asks)
    }

    fn ask(asks: &Asks, files: &Files, question: Question) -> Answer {
        match asks.work_for(files, question) {
            Ok(work) => work(),
            Err(e) => Answer::Failed(e),
        }
    }

    #[test]
    fn git_only_tells_about_the_room() {
        let (_dir, files, asks) = repository();
        let status = git::status(&asks.root).unwrap();
        let status = for_guests(status, &git::prefix(&asks.root).unwrap(), &files);
        let changes = &status.changes;
        let names: Vec<_> = changes.changed.iter().map(|own| &*own.path).collect();
        assert_eq!(names, ["a.txt", "gone.txt"]);
        assert!(changes.untracked.is_empty() && status.top.as_os_str().is_empty());
        let mut files_known: Vec<_> = status.files.keys().cloned().collect();
        files_known.sort();
        assert_eq!(files_known, ["a.txt", "gone.txt"]);

        for name in [".env", "../outside2.txt", "../room/a.txt", "/etc/passwd"] {
            let name = || name.to_owned();
            let compare = Question::Compare {
                path: name(),
                start: StartAt::Newest,
                with_current: false,
            };
            let all = [
                Question::Base(name()),
                Question::History(name()),
                Question::Bytes(name()),
                compare,
            ];
            for question in all {
                let answer = ask(&asks, &files, question);
                assert!(matches!(answer, Answer::Failed(_)), "{answer:?}");
            }
        }
    }

    #[test]
    fn the_past_of_a_file_ends_where_it_was_elsewhere() {
        let (_dir, files, asks) = repository();
        let answer = ask(&asks, &files, Question::History("moved.txt".into()));
        let Answer::History(history) = answer else {
            panic!("{answer:?}");
        };
        assert_eq!(history.len(), 1);
        assert_eq!((&*history[0].path, &history[0].from), ("moved.txt", &None));
        let compare = |path: &str, start| Question::Compare {
            path: path.into(),
            start,
            with_current: false,
        };
        let id = history[0].id.clone();
        let answer = ask(
            &asks,
            &files,
            compare("moved.txt", StartAt::Commit(id.clone())),
        );
        let Answer::Compared { texts, .. } = answer else {
            panic!("{answer:?}");
        };
        assert_eq!(texts, ["", "outside.txt is some text\n"]);
        // A commit that has nothing to do with the file.
        let answer = ask(&asks, &files, compare("a.txt", StartAt::Commit(id)));
        assert!(matches!(answer, Answer::Failed(_)));
        let answer = ask(&asks, &files, compare("gone.txt", StartAt::Unstaged));
        let Answer::Compared { texts, .. } = answer else {
            panic!("{answer:?}");
        };
        assert_eq!(texts, ["room/gone.txt is some text\n", ""]);
    }

    #[test]
    fn copies_come_in_pieces() {
        let (_dir, mut files, asks) = repository();
        files.copies = true;
        let piece = |files: &Files, path: &str, from| {
            let path = path.to_owned();
            let length = 3;
            let copied = ask(&asks, files, Question::Copy { path, from, length });
            let Answer::Copied(copied) = copied else {
                panic!("{copied:?}");
            };
            copied
        };
        let first = piece(&files, "a.txt", 0).unwrap();
        let second = piece(&files, "a.txt", 3).unwrap();
        assert_eq!((&*first.bytes, &*second.bytes), (&b"new"[..], &b"\n"[..]));
        assert_eq!((first.size, first.version), (4, second.version));
        assert!(piece(&files, "a.txt", 9).unwrap().bytes.is_empty());
        fs::write(asks.root.join("a.txt"), "longer\n").unwrap();
        assert_ne!(piece(&files, "a.txt", 3).unwrap().version, first.version);
        assert!(piece(&files, ".env", 0).is_err());
        files.copies = false;
        assert!(piece(&files, "a.txt", 0).is_err());
        // Files can be shown without the right to save a copy.
        let shown = |path: &str| {
            let path = path.to_owned();
            let (from, length) = (1, 2);
            ask(&asks, &files, Question::Piece { path, from, length })
        };
        assert!(matches!(shown("a.txt"), Answer::Copied(Ok(own)) if own.bytes == b"on"));
        assert!(matches!(shown(".env"), Answer::Copied(Err(_))));
    }

    #[test]
    fn git_can_be_off() {
        let (_dir, files, mut asks) = repository();
        asks.git = false;
        let answer = ask(&asks, &files, Question::Base("a.txt".into()));
        assert!(matches!(answer, Answer::Failed(_)));
        let answer = ask(&asks, &files, Question::Bytes("a.txt".into()));
        assert!(matches!(answer, Answer::Bytes(bytes) if bytes == b"new\n"));
    }
}
