//! The files of a room. Everybody in it, also the owner, changes the texts here, and only this part
//! writes them to the disk.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use kod_core::file::{self, Format, MAX_BYTES, SaveError, Stamp};
use kod_core::search::{Matches, Options, Query, search_folder};
use kod_core::workspace::{self, Entry, Listing};
use kod_core::{files, text};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{GetString, ReadTxn, StateVector, Text, TextRef, Transact};

use crate::check::read_update;
use crate::message::{CaretAt, Known, OWNER, Opened, Person, Place, Rights, ToGuest, ToHost};
use crate::{COLORS, TEXT};

const MAX_NAME: usize = 40;
/// Encoded places in a text are much shorter.
const MAX_CARET: usize = 64;

struct Shared {
    path: String,
    doc: yrs::Doc,
    content: TextRef,
    /// What `doc` says.
    text: String,
    format: Format,
    /// What is on the disk.
    saved: (String, Format),
    stamp: Option<Stamp>,
    readers: HashSet<u32>,
    /// Somebody who had it open lost the connection. They come back with changes to this text.
    kept: bool,
}

/// A file as it was when the room ended.
#[derive(Clone, Debug)]
pub struct Left {
    pub path: String,
    pub text: String,
    pub format: Format,
    pub saved: String,
    pub saved_format: Format,
    pub stamp: Option<Stamp>,
}

/// What to do with somebody after a message.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    /// The message can't come from a kod that works as it should.
    Remove(&'static str),
    /// The text of a file may be damaged now.
    Broken,
}

/// Runs elsewhere, as it takes long.
pub struct Search {
    who: u32,
    id: u64,
    root: PathBuf,
    query: Query,
    unsaved: HashMap<PathBuf, String>,
    allowed: Arc<HashSet<String>>,
    current: Arc<AtomicU64>,
}

impl Search {
    pub fn run(self) -> Option<(u32, ToGuest)> {
        let old = || self.current.load(Ordering::Relaxed) != self.id;
        let mut matches = search_folder(&self.root, &self.query, &self.unsaved, old);
        matches
            .matches
            .retain(|found| self.allowed.contains(&found.path));
        let id = self.id;
        (!old()).then_some((self.who, ToGuest::Found { id, matches }))
    }
}

pub struct Files {
    root: PathBuf,
    rights: Rights,
    people: BTreeMap<u32, Person>,
    listing: Listing,
    /// The files in `listing`.
    allowed: Arc<HashSet<String>>,
    open: BTreeMap<u32, Shared>,
    next: u32,
    carets: HashMap<u32, (u32, CaretAt)>,
    searches: HashMap<u32, Arc<AtomicU64>>,
    /// What to send, and to whom.
    pub out: Vec<(u32, ToGuest)>,
    pub search: Option<Search>,
    /// The folder has to be listed again, with [`list`].
    pub stale: bool,
}

/// Whether a file often has passwords or keys in it.
fn is_secret(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let is_example = ["example", "sample", "template", "dist"]
        .iter()
        .any(|end| name.ends_with(&format!(".{end}")));
    let ends = [".pem", ".key", ".p12", ".pfx", ".kdbx", ".jks", ".keystore"];
    let names = [
        ".envrc",
        ".netrc",
        "_netrc",
        ".npmrc",
        ".pypirc",
        ".pgpass",
        ".htpasswd",
        ".git-credentials",
        "credentials.json",
        "id_rsa",
        "id_dsa",
        "id_ecdsa",
        "id_ed25519",
    ];
    let is_env = name == ".env" || name.starts_with(".env.") || name.ends_with(".env");
    (is_env && !is_example)
        || names.contains(&name.as_str())
        || ends.iter().any(|end| name.ends_with(end))
}

/// Lists what is in the room. This can take long.
pub fn list(root: &Path) -> Listing {
    let mut listing = workspace::list(root);
    let is_shown = |entry: &Entry| entry.dir || !is_secret(&entry.path);
    listing.entries.retain(is_shown);
    listing
}

/// Whether a path from somebody else stays in the folder, going by its name.
fn is_inside(path: &str) -> bool {
    let is_name = |part: &str| {
        let part = part.trim_end_matches(['.', ' ']);
        !part.is_empty() && !part.eq_ignore_ascii_case(".git")
    };
    path.split('/').all(is_name) && !path.contains(['\\', ':', '\0'])
}

impl Shared {
    fn is_dirty(&self) -> bool {
        self.text != self.saved.0 || self.format != self.saved.1
    }

    /// Puts another text in place of this one. Returns the change.
    fn replace(&mut self, new: &str) -> Vec<u8> {
        let mut change = self.doc.transact_mut();
        for (old, new) in text::edits(&self.text, new).into_iter().rev() {
            let (at, len) = (old.start as u32, old.len() as u32);
            if len > 0 {
                self.content.remove_range(&mut change, at, len);
            }
            if !new.is_empty() {
                self.content.insert(&mut change, at, &new);
            }
        }
        self.text = self.content.get_string(&change);
        change.encode_update_v1()
    }
}

impl Files {
    pub fn new(root: PathBuf, rights: Rights) -> Self {
        let mut files = Self {
            root,
            rights,
            people: BTreeMap::new(),
            listing: Listing::default(),
            allowed: Arc::default(),
            open: BTreeMap::new(),
            next: 1,
            carets: HashMap::new(),
            searches: HashMap::new(),
            out: Vec::new(),
            search: None,
            stale: false,
        };
        files.set_listing(list(&files.root));
        files
    }

    fn full(&self, path: &str) -> PathBuf {
        // One component at a time gives the system's own separators.
        self.root.iter().chain(Path::new(path).iter()).collect()
    }

    pub fn root(&self) -> PathBuf {
        self.root.clone()
    }

    fn set_listing(&mut self, listing: Listing) {
        let files = listing.entries.iter().filter(|entry| !entry.dir);
        self.allowed = Arc::new(files.map(|entry| entry.path.clone()).collect());
        self.listing = listing;
    }

    /// Takes what [`list`] has found.
    pub fn listed(&mut self, listing: Listing) {
        if listing != self.listing {
            self.set_listing(listing);
            self.tell_all(&ToGuest::Listing(self.listing.clone()));
        }
    }

    fn tell(&mut self, who: u32, message: ToGuest) {
        self.out.push((who, message));
    }

    fn tell_all(&mut self, message: &ToGuest) {
        for &who in self.people.keys() {
            self.out.push((who, message.clone()));
        }
    }

    fn tell_readers(&mut self, file: u32, but: Option<u32>, message: &ToGuest) {
        let Some(shared) = self.open.get(&file) else {
            return;
        };
        for &who in shared.readers.iter().filter(|who| Some(**who) != but) {
            self.out.push((who, message.clone()));
        }
    }

    /// The files that have changes which are not on the disk.
    pub fn left(&mut self) -> Vec<Left> {
        let all = std::mem::take(&mut self.open).into_values();
        let all = all.map(|shared| Left {
            path: shared.path,
            text: shared.text,
            format: shared.format,
            saved: shared.saved.0,
            saved_format: shared.saved.1,
            stamp: shared.stamp,
        });
        all.collect()
    }

    pub fn is_here(&self, who: u32) -> bool {
        self.people.contains_key(&who)
    }

    pub fn leave(&mut self, who: u32) {
        if self.people.remove(&who).is_none() {
            return;
        }
        self.searches.remove(&who);
        self.carets.remove(&who);
        let ids: Vec<_> = self.open.keys().copied().collect();
        for file in ids {
            if let Some(shared) = self.open.get_mut(&file) {
                shared.kept |= shared.readers.remove(&who);
            }
        }
        self.tell_all(&ToGuest::People(self.people.values().cloned().collect()));
    }

    fn close(&mut self, who: u32, file: u32) {
        if let Some(shared) = self.open.get_mut(&file) {
            shared.readers.remove(&who);
            // Changes stay until somebody saves them or the room ends.
            if shared.readers.is_empty() && !shared.kept && !shared.is_dirty() {
                self.open.remove(&file);
            }
        }
    }

    pub fn handle(&mut self, who: u32, message: ToHost) -> Verdict {
        if let ToHost::Hello { name, color } = message {
            self.enter(who, &name, color);
            return Verdict::Fine;
        }
        if !self.is_here(who) {
            return Verdict::Remove("no greeting");
        }
        let owns = who == OWNER;
        let writes = owns || self.rights.write;
        match message {
            ToHost::Hello { .. } => {}
            ToHost::Open { path, known } => {
                let result = self.open(who, &path, known);
                self.tell(who, ToGuest::Opened { path, result });
            }
            ToHost::Create { path } => {
                let result = match writes {
                    true => self.create(&path),
                    false => Err("Guests can only read here".into()),
                };
                let result = result.and_then(|()| self.open(who, &path, Known::Nothing));
                self.tell(who, ToGuest::Opened { path, result });
            }
            ToHost::Close { file } => {
                self.close(who, file);
                if self.carets.get(&who).is_some_and(|(at, _)| *at == file) {
                    self.caret(who, file, None);
                }
            }
            ToHost::Update { file, update } if writes => return self.update(who, file, &update),
            ToHost::Format { file, format } if writes => {
                if let Some(shared) = self.open.get_mut(&file) {
                    shared.format = format;
                    self.tell_state(file);
                }
            }
            ToHost::Caret { file, caret } => self.caret(who, file, caret),
            ToHost::Save { file, force } if writes => self.save(who, file, force && owns),
            ToHost::Search { id, text, options } => self.search(who, id, &text, options),
            ToHost::Refresh if owns => {
                self.refresh();
            }
            ToHost::Reload { file } if owns => self.reload(file),
            ToHost::Moved { from, to } if owns => self.moved(&from, &to),
            // A guest without the right to do it.
            _ => {}
        }
        Verdict::Fine
    }

    fn enter(&mut self, who: u32, name: &str, color: u8) {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let name = name.chars().filter(|char| !char.is_control());
        let name: String = name.take(MAX_NAME).collect();
        let name = match name.is_empty() {
            true if who == OWNER => "Owner".into(),
            true => format!("Guest {who}"),
            false => name,
        };
        // Two people only have the same color when there are not enough.
        let color = color % COLORS;
        let is_free = |color: &u8| self.people.values().all(|person| person.color != *color);
        let mut colors = (0..COLORS).map(|step| (color + step) % COLORS);
        let color = colors.find(is_free).unwrap_or(color);
        let person = Person {
            id: who,
            name,
            color,
        };
        self.people.insert(who, person);
        let project = self.root.file_name().unwrap_or(self.root.as_os_str());
        let project = project.to_string_lossy().into_owned();
        let rights = match who {
            OWNER => Rights { write: true },
            _ => self.rights,
        };
        self.tell(
            who,
            ToGuest::Welcome {
                you: who,
                project,
                rights,
            },
        );
        self.tell(who, ToGuest::Listing(self.listing.clone()));
        self.tell_all(&ToGuest::People(self.people.values().cloned().collect()));
        let carets = self.carets.iter().filter_map(|(&who, (file, caret))| {
            let path = self.open.get(file)?.path.clone();
            let caret = caret.clone();
            let place = Some(Place { path, caret });
            Some(ToGuest::Caret { who, place })
        });
        let carets: Vec<_> = carets.map(|caret| (who, caret)).collect();
        self.out.extend(carets);
    }

    /// Whether the file is really in the folder, and not behind a link that leads out of it.
    fn check_place(&self, full: &Path) -> Result<(), String> {
        let existing = full.ancestors().find(|p| p.symlink_metadata().is_ok());
        let real = existing.and_then(|path| path.canonicalize().ok());
        let root = self.root.canonicalize().map_err(|e| e.to_string())?;
        match real.is_some_and(|real| real.starts_with(root)) {
            true => Ok(()),
            false => Err("The file is not in the folder of the room".into()),
        }
    }

    fn create(&mut self, path: &str) -> Result<(), String> {
        if !is_inside(path) || is_secret(path) {
            return Err("There can't be a file with this name in the room".into());
        }
        let full = self.full(path);
        self.check_place(&full)?;
        files::create(&full, false).map_err(|e| e.to_string())?;
        let mut listing = self.listing.clone();
        let folders = path.match_indices('/').map(|(at, _)| (&path[..at], true));
        for (path, dir) in folders.chain([(path, false)]) {
            let path = path.to_owned();
            listing.entries.push(Entry { path, dir });
        }
        listing.entries.sort();
        listing.entries.dedup();
        self.listed(listing);
        Ok(())
    }

    fn open(&mut self, who: u32, path: &str, known: Known) -> Result<Opened, String> {
        let known_file = self.open.iter().find(|(_, shared)| shared.path == path);
        let known_file = known_file.map(|(&file, _)| file);
        let mut taken = false;
        let file = match known_file {
            Some(file) => file,
            None => {
                if !self.allowed.contains(path) {
                    return Err("The file is not in the room".into());
                }
                let full = self.full(path);
                self.check_place(&full)?;
                let loaded = file::load(&full).map_err(|e| e.to_string())?;
                let doc = yrs::Doc::new();
                let content = doc.get_or_insert_text(TEXT);
                match &known {
                    Known::State(state) if who == OWNER => {
                        let state = read_update(state).ok_or("The text could not be read")?;
                        let mut change = doc.transact_mut();
                        change.apply_update(state).map_err(|e| e.to_string())?;
                        taken = true;
                    }
                    _ => content.insert(&mut doc.transact_mut(), 0, &loaded.text),
                }
                let text = content.get_string(&doc.transact());
                let file = self.next;
                self.next += 1;
                let shared = Shared {
                    path: path.to_owned(),
                    doc,
                    content,
                    text,
                    format: loaded.format,
                    saved: (loaded.text, loaded.format),
                    stamp: loaded.stamp,
                    readers: HashSet::new(),
                    kept: false,
                };
                self.open.insert(file, shared);
                file
            }
        };
        let shared = self.open.get_mut(&file).ok_or("The file was closed")?;
        shared.readers.insert(who);
        let vector = match &known {
            Known::Vector(vector) => StateVector::decode_v1(vector).unwrap_or_default(),
            _ => StateVector::default(),
        };
        let read = shared.doc.transact();
        Ok(Opened {
            file,
            update: match taken {
                true => Vec::new(),
                false => read.encode_diff_v1(&vector),
            },
            vector: read.state_vector().encode_v1(),
            format: shared.format,
            dirty: shared.is_dirty(),
            stamp: shared.stamp,
            taken,
        })
    }

    fn tell_state(&mut self, file: u32) {
        if let Some(shared) = self.open.get(&file) {
            let state = ToGuest::State {
                file,
                dirty: shared.is_dirty(),
                format: shared.format,
            };
            self.tell_readers(file, None, &state);
        }
    }

    fn update(&mut self, who: u32, file: u32, update: &[u8]) -> Verdict {
        let Some(shared) = self.open.get_mut(&file) else {
            return Verdict::Fine;
        };
        if !shared.readers.contains(&who) {
            return Verdict::Remove("changed a file that is not open");
        }
        if (shared.text.len() + update.len()) as u64 > MAX_BYTES {
            return Verdict::Remove("the text is too long");
        }
        let Some(change) = read_update(update) else {
            return Verdict::Remove("a damaged change");
        };
        let was_dirty = shared.is_dirty();
        // It can still refer to parts of the text in ways that nobody has thought of.
        let applied = catch_unwind(AssertUnwindSafe(|| {
            shared.doc.transact_mut().apply_update(change).ok()?;
            Some(shared.content.get_string(&shared.doc.transact()))
        }));
        match applied {
            Ok(Some(text)) => shared.text = text,
            _ => return Verdict::Broken,
        }
        let is_dirty = shared.is_dirty();
        let update = update.to_vec();
        self.tell_readers(file, Some(who), &ToGuest::Update { file, update });
        if was_dirty != is_dirty {
            self.tell_state(file);
        }
        Verdict::Fine
    }

    fn caret(&mut self, who: u32, file: u32, caret: Option<CaretAt>) {
        let path = self.open.get(&file).map(|shared| shared.path.clone());
        let is_short = |c: &CaretAt| c.anchor.len() <= MAX_CARET && c.focus.len() <= MAX_CARET;
        let place = caret.filter(is_short).zip(path);
        match &place {
            Some((caret, _)) => self.carets.insert(who, (file, caret.clone())),
            None => self.carets.remove(&who),
        };
        let place = place.map(|(caret, path)| Place { path, caret });
        for &other in self.people.keys().filter(|other| **other != who) {
            let place = place.clone();
            self.out.push((other, ToGuest::Caret { who, place }));
        }
    }

    fn save(&mut self, who: u32, file: u32, force: bool) {
        let Some(shared) = self.open.get(&file) else {
            return;
        };
        let full = self.full(&shared.path);
        let checked = self.check_place(&full);
        let failed = |reason: String, changed| ToGuest::NotSaved {
            file,
            reason,
            changed,
        };
        let saved = checked.map_err(|e| failed(e, false)).and_then(|()| {
            let saved = file::save(&full, &shared.text, shared.format, shared.stamp, force);
            saved.map_err(|e| failed(e.to_string(), matches!(e, SaveError::Changed)))
        });
        match saved {
            Err(message) => self.tell(who, message),
            Ok(stamp) => {
                if let Some(shared) = self.open.get_mut(&file) {
                    shared.saved = (shared.text.clone(), shared.format);
                    shared.stamp = Some(stamp);
                }
                self.tell_state(file);
                self.tell_readers(file, None, &ToGuest::Saved { file, stamp });
                let is_read = |shared: &Shared| shared.kept || !shared.readers.is_empty();
                if !self.open.get(&file).is_some_and(is_read) {
                    self.open.remove(&file);
                }
            }
        }
    }

    fn search(&mut self, who: u32, id: u64, text: &str, options: Options) {
        let current = Arc::clone(self.searches.entry(who).or_default());
        current.store(id, Ordering::Relaxed);
        let Ok(Some(query)) = Query::new(text, options) else {
            let matches = Matches::default();
            return self.tell(who, ToGuest::Found { id, matches });
        };
        let unsaved = self.open.values().filter(|shared| shared.is_dirty());
        let unsaved = unsaved.map(|shared| (self.full(&shared.path), shared.text.clone()));
        self.search = Some(Search {
            who,
            id,
            root: self.root.clone(),
            query,
            unsaved: unsaved.collect(),
            allowed: Arc::clone(&self.allowed),
            current,
        });
    }

    /// Looks at the disk again, where git or another program may have changed something.
    fn refresh(&mut self) {
        self.stale = true;
        let clean = self.open.iter().filter(|(_, shared)| !shared.is_dirty());
        let clean: Vec<_> = clean.map(|(&file, _)| file).collect();
        for file in clean {
            self.reload(file);
        }
    }

    fn reload(&mut self, file: u32) {
        let Some(shared) = self.open.get(&file) else {
            return;
        };
        let full = self.full(&shared.path);
        let Ok(loaded) = file::load(&full) else {
            return;
        };
        if loaded.stamp.is_none() || (loaded.stamp == shared.stamp && !shared.is_dirty()) {
            return;
        }
        let Some(shared) = self.open.get_mut(&file) else {
            return;
        };
        shared.format = loaded.format;
        shared.stamp = loaded.stamp;
        let update = (shared.text != loaded.text).then(|| shared.replace(&loaded.text));
        shared.saved = (loaded.text, loaded.format);
        if let Some(update) = update {
            self.tell_readers(file, None, &ToGuest::Update { file, update });
        }
        self.tell_state(file);
        if let Some(stamp) = loaded.stamp {
            self.tell_readers(file, None, &ToGuest::Saved { file, stamp });
        }
    }

    /// A file, or a folder, has another name.
    fn moved(&mut self, from: &str, to: &str) {
        self.stale = true;
        let mut moved = Vec::new();
        for (&file, shared) in &mut self.open {
            let rest = shared.path.strip_prefix(from);
            let rest = rest.filter(|rest| rest.is_empty() || rest.starts_with('/'));
            if let Some(rest) = rest {
                shared.path = format!("{to}{rest}");
                moved.push((file, shared.path.clone()));
            }
        }
        for (file, path) in moved {
            self.tell_readers(file, None, &ToGuest::Moved { file, path });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const WRITE: Rights = Rights { write: true };

    fn room(rights: Rights) -> (tempfile::TempDir, Files) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (name, text) in [
            ("a.txt", "one\n"),
            (".env", "KEY=one\n"),
            (".env.example", "KEY=\n"),
            (".gitignore", "out\n"),
            ("out", "one\n"),
        ] {
            fs::write(root.join(name), text).unwrap();
        }
        let mut files = Files::new(root, rights);
        for who in [OWNER, 1, 2] {
            let name = String::new();
            files.handle(who, ToHost::Hello { name, color: 0 });
        }
        files.out.clear();
        (dir, files)
    }

    fn open(files: &mut Files, who: u32, path: &str) -> Result<(Opened, yrs::Doc), String> {
        let known = Known::Nothing;
        let path = path.to_owned();
        files.handle(who, ToHost::Open { path, known });
        let Some((to, ToGuest::Opened { result, .. })) = files.out.pop() else {
            panic!("no answer");
        };
        assert_eq!(to, who);
        let opened = result?;
        let doc = yrs::Doc::new();
        doc.get_or_insert_text(TEXT);
        let update = read_update(&opened.update).unwrap();
        doc.transact_mut().apply_update(update).unwrap();
        Ok((opened, doc))
    }

    fn typed(doc: &yrs::Doc, at: u32, text: &str) -> Vec<u8> {
        let content = doc.get_or_insert_text(TEXT);
        let mut change = doc.transact_mut();
        content.insert(&mut change, at, text);
        change.encode_update_v1()
    }

    #[test]
    fn guests_only_see_what_is_in_the_room() {
        let (dir, mut files) = room(WRITE);
        let names: Vec<_> = files.listing.entries.iter().map(|e| &*e.path).collect();
        assert_eq!(names, [".env.example", ".gitignore", "a.txt"]);
        let outside = tempfile::NamedTempFile::new().unwrap();
        for path in [
            ".env",
            "out",
            "../x",
            "/etc/passwd",
            "a.txt/",
            "",
            ".git/config",
        ] {
            assert!(open(&mut files, 1, path).is_err(), "{path}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
            files.listed(list(&files.root));
            assert!(files.allowed.contains("link"));
            assert!(open(&mut files, 1, "link").is_err());
        }
        drop(outside);
        for path in [
            "../x",
            ".GIT/hooks/x",
            "a/../../x",
            "c:x",
            "a\\x",
            ".env",
            "a.txt",
        ] {
            let create = path.to_owned();
            files.handle(1, ToHost::Create { path: create });
            let last = files.out.pop().unwrap().1;
            assert!(
                matches!(last, ToGuest::Opened { result: Err(_), .. }),
                "{path}"
            );
        }
        let path = "new/b.txt".to_owned();
        files.handle(1, ToHost::Create { path });
        assert!(dir.path().join("new/b.txt").exists());

        let (text, options) = ("one".to_owned(), Options::default());
        let id = 5;
        files.handle(1, ToHost::Search { id, text, options });
        let (to, found) = files.search.take().unwrap().run().unwrap();
        let ToGuest::Found { matches, .. } = found else {
            panic!("no matches");
        };
        assert_eq!((to, matches.matches.len()), (1, 1));
        assert_eq!(matches.matches[0].path, "a.txt");
    }

    #[test]
    fn changes_reach_the_others_and_the_disk() {
        let (dir, mut files) = room(WRITE);
        let (opened, one) = open(&mut files, 1, "a.txt").unwrap();
        let (_, two) = open(&mut files, 2, "a.txt").unwrap();
        let file = opened.file;
        files.out.clear();
        // Both at the same time.
        for (who, update) in [(1, typed(&one, 0, "x")), (2, typed(&two, 4, "y"))] {
            let verdict = files.handle(who, ToHost::Update { file, update });
            assert_eq!(verdict, Verdict::Fine);
        }
        for (who, message) in files.out.drain(..) {
            if let ToGuest::Update { update, .. } = message {
                let doc = if who == 1 { &one } else { &two };
                let update = read_update(&update).unwrap();
                doc.transact_mut().apply_update(update).unwrap();
            }
        }
        for doc in [&one, &two] {
            let text = doc.get_or_insert_text(TEXT);
            assert_eq!(text.get_string(&doc.transact()), "xone\ny");
        }
        files.handle(1, ToHost::Save { file, force: false });
        let path = dir.path().join("a.txt");
        assert_eq!(fs::read_to_string(&path).unwrap(), "xone\ny");

        // What changes on the disk comes in, unless there are changes here.
        fs::write(&path, "xone\nyz").unwrap();
        files.handle(OWNER, ToHost::Refresh);
        assert_eq!(files.open[&file].text, "xone\nyz");
        let update = typed(&one, 0, "w");
        files.handle(1, ToHost::Update { file, update });
        fs::write(&path, "other text").unwrap();
        files.out.clear();
        files.handle(1, ToHost::Save { file, force: true });
        let refused =
            |out: &[(u32, ToGuest)]| matches!(out, [(1, ToGuest::NotSaved { changed: true, .. })]);
        assert!(refused(&files.out), "{:?}", files.out);
        files.handle(OWNER, ToHost::Save { file, force: true });
        assert_eq!(fs::read_to_string(&path).unwrap(), "wxone\nyz");

        let update = typed(&one, 0, "v");
        files.handle(1, ToHost::Update { file, update });
        files.leave(1);
        files.handle(2, ToHost::Close { file });
        let left = files.left();
        assert_eq!((left.len(), &*left[0].text), (1, "vwxone\nyz"));
    }

    #[test]
    fn the_owner_brings_text_that_is_not_saved() {
        let (_dir, mut files) = room(WRITE);
        let doc = yrs::Doc::new();
        typed(&doc, 0, "mine");
        let state = doc.transact().encode_diff_v1(&StateVector::default());
        let path = "a.txt".to_owned();
        let known = Known::State(state.clone());
        files.handle(OWNER, ToHost::Open { path, known });
        let answer = files.out.pop().unwrap().1;
        assert!(
            matches!(answer, ToGuest::Opened { result: Ok(o), .. } if o.taken && o.dirty),
            "not taken"
        );
        let (opened, _) = open(&mut files, 1, "a.txt").unwrap();
        assert_eq!(files.open[&opened.file].text, "mine");
        // A guest can't do that.
        let path = ".gitignore".to_owned();
        let known = Known::State(state);
        files.handle(1, ToHost::Open { path, known });
        let gitignore = files.open.values().find(|own| own.path == ".gitignore");
        assert_eq!(gitignore.unwrap().text, "out\n");
    }

    #[test]
    fn guests_can_be_limited_to_reading() {
        let (dir, mut files) = room(Rights { write: false });
        let (opened, doc) = open(&mut files, 1, "a.txt").unwrap();
        let file = opened.file;
        let update = typed(&doc, 0, "x");
        files.handle(1, ToHost::Update { file, update });
        files.handle(1, ToHost::Create { path: "n".into() });
        files.handle(1, ToHost::Reload { file });
        assert_eq!(files.open[&file].text, "one\n");
        assert!(!dir.path().join("n").exists());
    }

    #[test]
    fn who_comes_back_finds_the_same_text() {
        let (_dir, mut files) = room(WRITE);
        let (opened, _) = open(&mut files, 1, "a.txt").unwrap();
        files.leave(1);
        // Somebody else closes it in the meantime.
        let (same, _) = open(&mut files, 2, "a.txt").unwrap();
        files.handle(2, ToHost::Close { file: same.file });
        let name = String::new();
        files.handle(3, ToHost::Hello { name, color: 0 });
        let (again, _) = open(&mut files, 3, "a.txt").unwrap();
        assert_eq!(opened.file, again.file);
        let colors: HashSet<_> = files.people.values().map(|person| person.color).collect();
        assert_eq!(colors.len(), 3);
    }

    #[test]
    fn damaged_messages_do_no_harm() {
        let (_dir, mut files) = room(WRITE);
        let (opened, doc) = open(&mut files, 1, "a.txt").unwrap();
        let file = opened.file;
        let good = typed(&doc, 2, "some text");
        let mut seed = 1_u64;
        for _ in 0..3000 {
            let mut update = good.clone();
            for _ in 0..3 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let at = (seed >> 33) as usize % update.len();
                update[at] = (seed >> 50) as u8;
            }
            if files.handle(1, ToHost::Update { file, update }) == Verdict::Broken {
                break;
            }
            files.out.clear();
        }
        let stranger = files.handle(9, ToHost::Refresh);
        assert_eq!(stranger, Verdict::Remove("no greeting"));
        assert_eq!(files.left().len(), 1);
    }
}
