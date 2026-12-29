//! What a window has open, kept on disk for the next start. Unsaved text is kept too, so that a
//! crash doesn't lose it.
//!
//! Each window has its own files: a `.json` with the tabs, a `.txt` for each unsaved text, and a
//! `.lock` that it holds as long as it runs. A session whose lock is free has ended.

use std::collections::HashSet;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::file::{Format, Stamp};
use crate::layout::{Layout, Side};

/// How many ended sessions to keep. Those with unsaved text don't count.
const KEPT: usize = 50;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Session {
    pub root: Option<PathBuf>,
    pub tabs: Vec<Tab>,
    /// An index in `tabs`.
    pub active: Option<usize>,
    /// How the panes are laid out, counted from 0. `None` for a single one.
    pub layout: Option<Layout>,
    /// The tabs that the panes show, as indices in `tabs`.
    pub shown: Vec<Option<usize>>,
    /// The pane that was used last.
    pub pane: usize,
    /// In milliseconds since 1970.
    pub saved: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Tab {
    /// `None` for a new file.
    pub path: Option<PathBuf>,
    pub anchor: usize,
    pub caret: usize,
    pub scroll: [f32; 2],
    pub temporary: bool,
    /// The first lines of what is folded.
    pub folds: Vec<usize>,
    /// The language chosen in place of the one for the file.
    pub language: Option<String>,
    pub unsaved: Option<Unsaved>,
    pub pane: usize,
    /// For a file that is in other panes too.
    pub others: Vec<Beside>,
    /// The pane with its preview.
    pub preview: Option<usize>,
    /// What `others` was when there were only two sides. Only read.
    #[serde(skip_serializing)]
    pub other: Option<Beside>,
}

/// The place in a file in another pane.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Beside {
    pub pane: usize,
    pub anchor: usize,
    pub caret: usize,
    pub scroll: [f32; 2],
    pub folds: Vec<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Unsaved {
    /// The name of the file with the text, next to the session.
    file: String,
    pub format: Format,
    /// The version of the file that was changed.
    pub stamp: Option<Stamp>,
}

impl Session {
    pub fn has_unsaved(&self) -> bool {
        self.tabs.iter().any(|tab| tab.unsaved.is_some())
    }

    /// Makes one from an older version, or a damaged one, fit for use.
    fn repair(&mut self) {
        for tab in &mut self.tabs {
            if let Some(mut other) = tab.other.take() {
                other.pane = 1 - tab.pane.min(1);
                tab.others.push(other);
            }
        }
        let has_right = |tab: &Tab| tab.pane == 1 || tab.others.iter().any(|own| own.pane == 1);
        if self.layout.is_none() && self.tabs.iter().any(has_right) {
            let mut layout = Layout::Pane(0);
            layout.split(0, 1, Side::Right);
            self.layout = Some(layout);
        }
        self.layout.take_if(|layout| !layout.is_valid());
        let count = self.layout.as_ref().map_or(1, |own| own.panes().len());
        let fit = |pane: &mut usize| *pane = (*pane).min(count - 1);
        fit(&mut self.pane);
        for tab in &mut self.tabs {
            fit(&mut tab.pane);
            tab.preview.iter_mut().for_each(fit);
            tab.others.iter_mut().for_each(|own| fit(&mut own.pane));
            let mut used = HashSet::from([tab.pane]);
            tab.others.retain(|own| used.insert(own.pane));
        }
    }

    fn is_empty(&self) -> bool {
        self.root.is_none() && self.tabs.is_empty()
    }
}

/// An unsaved text to write.
pub struct Text {
    /// An index in [`Session::tabs`].
    pub tab: usize,
    pub doc: u64,
    /// `None` when the last write had the same.
    pub text: Option<String>,
    pub format: Format,
    pub stamp: Option<Stamp>,
}

/// The session of a window that has ended. While this exists, no other window can take it.
pub struct Ended {
    pub session: Session,
    dir: PathBuf,
    id: String,
    _lock: File,
}

impl Ended {
    pub fn text(&self, unsaved: &Unsaved) -> io::Result<String> {
        // It is a name, and must not lead elsewhere.
        match Path::new(&unsaved.file).file_name() {
            Some(name) => fs::read_to_string(self.dir.join(name)),
            None => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    fn delete(&self) {
        delete(&self.dir, &self.id, &self.session);
    }
}

fn delete(dir: &Path, id: &str, session: &Session) {
    // The list goes first, so that it never names a text that is gone.
    if fs::remove_file(dir.join(format!("{id}.json"))).is_ok() {
        for unsaved in session.tabs.iter().filter_map(|tab| tab.unsaved.as_ref()) {
            if let Some(name) = Path::new(&unsaved.file).file_name() {
                fs::remove_file(dir.join(name)).ok();
            }
        }
    }
    fs::remove_file(dir.join(format!("{id}.lock"))).ok();
}

/// The sessions of other windows.
#[derive(Default)]
pub struct Others {
    /// The last one comes first.
    pub ended: Vec<Ended>,
    /// Whether another window is open.
    pub running: bool,
}

/// Finds the sessions in `dir`, and locks those that have ended.
pub fn others(dir: &Path) -> Others {
    let mut others = Others::default();
    // A lock without a session may be of a window that has just started, so it stays.
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "lock") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|id| id.to_str()) else {
            continue;
        };
        let Ok(lock) = File::options().read(true).write(true).open(&path) else {
            continue;
        };
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                others.running = true;
                continue;
            }
            Err(TryLockError::Error(_)) => continue,
        }
        let list = fs::read(dir.join(format!("{id}.json")));
        // One that can't be read stays, as its texts may still be of use.
        if let Some(session) = list
            .ok()
            .and_then(|list| serde_json::from_slice::<Session>(&list).ok())
        {
            let mut session = session;
            session.repair();
            others.ended.push(Ended {
                session,
                dir: dir.to_owned(),
                id: id.to_owned(),
                _lock: lock,
            });
        }
    }
    others
        .ended
        .sort_by_key(|own| std::cmp::Reverse(own.session.saved));
    others
}

/// Forgets the oldest of the sessions, but none with unsaved text.
pub fn forget_old(ended: &[Ended]) {
    let saved = ended.iter().filter(|own| !own.session.has_unsaved());
    for old in saved.skip(KEPT) {
        old.delete();
    }
}

/// Writes the session of this window.
pub struct Store {
    dir: PathBuf,
    id: String,
    /// Held until the window is closed. `None` until something is written.
    lock: Option<File>,
    written: Session,
    /// The documents whose texts are on disk.
    texts: HashSet<u64>,
    /// The number of the last write, so that an older one that comes late does nothing.
    last: u64,
    /// The sessions that go on in this one.
    continues: Vec<Ended>,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.unwrap_or_default().as_nanos();
        Self {
            dir,
            id: format!("{now}-{}", std::process::id()),
            lock: None,
            written: Session::default(),
            texts: HashSet::new(),
            last: 0,
            continues: Vec::new(),
        }
    }

    /// Replaces what is on disk. `texts` are the unsaved ones. The sessions that `continues` has
    /// are a part of this one now, so they are deleted after that.
    pub fn write(
        &mut self,
        number: u64,
        mut session: Session,
        texts: Vec<Text>,
        continues: Vec<Ended>,
    ) -> io::Result<()> {
        self.continues.extend(continues);
        if number <= self.last {
            self.forget_continued();
            return Ok(());
        }
        if session.is_empty() {
            self.end();
            self.last = number;
            return Ok(());
        }
        if self.lock.is_none() {
            create_private(&self.dir)?;
            let lock = File::create(self.dir.join(format!("{}.lock", self.id)))?;
            lock.lock()?;
            self.lock = Some(lock);
        }
        let mut changed = false;
        for text in &texts {
            let file = format!("{}-{}.txt", self.id, text.doc);
            if let Some(content) = &text.text {
                write_private(&self.dir, &file, content.as_bytes(), true)?;
                self.texts.insert(text.doc);
                changed = true;
            }
            session.tabs[text.tab].unsaved = Some(Unsaved {
                file,
                format: text.format,
                stamp: text.stamp,
            });
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        session.saved = now.unwrap_or_default().as_millis() as u64;
        let list = serde_json::to_vec(&session)?;
        write_private(&self.dir, &format!("{}.json", self.id), &list, changed)?;
        // Only now nothing needs the old texts.
        self.texts.retain(|doc| {
            let keep = texts.iter().any(|text| text.doc == *doc);
            if !keep {
                fs::remove_file(self.dir.join(format!("{}-{doc}.txt", self.id))).ok();
            }
            keep
        });
        self.written = session;
        self.last = number;
        self.forget_continued();
        Ok(())
    }

    fn forget_continued(&mut self) {
        for old in self.continues.drain(..) {
            old.delete();
        }
    }

    fn end(&mut self) {
        if self.lock.take().is_some() {
            delete(&self.dir, &self.id, &self.written);
        }
        self.texts.clear();
        self.written = Session::default();
        self.forget_continued();
    }
}

/// Creates a folder that only the user can look into.
pub fn create_private(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Replaces a file in one step. Only the user can read it.
pub fn write_private(dir: &Path, name: &str, bytes: &[u8], sync: bool) -> io::Result<()> {
    let mut temp = tempfile::Builder::new().prefix(".tmp-").tempfile_in(dir)?;
    temp.write_all(bytes)?;
    if sync {
        temp.as_file().sync_all()?;
    }
    temp.persist(dir.join(name)).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Programs that other tests start have the locks for a moment too.
    fn all_ended(dir: &Path) -> Others {
        for _ in 0..200 {
            let found = others(dir);
            if !found.running {
                return found;
            }
            drop(found);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("a session is still running");
    }

    fn session(root: &str, tabs: usize) -> Session {
        Session {
            root: Some(root.into()),
            tabs: vec![Tab::default(); tabs],
            ..Session::default()
        }
    }

    fn text(tab: usize, doc: u64, text: Option<&str>) -> Text {
        Text {
            tab,
            doc,
            text: text.map(str::to_owned),
            format: Format::default(),
            stamp: None,
        }
    }

    #[test]
    fn an_ended_session_can_be_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::new(dir.path().into());
        let texts = vec![text(0, 1, Some("a\r\n")), text(1, 2, Some("b"))];
        store.write(1, session("/a", 2), texts, vec![]).unwrap();
        // The second write keeps one text and drops the other.
        store
            .write(2, session("/a", 1), vec![text(0, 1, None)], vec![])
            .unwrap();
        // This one is late.
        store.write(1, session("/late", 0), vec![], vec![]).unwrap();
        let found = others(dir.path());
        assert!(found.running && found.ended.is_empty());

        drop(store);
        let found = all_ended(dir.path());
        let [ended] = &found.ended[..] else { panic!() };
        assert_eq!(ended.session.root, Some("/a".into()));
        let unsaved = ended.session.tabs[0].unsaved.as_ref().unwrap();
        assert_eq!(ended.text(unsaved).unwrap(), "a\r\n");
        assert!(others(dir.path()).ended.is_empty());

        let mut next = Store::new(dir.path().into());
        next.write(1, session("/a", 0), vec![], found.ended)
            .unwrap();
        // What is left are the files of the new one.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        next.write(2, Session::default(), vec![], vec![]).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn reads_sessions_with_two_sides() {
        let old = r#"{"shown":[0,1],"pane":1,"tabs":[
            {"pane":1,"other":{"caret":3}},{"pane":1},{"pane":7}]}"#;
        let mut session: Session = serde_json::from_str(old).unwrap();
        session.repair();
        assert_eq!(session.layout.as_ref().unwrap().panes(), [0, 1]);
        let [other] = &session.tabs[0].others[..] else {
            panic!()
        };
        assert_eq!((other.pane, other.caret), (0, 3));
        assert_eq!((session.pane, session.tabs[2].pane), (1, 1));
        let mut single: Session = serde_json::from_str(r#"{"tabs":[{}],"pane":4}"#).unwrap();
        single.repair();
        assert_eq!((single.layout, single.pane), (None, 0));
    }

    #[test]
    fn forgets_old_sessions_without_unsaved_text() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..KEPT + 3 {
            let mut store = Store::new(dir.path().into());
            store.id = format!("s{index}");
            let texts = (index == 0).then(|| text(0, 1, Some("a")));
            let texts = texts.into_iter().collect();
            store.write(1, session("/a", 1), texts, vec![]).unwrap();
        }
        forget_old(&all_ended(dir.path()).ended);
        let left = all_ended(dir.path()).ended;
        assert_eq!(left.len(), KEPT + 1);
        assert!(left.iter().any(|own| own.session.has_unsaved()));
    }
}
