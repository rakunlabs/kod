//! Saves the files of a room on the computer of a guest.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use kod_room::{Answer, Copied, Digest, Question, is_visible};

use crate::app::{App, Message};

/// How many pieces are asked for at once.
const AT_ONCE: usize = 4;
/// The smallest and the largest piece of a file.
const PIECE: (u32, u32) = (64 * 1024, 512 * 1024);
/// Pieces get larger when they come faster than this, and smaller when they take longer than the
/// other one. All that is on its way holds up what others type about that long.
const FAST: Duration = Duration::from_millis(150);
const SLOW: Duration = Duration::from_millis(400);
/// How often to start again with a file that changes in the meantime.
const TRIES: usize = 5;
/// How many of the files that are missing to name.
const NAMED: usize = 3;

/// A copy that is being saved.
pub struct Copying {
    id: u64,
    /// The files to ask for, the last one first.
    waiting: Vec<String>,
    pub total: usize,
    pub done: usize,
    pub bytes: u64,
    /// How large a piece to ask for.
    length: u32,
    /// To the thread that writes them. It gives up when this is gone.
    writer: Sender<Came>,
}

/// A piece of a file.
#[derive(Clone, Debug)]
pub struct Piece {
    name: String,
    from: u64,
    /// That of the pieces before it.
    version: Option<Digest>,
    tries: usize,
}

struct Came {
    piece: Piece,
    result: Result<Copied, String>,
    asked: Instant,
}

/// What a piece has led to, once it is on the disk.
#[derive(Debug)]
pub struct Written {
    bytes: u64,
    took: Duration,
    /// The next one of the same file, unless that is done.
    next: Option<Piece>,
}

/// A folder that is only there under its own name once it has everything.
struct Part {
    path: PathBuf,
    done: bool,
}

impl Part {
    fn new(parent: &Path, name: &str, id: u64) -> io::Result<Self> {
        let path = parent.join(format!(".{name}.part-{}-{id}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self { path, done: false })
    }

    fn finish(mut self, parent: &Path, name: &str) -> io::Result<PathBuf> {
        let mut to = parent.join(name);
        let mut number = 2;
        while to.symlink_metadata().is_ok() {
            to = parent.join(format!("{name} {number}"));
            number += 1;
        }
        fs::rename(&self.path, &to)?;
        self.done = true;
        Ok(to)
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.done {
            fs::remove_dir_all(&self.path).ok();
        }
    }
}

/// The files of a copy that have some of their pieces.
struct Writer<'a> {
    folder: &'a Path,
    open: HashMap<String, File>,
}

impl Writer<'_> {
    fn write(&mut self, piece: &Piece, copied: &Copied) -> io::Result<()> {
        let name = &piece.name;
        let path = crate::scm::full_path(self.folder, name);
        if !self.open.contains_key(name) {
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder)?;
            }
            // Two names can be the same one on this system.
            self.open.insert(name.clone(), File::create_new(&path)?);
        }
        let Some(file) = self.open.get_mut(name) else {
            return Ok(());
        };
        if piece.from == 0 {
            file.set_len(0)?;
            file.rewind()?;
        }
        file.write_all(&copied.bytes)?;
        #[cfg(unix)]
        if copied.executable {
            use std::os::unix::fs::PermissionsExt;
            let mode = file.metadata()?.permissions().mode();
            // Whoever can read it can run it.
            let mode = mode | ((mode & 0o444) >> 2);
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }

    /// Returns the piece to go on with.
    fn take(
        &mut self,
        piece: Piece,
        result: Result<Copied, String>,
    ) -> Result<Option<Piece>, Failed> {
        // The names come from somebody else. A `.git` from them could run programs here.
        if !is_visible(&piece.name) {
            return Err(Failed::File("its name is not allowed".into()));
        }
        let copied = result.map_err(Failed::File)?;
        if piece.version.is_some_and(|own| own != copied.version) {
            let again = Piece {
                from: 0,
                version: None,
                tries: piece.tries + 1,
                ..piece
            };
            return match again.tries < TRIES {
                true => Ok(Some(again)),
                false => Err(Failed::File("it changes all the time".into())),
            };
        }
        self.write(&piece, &copied).map_err(|e| match e.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Failed::All(e),
            _ => Failed::File(e.to_string()),
        })?;
        let from = piece.from + copied.bytes.len() as u64;
        if from >= copied.size {
            self.open.remove(&piece.name);
            return Ok(None);
        }
        if copied.bytes.is_empty() {
            return Err(Failed::File("the room has not sent all of it".into()));
        }
        Ok(Some(Piece {
            from,
            version: Some(copied.version),
            ..piece
        }))
    }

    /// Removes what is there of a file.
    fn drop_file(&mut self, name: &str) {
        if self.open.remove(name).is_some() {
            fs::remove_file(crate::scm::full_path(self.folder, name)).ok();
        }
    }
}

enum Failed {
    File(String),
    /// The others would fail too.
    All(io::Error),
}

/// Writes what comes, and says what to ask for next. Returns what to tell the user.
fn save(
    parent: &Path,
    name: &str,
    id: u64,
    total: usize,
    pieces: &Receiver<Came>,
    written: impl Fn(Written),
) -> String {
    let failed = |e: io::Error| format!("Could not save a copy in {}: {e}", parent.display());
    let part = match Part::new(parent, name, id) {
        Ok(part) => part,
        Err(e) => return failed(e),
    };
    let mut writer = Writer {
        folder: &part.path,
        open: HashMap::new(),
    };
    let mut missing = Vec::new();
    let mut done = 0;
    while done < total {
        let Ok(came) = pieces.recv() else {
            return "The copy was stopped before it had all files, so nothing was saved".into();
        };
        let name = came.piece.name.clone();
        let bytes = came.result.as_ref().map_or(0, |own| own.bytes.len() as u64);
        let next = match writer.take(came.piece, came.result) {
            Ok(next) => next,
            Err(Failed::All(e)) => {
                return failed(e);
            }
            Err(Failed::File(e)) => {
                writer.drop_file(&name);
                missing.push(format!("{name}: {e}"));
                None
            }
        };
        done += usize::from(next.is_none());
        let took = came.asked.elapsed();
        written(Written { bytes, took, next });
    }
    drop(writer);
    let to = match part.finish(parent, name) {
        Ok(to) => to,
        Err(e) => return failed(e),
    };
    let mut note = format!("The copy is in {}", to.display());
    if !missing.is_empty() {
        let more = missing.len().saturating_sub(NAMED);
        missing.sort();
        missing.truncate(NAMED);
        note += &format!(". Not in it: {}", missing.join("; "));
        if more > 0 {
            note += &format!("; and {more} more");
        }
    }
    note
}

impl App {
    /// Saves the files of the room in a new folder in `parent`.
    pub fn save_copy(&mut self, parent: PathBuf) {
        let id = self.take_id();
        let root = self.root.as_deref().and_then(Path::file_name);
        let name = root.unwrap_or("room".as_ref()).to_string_lossy();
        let name = name.into_owned();
        let deliver = self.deliver();
        let Some(room) = self.online.room.as_mut().filter(|room| room.can_copy()) else {
            self.notice = Some("The files of the room can't be copied now".into());
            return;
        };
        let mut waiting: Vec<_> = room.files().iter().cloned().collect();
        waiting.sort_by(|a, b| b.cmp(a));
        let total = waiting.len();
        let more = room.has_more_files();
        let (writer, pieces) = channel();
        room.copying = Some(Copying {
            id,
            waiting,
            total,
            done: 0,
            bytes: 0,
            length: PIECE.0,
            writer,
        });
        std::thread::spawn(move || {
            let written = |written| deliver(Message::CopyWritten { id, written });
            let mut note = save(&parent, &name, id, total, &pieces, written);
            if more {
                note += ". The folder has more files than a room can list, and those are not in it";
            }
            deliver(Message::CopySaved { id, note });
        });
        for _ in 0..AT_ONCE {
            self.copy_next();
        }
    }

    /// Asks for the start of the next file.
    fn copy_next(&mut self) {
        let copying = self.online.room.as_mut();
        let copying = copying.and_then(|room| room.copying.as_mut());
        if let Some(name) = copying.and_then(|copying| copying.waiting.pop()) {
            self.ask_piece(Piece {
                name,
                from: 0,
                version: None,
                tries: 0,
            });
        }
    }

    fn ask_piece(&mut self, piece: Piece) {
        let copying = self.online.room.as_ref();
        let Some(copying) = copying.and_then(|room| room.copying.as_ref()) else {
            return;
        };
        let (writer, length, asked) = (copying.writer.clone(), copying.length, Instant::now());
        let path = self.path_in_room(&piece.name);
        let Some(path) = path.filter(|_| is_visible(&piece.name)) else {
            let result = Err("its name is not allowed".into());
            writer
                .send(Came {
                    piece,
                    result,
                    asked,
                })
                .ok();
            return;
        };
        let from = piece.from;
        let ask = |path| Question::Copy { path, from, length };
        self.ask_room(&path, ask, move |answer| {
            let result = match answer {
                Answer::Copied(result) => result,
                Answer::Failed(e) => Err(e),
                _ => Err("the room has sent something else".into()),
            };
            writer
                .send(Came {
                    piece,
                    result,
                    asked,
                })
                .ok();
        });
    }

    /// Goes on after a piece is on the disk. So no more comes than the disk can take.
    pub fn copy_written(&mut self, id: u64, written: Written) {
        let copying = self.online.room.as_mut();
        let copying = copying.and_then(|room| room.copying.as_mut());
        let Some(copying) = copying.filter(|copying| copying.id == id) else {
            return;
        };
        copying.bytes += written.bytes;
        copying.length = next_length(copying.length, &written);
        match written.next {
            Some(piece) => self.ask_piece(piece),
            None => {
                copying.done += 1;
                self.copy_next();
            }
        }
    }

    pub fn stop_copy(&mut self) {
        if let Some(room) = &mut self.online.room {
            room.copying = None;
        }
    }

    pub fn copy_saved(&mut self, id: u64, note: String) {
        if let Some(room) = &mut self.online.room
            && room.copying.as_ref().is_some_and(|own| own.id == id)
        {
            room.copying = None;
        }
        self.notice = Some(note);
    }
}

/// How large a piece should be after another one has come.
fn next_length(length: u32, written: &Written) -> u32 {
    let length = match written.took {
        // Small files say nothing about large pieces.
        took if took < FAST && written.bytes >= length.into() => length * 2,
        took if took > SLOW => length / 2,
        _ => length,
    };
    length.clamp(PIECE.0, PIECE.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(name: &str) -> Piece {
        Piece {
            name: name.into(),
            from: 0,
            version: None,
            tries: 0,
        }
    }

    fn copied(text: &str, size: usize, version: u8) -> Result<Copied, String> {
        Ok(Copied {
            bytes: text.into(),
            size: size as u64,
            version: [version; 8],
            executable: text == "run.sh",
        })
    }

    fn send(sender: &Sender<Came>, piece: Piece, result: Result<Copied, String>) {
        let asked = Instant::now();
        sender
            .send(Came {
                piece,
                result,
                asked,
            })
            .unwrap();
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn writes_only_what_is_safe() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("shop")).unwrap();
        let (sender, files) = channel();
        let bad = [".git/config", "in/.GIT/config", "../up", "/etc/x", "a\\b"];
        for name in bad.into_iter().chain(["in/a.txt", "run.sh"]) {
            send(&sender, piece(name), copied(name, name.len(), 0));
        }
        let note = save(dir.path(), "shop", 1, bad.len() + 2, &files, |_| {});
        assert!(
            note.contains("shop 2") && note.contains("and 2 more"),
            "{note}"
        );
        assert_eq!(names(dir.path()), ["shop", "shop 2"]);
        let to = dir.path().join("shop 2");
        assert_eq!(names(&to), ["in", "run.sh"]);
        assert_eq!(names(&to.join("in")), ["a.txt"]);
        #[cfg(unix)]
        for (name, runs) in [("run.sh", true), ("in/a.txt", false)] {
            use std::os::unix::fs::PermissionsExt;
            let mode = to.join(name).metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o100 != 0, runs);
        }
    }

    #[test]
    fn leaves_nothing_behind_when_it_breaks_off() {
        let dir = tempfile::tempdir().unwrap();
        let (sender, files) = channel();
        send(&sender, piece("a.txt"), copied("one", 3, 0));
        send(&sender, piece("b.txt"), copied("one", 9, 0));
        drop(sender);
        let note = save(dir.path(), "shop", 1, 2, &files, |_| {});
        assert!(note.contains("nothing was saved"), "{note}");
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn a_file_that_changes_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = Writer {
            folder: dir.path(),
            open: HashMap::new(),
        };
        let mut take = |piece: Piece, text: &str, size, version| {
            writer
                .take(piece, copied(text, size, version))
                .unwrap_or_else(|_| panic!("it has failed"))
        };
        let next = take(piece("a.txt"), "old", 6, 1).unwrap();
        assert_eq!(next.from, 3);
        let again = take(next, "er\n", 5, 2).unwrap();
        assert_eq!((again.from, again.version, again.tries), (0, None, 1));
        let next = take(again, "new", 5, 2).unwrap();
        assert!(take(next, "s\n", 5, 2).is_none());
        let text = fs::read_to_string(dir.path().join("a.txt")).unwrap();
        assert_eq!(text, "news\n");
        // Not for ever.
        let mut next = piece("b.txt");
        (next.version, next.tries) = (Some([0; 8]), TRIES - 1);
        assert!(writer.take(next, copied("x", 1, 1)).is_err());
        // Nor if nothing more comes.
        assert!(writer.take(piece("c.txt"), copied("", 9, 1)).is_err());
    }

    #[test]
    fn pieces_fit_the_connection() {
        let after = |length, bytes, millis| {
            let took = Duration::from_millis(millis);
            let next = None;
            next_length(length, &Written { bytes, took, next })
        };
        let (least, most) = PIECE;
        assert_eq!(after(least, least.into(), 10), least * 2);
        assert_eq!(after(least, 100, 10), least);
        assert_eq!(after(most, most.into(), 10), most);
        assert_eq!(after(most, most.into(), 900), most / 2);
        assert_eq!(after(least, least.into(), 900), least);
    }
}
