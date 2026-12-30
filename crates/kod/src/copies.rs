//! Saves the files of a room on the computer of a guest.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use kod_room::{Answer, Copied, Question, is_visible};

use crate::app::{App, Message};

/// How many files are asked for at once. More would hold up what others type.
const AT_ONCE: usize = 4;
/// How many of the files that are missing to name.
const NAMED: usize = 3;

type Came = (String, Result<Copied, String>);

/// A copy that is being saved.
pub struct Copying {
    id: u64,
    /// The files to ask for, the last one first.
    waiting: Vec<String>,
    pub total: usize,
    pub came: usize,
    /// To the thread that writes them. It gives up when this is gone.
    writer: Sender<Came>,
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

fn write(folder: &Path, name: &str, copied: &Copied) -> Result<(), String> {
    // The names come from somebody else. A `.git` from them could run programs here.
    if !is_visible(name) {
        return Err("its name is not allowed".into());
    }
    let path = crate::scm::full_path(folder, name);
    let written = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        // Two names can be the same one on this system.
        .and_then(|()| File::create_new(&path))
        .and_then(|mut file| {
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
        });
    written.map_err(|e| e.to_string())
}

/// Writes what comes. Returns what to tell the user.
fn save(parent: &Path, name: &str, id: u64, total: usize, files: &Receiver<Came>) -> String {
    let failed = |e: io::Error| format!("Could not save a copy in {}: {e}", parent.display());
    let part = match Part::new(parent, name, id) {
        Ok(part) => part,
        Err(e) => return failed(e),
    };
    let mut missing = Vec::new();
    for _ in 0..total {
        let Ok((name, result)) = files.recv() else {
            return "The copy was not saved, as the connection to the room has ended".into();
        };
        let result = result.and_then(|copied| write(&part.path, &name, &copied));
        if let Err(e) = result {
            missing.push(format!("{name}: {e}"));
        }
    }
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
        let (writer, files) = channel();
        room.copying = Some(Copying {
            id,
            waiting,
            total,
            came: 0,
            writer,
        });
        std::thread::spawn(move || {
            let mut note = save(&parent, &name, id, total, &files);
            if more {
                note += ". The folder has more files than a room can list, and those are not in it";
            }
            deliver(Message::CopySaved { id, note });
        });
        for _ in 0..AT_ONCE {
            self.copy_next();
        }
    }

    fn copy_next(&mut self) {
        let copying = self.online.room.as_mut();
        let Some(copying) = copying.and_then(|room| room.copying.as_mut()) else {
            return;
        };
        let id = copying.id;
        let Some(name) = copying.waiting.pop() else {
            return;
        };
        let deliver = self.deliver();
        let path = self.path_in_room(&name).filter(|_| is_visible(&name));
        let Some(path) = path else {
            let result = Err("its name is not allowed".into());
            return deliver(Message::CopyCame { id, name, result });
        };
        self.ask_room(&path, Question::Copy, move |answer| {
            let result = match answer {
                Answer::Copied(result) => result,
                Answer::Failed(e) => Err(e),
                _ => Err("the room has sent something else".into()),
            };
            deliver(Message::CopyCame { id, name, result });
        });
    }

    pub fn copy_came(&mut self, id: u64, name: String, result: Result<Copied, String>) {
        let copying = self.online.room.as_mut();
        let copying = copying.and_then(|room| room.copying.as_mut());
        if let Some(copying) = copying.filter(|copying| copying.id == id) {
            copying.came += 1;
            copying.writer.send((name, result)).ok();
            self.copy_next();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn copied(text: &str, executable: bool) -> Result<Copied, String> {
        let bytes = text.into();
        Ok(Copied { bytes, executable })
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
            let file = copied(name, name == "run.sh");
            sender.send((name.to_owned(), file)).unwrap();
        }
        let note = save(dir.path(), "shop", 1, bad.len() + 2, &files);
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
        sender.send(("a.txt".into(), copied("one", false))).unwrap();
        drop(sender);
        let note = save(dir.path(), "shop", 1, 2, &files);
        assert!(note.contains("not saved"), "{note}");
        assert!(names(dir.path()).is_empty());
    }
}
