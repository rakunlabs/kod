//! The files of a room. Everybody in it, also the owner, changes the texts here, and only this part
//! writes them to the disk.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use kod_core::file::{self, Format, Loaded, MAX_BYTES, SaveError, Stamp};
use kod_core::git::CoAuthor;
use kod_core::git::people::is_email;
use kod_core::search::{Matches, Options, Query, search_folder};
use kod_core::workspace::{self, Entry, Listing};
use kod_core::{files, text};
use kod_lsp::{Encoding, TextEdit};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{GetString, ReadTxn, StateVector, Text, TextRef, Transact};

use crate::check::read_update;
use crate::message::{
    Access, CaretAt, Known, OWNER, Opened, Person, Place, Rights, ToGuest, ToHost,
};
use crate::{COLORS, TEXT};

/// Saves for nobody in particular. No person has this number.
const HOST: u32 = u32::MAX;
const SAVE_AFTER: Duration = Duration::from_secs(1);
const LOOK_EVERY: Duration = Duration::from_secs(2);
const LIST_EVERY: Duration = Duration::from_secs(10);
/// So long somebody who lost the connection finds the same text again.
const FORGET_AFTER: Duration = Duration::from_secs(10 * 60);
const MAX_NAME: usize = 40;
/// How many agents of a person can be seen.
const MAX_AGENTS: usize = 16;
/// Encoded places in a text are much shorter.
const MAX_CARET: usize = 64;

struct Shared {
    path: String,
    history: u64,
    doc: yrs::Doc,
    content: TextRef,
    /// What `doc` says.
    text: String,
    /// Counts the changes of `text`.
    revision: u64,
    format: Format,
    /// What is on the disk.
    saved: (String, Format),
    stamp: Option<Stamp>,
    readers: HashSet<u32>,
    /// Somebody who had it open lost the connection. They come back with changes to this text.
    kept: bool,
    /// The CRDT when it said the same as the disk. Only used [`Files::alone`].
    base: Vec<u8>,
    /// When to save it, if nobody else does.
    due: Option<Instant>,
    /// Since when nobody has it open.
    unread: Option<Instant>,
    /// The guests who have changed it since it was saved.
    writers: BTreeMap<u32, CoAuthor>,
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

/// A file that somebody has open.
pub struct OpenText<'a> {
    pub file: u32,
    pub path: &'a str,
    pub text: &'a str,
    pub revision: u64,
    pub readers: &'a HashSet<u32>,
    /// What is on the disk is another text.
    pub dirty: bool,
    pub stamp: Option<Stamp>,
}

impl OpenText<'_> {
    pub fn is_for_guests(&self) -> bool {
        self.readers.iter().any(|who| *who != OWNER)
    }
}

/// Runs elsewhere, as it takes long.
pub struct Search {
    who: u32,
    id: u64,
    for_agent: bool,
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
        let found = ToGuest::Found {
            id: self.id,
            for_agent: self.for_agent,
            matches,
        };
        (!old()).then_some((self.who, found))
    }
}

pub struct Files {
    root: PathBuf,
    rights: Rights,
    /// See [`ToHost::Writers`].
    writers: BTreeMap<String, bool>,
    /// The ids of the accounts, by the numbers of the guests.
    accounts: HashMap<u32, String>,
    /// Whether guests may save a copy.
    pub copies: bool,
    people: BTreeMap<u32, Person>,
    /// Of the guests who have said them.
    emails: HashMap<u32, String>,
    /// The files that guests have changed, as the owner was told.
    wrote: BTreeSet<(u32, String)>,
    listing: Listing,
    /// The files in `listing`.
    allowed: Arc<HashSet<String>>,
    open: BTreeMap<u32, Shared>,
    next: u32,
    /// Of people, and of their agents by name.
    carets: HashMap<(u32, Option<String>), (u32, CaretAt)>,
    /// The last search of each person, and of their agents.
    searches: HashMap<(u32, bool), Arc<AtomicU64>>,
    /// What to send, and to whom.
    pub out: Vec<(u32, ToGuest)>,
    pub search: Option<Search>,
    /// The files that were just saved.
    pub saved: Vec<u32>,
    /// The folder has to be listed again, with [`list`].
    pub stale: bool,
    /// There is no window of an owner. So files are saved by themselves, and what other programs
    /// change on the disk is merged.
    alone: bool,
    /// Whether somebody has come or gone.
    changed: bool,
    looked: Instant,
    listed: Instant,
}

/// A name from somebody else, fit to be shown.
pub fn clean(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = name.chars().filter(|char| !char.is_control());
    name.take(MAX_NAME).collect()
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

/// Whether guests may know about a file with this name, which may be gone.
pub fn is_visible(name: &str) -> bool {
    is_inside(name) && !is_secret(name)
}

impl Shared {
    fn is_dirty(&self) -> bool {
        self.text != self.saved.0 || self.format != self.saved.1
    }

    /// Puts another text in place of this one. Returns the change.
    fn replace(&mut self, new: &str) -> Vec<u8> {
        let update = replace(&self.doc, &self.content, &self.text, new);
        self.text = self.content.get_string(&self.doc.transact());
        self.revision += 1;
        update
    }
}

/// Puts two changes of the text `base` together, that were made apart.
pub fn merge(base: &str, one: &str, two: &str) -> Option<String> {
    let start = yrs::Doc::new();
    let content = start.get_or_insert_text(TEXT);
    content.insert(&mut start.transact_mut(), 0, base);
    let state = start.transact();
    let state = state.encode_state_as_update_v1(&StateVector::default());
    let [(doc, content, _), (.., other)] = [one, two].map(|text| {
        let doc = yrs::Doc::new();
        let content = doc.get_or_insert_text(TEXT);
        if let Some(state) = read_update(&state) {
            doc.transact_mut().apply_update(state).ok();
        }
        let update = replace(&doc, &content, base, text);
        (doc, content, update)
    });
    doc.transact_mut().apply_update(read_update(&other)?).ok()?;
    Some(content.get_string(&doc.transact()))
}

/// Turns the text `old` in a document into `new`. Returns the change.
fn replace(doc: &yrs::Doc, content: &TextRef, old: &str, new: &str) -> Vec<u8> {
    let mut change = doc.transact_mut();
    for (old, new) in text::small_edits(old, new).into_iter().rev() {
        let (at, len) = (old.start as u32, old.len() as u32);
        if len > 0 {
            content.remove_range(&mut change, at, len);
        }
        if !new.is_empty() {
            content.insert(&mut change, at, &new);
        }
    }
    change.encode_update_v1()
}

impl Files {
    pub fn new(root: PathBuf, rights: Rights, alone: bool) -> Self {
        let mut files = Self {
            root,
            rights,
            writers: BTreeMap::new(),
            accounts: HashMap::new(),
            copies: false,
            people: BTreeMap::new(),
            emails: HashMap::new(),
            wrote: BTreeSet::new(),
            listing: Listing::default(),
            allowed: Arc::default(),
            open: BTreeMap::new(),
            next: 1,
            carets: HashMap::new(),
            searches: HashMap::new(),
            out: Vec::new(),
            search: None,
            saved: Vec::new(),
            stale: false,
            alone,
            changed: false,
            looked: Instant::now(),
            listed: Instant::now(),
        };
        files.set_listing(list(&files.root));
        files
    }

    pub fn texts(&self) -> impl Iterator<Item = OpenText<'_>> {
        self.open.iter().map(|(&file, shared)| OpenText {
            file,
            path: &shared.path,
            text: &shared.text,
            revision: shared.revision,
            readers: &shared.readers,
            dirty: shared.is_dirty(),
            stamp: shared.stamp,
        })
    }

    pub fn guests(&self) -> impl Iterator<Item = u32> {
        self.people.keys().copied().filter(|who| *who != OWNER)
    }

    pub fn allowed(&self) -> &Arc<HashSet<String>> {
        &self.allowed
    }

    pub fn is_allowed(&self, name: &str) -> bool {
        self.allowed.contains(name)
    }

    pub fn can_write(&self, who: u32) -> bool {
        who == OWNER || self.rights_of(who).write
    }

    /// What somebody may do.
    fn rights_of(&self, who: u32) -> Rights {
        if who == OWNER {
            return Rights {
                write: true,
                agents: Access::Write,
            };
        }
        let own = self.accounts.get(&who).and_then(|id| self.writers.get(id));
        Rights {
            write: own.copied().unwrap_or(self.rights.write),
            ..self.rights
        }
    }

    /// Says whose account a guest has, before they greet.
    pub fn set_account(&mut self, who: u32, id: String) {
        self.accounts.insert(who, id);
    }

    fn tell_rights(&mut self) {
        for guest in self.guests().collect::<Vec<_>>() {
            self.tell(guest, ToGuest::Rights(self.rights_of(guest)));
        }
    }

    /// Changes a file, also one that nobody has open. That one is saved at once.
    pub fn edit(
        &mut self,
        name: &str,
        edits: &[TextEdit],
        encoding: Encoding,
    ) -> Result<(), String> {
        let edited = |text: &str| {
            let ranges = edits
                .iter()
                .map(|edit| (edit.range.to_bytes(text, encoding), &edit.text));
            let mut ranges: Vec<_> = ranges.collect();
            ranges.sort_by_key(|(range, _)| (range.start, range.end));
            let (mut out, mut done) = (String::with_capacity(text.len()), 0);
            for (range, new) in ranges {
                let before = text.get(done..range.start);
                out += before.ok_or(format!("the changes in {name} don't fit"))?;
                out += new;
                done = range.end;
            }
            Ok::<_, String>(out + &text[done..])
        };
        let open = self.number_of(name);
        if let Some((file, shared)) = open.and_then(|file| Some((file, self.open.get_mut(&file)?)))
        {
            let new = edited(&shared.text)?;
            let update = shared.replace(&new);
            shared.due = Some(Instant::now() + SAVE_AFTER);
            self.tell_readers(file, None, &ToGuest::Update { file, update });
            self.tell_state(file);
            return Ok(());
        }
        let loaded = self.load(name)?;
        let new = edited(&loaded.text)?;
        let saved = file::save(&self.full(name), &new, loaded.format, loaded.stamp, false);
        saved
            .map(drop)
            .map_err(|e| format!("Could not change {name}: {e}"))
    }

    /// What a file would be if it was saved now. `None` if it is the same as on the disk.
    pub fn unsaved(&self, name: &str) -> Option<Vec<u8>> {
        let shared = self.open.get(&self.number_of(name)?)?;
        let text = || file::encode(&shared.text, shared.format).into_bytes();
        shared.is_dirty().then(text)
    }

    pub fn full(&self, path: &str) -> PathBuf {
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

    /// Who is here, if that is not the same as before.
    pub fn people_changed(&mut self) -> Option<Vec<Person>> {
        let changed = std::mem::take(&mut self.changed) && self.alone;
        changed.then(|| self.people.values().cloned().collect())
    }

    pub fn is_here(&self, who: u32) -> bool {
        self.people.contains_key(&who)
    }

    pub fn leave(&mut self, who: u32) {
        self.accounts.remove(&who);
        if self.people.remove(&who).is_none() {
            return;
        }
        self.changed = true;
        self.emails.remove(&who);
        self.wrote.retain(|(own, _)| *own != who);
        self.searches.retain(|(own, _), _| *own != who);
        self.carets.retain(|(own, _), _| *own != who);
        let ids: Vec<_> = self.open.keys().copied().collect();
        for file in ids {
            if let Some(shared) = self.open.get_mut(&file) {
                shared.kept |= shared.readers.remove(&who);
                shared.unread = Some(Instant::now());
            }
        }
        self.tell_all(&ToGuest::People(self.people.values().cloned().collect()));
    }

    fn close(&mut self, who: u32, file: u32) {
        if let Some(shared) = self.open.get_mut(&file) {
            shared.readers.remove(&who);
            shared.unread = Some(Instant::now());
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
        // Without a window, the owner is not one of the people.
        let told = match message {
            ToHost::Copies(on) if who == OWNER => {
                self.copies = on;
                ToGuest::Copies(on)
            }
            ToHost::Rights(rights) if who == OWNER => {
                self.rights = rights;
                self.tell_rights();
                return Verdict::Fine;
            }
            ToHost::Writers(writers) if who == OWNER => {
                self.writers = writers;
                self.tell_rights();
                return Verdict::Fine;
            }
            message => return self.handle_of_person(who, message),
        };
        for guest in self.guests().collect::<Vec<_>>() {
            self.tell(guest, told.clone());
        }
        Verdict::Fine
    }

    fn handle_of_person(&mut self, who: u32, message: ToHost) -> Verdict {
        if !self.is_here(who) {
            return Verdict::Remove("no greeting");
        }
        let owns = who == OWNER;
        let writes = self.can_write(who);
        match message {
            ToHost::Hello { .. } => {}
            ToHost::Open { path, known } => {
                let result = self.open(who, &path, known);
                self.tell(who, ToGuest::Opened { path, result });
            }
            ToHost::Create { path } => {
                let result = match writes {
                    true => self.create(&path),
                    false => Err("You can only read here".into()),
                };
                let result = result.and_then(|()| self.open(who, &path, Known::Nothing));
                self.tell(who, ToGuest::Opened { path, result });
            }
            ToHost::Close { file } => {
                self.close(who, file);
                let carets = self.carets.iter();
                let own = carets.filter(|((own, _), (at, _))| *own == who && *at == file);
                let own: Vec<_> = own.map(|((_, agent), _)| agent.clone()).collect();
                for agent in own {
                    self.caret(who, agent, file, None);
                }
            }
            ToHost::Update { file, update } if writes => return self.update(who, file, &update),
            ToHost::Format { file, format } if writes => {
                if let Some(shared) = self.open.get_mut(&file) {
                    shared.format = format;
                    shared.due = Some(Instant::now() + SAVE_AFTER);
                    self.tell_state(file);
                }
            }
            ToHost::Caret { file, agent, caret } => {
                let seen = owns || self.rights.agents != Access::Off;
                if agent.is_none() || seen {
                    self.caret(who, agent.map(|name| clean(&name)), file, caret);
                }
            }
            ToHost::Save { file, force } if writes => self.save(who, file, force && owns),
            ToHost::Search {
                id,
                for_agent,
                text,
                options,
            } => self.search(who, id, for_agent, &text, options),
            ToHost::Read { id, path } => {
                let result = self.read(&path);
                self.tell(who, ToGuest::Read { id, result });
            }
            ToHost::Refresh if owns => {
                self.refresh();
            }
            ToHost::Email(email) if !owns => self.set_email(who, email),
            ToHost::Reload { file } if owns => self.reload(file),
            ToHost::Moved { from, to } if owns => self.moved(&from, &to),
            // It was on its way when the owner took the right to write back.
            ToHost::Update { file, .. } | ToHost::Format { file, .. } => {
                self.tell(who, ToGuest::Refused { file });
            }
            ToHost::Save { file, .. } => {
                let not_saved = ToGuest::NotSaved {
                    file,
                    reason: "You can only read here".into(),
                    changed: false,
                };
                self.tell(who, not_saved);
            }
            // A guest without the right to do it.
            _ => {}
        }
        Verdict::Fine
    }

    fn co_author(&self, who: u32) -> Option<CoAuthor> {
        let person = self.people.get(&who).filter(|_| who != OWNER)?;
        Some(CoAuthor {
            name: person.name.clone(),
            email: self.emails.get(&who).cloned().unwrap_or_default(),
        })
    }

    /// Tells the owner that a file on the disk has something that a guest has written.
    pub fn tell_wrote(&mut self, who: u32, path: String) {
        if let Some(by) = self.co_author(who) {
            self.wrote.insert((who, path.clone()));
            self.tell(OWNER, ToGuest::Wrote { path, by });
        }
    }

    fn set_email(&mut self, who: u32, email: String) {
        if !email.is_empty() && !is_email(&email) {
            return;
        }
        self.emails.insert(who, email);
        let Some(by) = self.co_author(who) else {
            return;
        };
        for shared in self.open.values_mut() {
            if let Some(own) = shared.writers.get_mut(&who) {
                *own = by.clone();
            }
        }
        // It also counts for what they have written before.
        let wrote = self.wrote.iter().filter(|(own, _)| *own == who);
        for path in wrote.map(|(_, path)| path.clone()).collect::<Vec<_>>() {
            self.tell_wrote(who, path);
        }
    }

    /// Tells the owner whose changes in a file count now.
    fn tell_writers(&mut self, file: u32) {
        let Some(shared) = self.open.get_mut(&file) else {
            return;
        };
        let path = shared.path.clone();
        for (who, by) in std::mem::take(&mut shared.writers) {
            // They may have left in the meantime.
            if self.people.contains_key(&who) {
                self.wrote.insert((who, path.clone()));
            }
            let path = path.clone();
            self.tell(OWNER, ToGuest::Wrote { path, by });
        }
    }

    fn enter(&mut self, who: u32, name: &str, color: u8) {
        let name = clean(name);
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
        self.changed = true;
        let project = self.root.file_name().unwrap_or(self.root.as_os_str());
        let project = project.to_string_lossy().into_owned();
        let rights = self.rights_of(who);
        self.tell(
            who,
            ToGuest::Welcome {
                you: who,
                project,
                rights,
            },
        );
        self.tell(who, ToGuest::Listing(self.listing.clone()));
        if who != OWNER {
            self.tell(who, ToGuest::Copies(self.copies));
            self.tell(who, ToGuest::Pieces);
        }
        self.tell_all(&ToGuest::People(self.people.values().cloned().collect()));
        let carets = self
            .carets
            .iter()
            .filter_map(|((who, agent), (file, caret))| {
                let path = self.open.get(file)?.path.clone();
                let caret = caret.clone();
                let place = Some(Place { path, caret });
                let (who, agent) = (*who, agent.clone());
                Some(ToGuest::Caret { who, agent, place })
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

    fn number_of(&self, path: &str) -> Option<u32> {
        let mut open = self.open.iter();
        open.find(|(_, shared)| shared.path == path)
            .map(|(&file, _)| file)
    }

    /// Where a file of the room is.
    pub fn place(&self, name: &str) -> Result<PathBuf, String> {
        if !self.allowed.contains(name) {
            return Err("The file is not in the room".into());
        }
        let full = self.full(name);
        self.check_place(&full).map(|()| full)
    }

    /// As [`Self::place`], also for a file that is gone.
    pub fn place_of_any(&self, name: &str) -> Result<PathBuf, String> {
        let full = self.full(name);
        if !is_visible(name) || full.symlink_metadata().is_ok() {
            return self.place(name);
        }
        self.check_place(&full).map(|()| full)
    }

    fn load(&self, path: &str) -> Result<Loaded, String> {
        file::load(&self.place(path)?).map_err(|e| e.to_string())
    }

    pub fn read(&self, path: &str) -> Result<String, String> {
        match self.number_of(path).and_then(|file| self.open.get(&file)) {
            Some(shared) => Ok(shared.text.clone()),
            None => Ok(self.load(path)?.text),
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
        let known_file = self.number_of(path);
        let mut taken = false;
        let file = match known_file {
            Some(file) => file,
            None => {
                let loaded = self.load(path)?;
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
                    history: getrandom::u64().map_err(|e| e.to_string())?,
                    doc,
                    content,
                    text,
                    revision: 0,
                    format: loaded.format,
                    saved: (loaded.text, loaded.format),
                    stamp: loaded.stamp,
                    readers: HashSet::new(),
                    kept: false,
                    base: Vec::new(),
                    due: None,
                    unread: None,
                    writers: BTreeMap::new(),
                };
                self.open.insert(file, shared);
                self.set_base(file);
                file
            }
        };
        let shared = self.open.get_mut(&file).ok_or("The file was closed")?;
        shared.readers.insert(who);
        let vector = match &known {
            Known::Vector { history, vector } if *history == shared.history => {
                StateVector::decode_v1(vector).unwrap_or_default()
            }
            _ => StateVector::default(),
        };
        let read = shared.doc.transact();
        Ok(Opened {
            file,
            history: shared.history,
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
        let by = self.co_author(who);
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
        let Ok(Some(text)) = applied else {
            return Verdict::Broken;
        };
        if let Some(by) = by.filter(|_| text != shared.text) {
            shared.writers.insert(who, by);
        }
        shared.text = text;
        shared.revision += 1;
        let is_dirty = shared.is_dirty();
        shared.due = is_dirty.then(|| Instant::now() + SAVE_AFTER);
        if !is_dirty {
            shared.writers.clear();
        }
        let update = update.to_vec();
        self.tell_readers(file, Some(who), &ToGuest::Update { file, update });
        if was_dirty != is_dirty {
            self.tell_state(file);
        }
        Verdict::Fine
    }

    fn caret(&mut self, who: u32, agent: Option<String>, file: u32, caret: Option<CaretAt>) {
        let key = (who, agent);
        let count = self.carets.keys().filter(|(own, _)| *own == who).count();
        if caret.is_some() && !self.carets.contains_key(&key) && count > MAX_AGENTS {
            return;
        }
        let path = self.open.get(&file).map(|shared| shared.path.clone());
        let is_short = |c: &CaretAt| c.anchor.len() <= MAX_CARET && c.focus.len() <= MAX_CARET;
        let place = caret.filter(is_short).zip(path);
        match &place {
            Some((caret, _)) => self.carets.insert(key.clone(), (file, caret.clone())),
            None => self.carets.remove(&key),
        };
        let place = place.map(|(caret, path)| Place { path, caret });
        for &other in self.people.keys().filter(|other| **other != who) {
            let (agent, place) = (key.1.clone(), place.clone());
            self.out.push((other, ToGuest::Caret { who, agent, place }));
        }
    }

    /// Remembers that the text is the same as on the disk.
    fn set_base(&mut self, file: u32) {
        if let Some(shared) = self.open.get_mut(&file).filter(|_| self.alone) {
            let read = shared.doc.transact();
            shared.base = read.encode_state_as_update_v1(&StateVector::default());
        }
    }

    /// Merges what another program has changed on the disk with what was changed here.
    fn merge_disk(&mut self, file: u32) -> Result<(), String> {
        let Some(shared) = self.open.get(&file) else {
            return Ok(());
        };
        let full = self.full(&shared.path);
        self.check_place(&full)?;
        let now = file::stamp(&full);
        if now == shared.stamp {
            return Ok(());
        }
        let Some(shared) = self.open.get_mut(&file) else {
            return Ok(());
        };
        if now.is_none() {
            // Somebody has deleted it. It only comes back if there are changes to save.
            shared.stamp = None;
            return Ok(());
        }
        let loaded = file::load(&full).map_err(|e| e.to_string())?;
        // As if somebody had made these changes when the text was last on the disk.
        let base = read_update(&shared.base).ok_or("the text could not be read")?;
        let doc = yrs::Doc::new();
        let content = doc.get_or_insert_text(TEXT);
        doc.transact_mut()
            .apply_update(base)
            .map_err(|e| e.to_string())?;
        let update = replace(&doc, &content, &shared.saved.0, &loaded.text);
        let change = read_update(&update).ok_or("the text could not be read")?;
        shared
            .doc
            .transact_mut()
            .apply_update(change)
            .map_err(|e| e.to_string())?;
        shared.text = shared.content.get_string(&shared.doc.transact());
        shared.revision += 1;
        shared.base = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        if shared.format == shared.saved.1 {
            shared.format = loaded.format;
        }
        shared.saved = (loaded.text, loaded.format);
        shared.stamp = loaded.stamp;
        self.tell_readers(file, None, &ToGuest::Update { file, update });
        self.tell_state(file);
        Ok(())
    }

    /// Saves what has rested for a moment, and looks for changes on the disk. For a room without an
    /// owner's window.
    pub fn look_after(&mut self) {
        if !self.alone {
            return;
        }
        let now = Instant::now();
        let due = self
            .open
            .iter()
            .filter(|(_, s)| s.due.is_some_and(|due| due <= now));
        let due: Vec<_> = due.map(|(&file, _)| file).collect();
        for file in due {
            self.save(HOST, file, false);
        }
        if now.duration_since(self.looked) >= LOOK_EVERY {
            self.looked = now;
            for file in self.open.keys().copied().collect::<Vec<_>>() {
                // What can't be read now is reported when it is saved.
                self.merge_disk(file).ok();
            }
            self.open.retain(|_, shared| {
                let is_old = shared
                    .unread
                    .is_some_and(|since| since.elapsed() >= FORGET_AFTER);
                !(is_old && shared.readers.is_empty() && !shared.is_dirty())
            });
        }
        if !self.people.is_empty() && now.duration_since(self.listed) >= LIST_EVERY {
            self.listed = now;
            self.stale = true;
        }
    }

    /// Saves everything before the end, if nobody else does.
    pub fn finish(&mut self) {
        if self.alone {
            for file in self.open.keys().copied().collect::<Vec<_>>() {
                if self.open.get(&file).is_some_and(Shared::is_dirty) {
                    self.save(HOST, file, false);
                }
            }
        } else {
            // The owner gets the files as they are, and saves them later.
            for file in self.open.keys().copied().collect::<Vec<_>>() {
                self.tell_writers(file);
            }
        }
    }

    fn save(&mut self, who: u32, file: u32, force: bool) {
        let merged = match self.alone {
            true => self.merge_disk(file),
            false => Ok(()),
        };
        let Some(shared) = self.open.get(&file) else {
            return;
        };
        let full = self.full(&shared.path);
        let checked = merged.and_then(|()| self.check_place(&full));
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
            Err(message) => {
                if let Some(shared) = self.open.get_mut(&file) {
                    // The next change tries again.
                    shared.due = None;
                }
                match who {
                    HOST => self.tell_readers(file, None, &message),
                    who => self.tell(who, message),
                }
            }
            Ok(stamp) => {
                if let Some(shared) = self.open.get_mut(&file) {
                    shared.saved = (shared.text.clone(), shared.format);
                    shared.stamp = Some(stamp);
                    shared.due = None;
                }
                self.tell_writers(file);
                self.saved.push(file);
                self.set_base(file);
                self.tell_state(file);
                self.tell_readers(file, None, &ToGuest::Saved { file, stamp });
                let is_read = |shared: &Shared| shared.kept || !shared.readers.is_empty();
                if !self.open.get(&file).is_some_and(is_read) {
                    self.open.remove(&file);
                }
            }
        }
    }

    fn search(&mut self, who: u32, id: u64, for_agent: bool, text: &str, options: Options) {
        let current = Arc::clone(self.searches.entry((who, for_agent)).or_default());
        current.store(id, Ordering::Relaxed);
        let Ok(Some(query)) = Query::new(text, options) else {
            let matches = Matches::default();
            let found = ToGuest::Found {
                id,
                for_agent,
                matches,
            };
            return self.tell(who, found);
        };
        let unsaved = self.open.values().filter(|shared| shared.is_dirty());
        let unsaved = unsaved.map(|shared| (self.full(&shared.path), shared.text.clone()));
        self.search = Some(Search {
            who,
            id,
            for_agent,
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
        shared.writers.clear();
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

    const WRITE: Rights = Rights {
        write: true,
        agents: Access::Write,
    };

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
        let mut files = Files::new(root, rights, false);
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
        let for_agent = false;
        let search = ToHost::Search {
            id,
            for_agent,
            text,
            options,
        };
        files.handle(1, search);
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

    /// What the owner was told about who has written something.
    fn told(files: &mut Files) -> Vec<[String; 3]> {
        let told = std::mem::take(&mut files.out).into_iter();
        let told = told.filter_map(|(to, message)| match message {
            ToGuest::Wrote { path, by } => {
                assert_eq!(to, OWNER);
                Some([path, by.name, by.email])
            }
            _ => None,
        });
        told.collect()
    }

    #[test]
    fn the_owner_knows_who_has_written_what_is_saved() {
        let (_dir, mut files) = room(WRITE);
        let own = |name: &str, email: &str| ["a.txt", name, email].map(str::to_owned);
        let (opened, first) = open(&mut files, 1, "a.txt").unwrap();
        let file = opened.file;
        let (_, second) = open(&mut files, 2, "a.txt").unwrap();
        let update = typed(&first, 0, "x");
        files.handle(1, ToHost::Update { file, update });
        assert!(told(&mut files).is_empty(), "it is not saved");
        files.handle(OWNER, ToHost::Save { file, force: false });
        assert_eq!(told(&mut files), [own("Guest 1", "")]);
        files.handle(OWNER, ToHost::Save { file, force: false });
        assert!(told(&mut files).is_empty());

        // An address counts for what was written before, and a wrong one doesn't.
        files.handle(1, ToHost::Email("a@b>\nKey: x".into()));
        assert!(told(&mut files).is_empty());
        files.handle(1, ToHost::Email("a@b.c".into()));
        assert_eq!(told(&mut files), [own("Guest 1", "a@b.c")]);

        // Also of somebody who has left before it was saved.
        let update = typed(&second, 0, "y");
        files.handle(2, ToHost::Update { file, update });
        files.leave(2);
        files.finish();
        assert_eq!(told(&mut files), [own("Guest 2", "")]);
    }

    #[test]
    fn only_the_owner_allows_copies() {
        let (_dir, mut files) = room(WRITE);
        files.handle(1, ToHost::Copies(true));
        assert!(!files.copies);
        // As in a room without a window.
        files.leave(OWNER);
        files.out.clear();
        assert_eq!(files.handle(OWNER, ToHost::Copies(true)), Verdict::Fine);
        let rights = Rights {
            write: false,
            agents: Access::Off,
        };
        files.handle(OWNER, ToHost::Rights(rights));
        assert_eq!(files.rights, rights);
        let told = |files: &Files, who: u32| {
            let mut out = files.out.iter();
            out.any(|(to, message)| *to == who && matches!(message, ToGuest::Copies(true)))
        };
        assert!(files.copies && told(&files, 1) && told(&files, 2));
        let name = String::new();
        files.handle(3, ToHost::Hello { name, color: 0 });
        assert!(told(&files, 3));
    }

    #[test]
    fn one_account_can_have_another_right() {
        let (_dir, mut files) = room(WRITE);
        for (who, id) in [(3, "bob"), (4, "eve")] {
            files.set_account(who, id.into());
            let name = id.into();
            files.handle(who, ToHost::Hello { name, color: 0 });
        }
        let can = |files: &Files| [1, 3, 4].map(|who| files.can_write(who));
        let only = |id: &str, on| ToHost::Writers(BTreeMap::from([(id.to_owned(), on)]));
        files.handle(3, only("eve", false));
        assert_eq!(can(&files), [true; 3], "only the owner decides");
        files.out.clear();
        files.handle(OWNER, only("bob", false));
        assert_eq!(can(&files), [true, false, true]);
        let told = |files: &Files, who: u32| {
            let mut out = files.out.iter().rev();
            out.find_map(|(to, message)| match message {
                ToGuest::Rights(own) | ToGuest::Welcome { rights: own, .. } if *to == who => {
                    Some(own.write)
                }
                _ => None,
            })
        };
        assert_eq!(
            (told(&files, 1), told(&files, 3)),
            (Some(true), Some(false))
        );

        // It also holds from the first moment after coming back, with another number.
        files.leave(3);
        files.set_account(5, "bob".into());
        let name = "Bob".into();
        files.handle(5, ToHost::Hello { name, color: 0 });
        assert_eq!((files.can_write(5), told(&files, 5)), (false, Some(false)));
        // Somebody else with the old number is not bob.
        let name = "Dan".into();
        files.handle(3, ToHost::Hello { name, color: 0 });
        assert!(files.can_write(3));

        let rights = Rights {
            write: false,
            ..WRITE
        };
        files.handle(OWNER, ToHost::Rights(rights));
        files.handle(OWNER, only("eve", true));
        assert_eq!(can(&files), [false, false, true]);
        assert_eq!(told(&files, 4), Some(true));
    }

    #[test]
    fn guests_can_be_limited_to_reading() {
        let (dir, mut files) = room(Rights {
            write: false,
            agents: Access::Read,
        });
        let (opened, doc) = open(&mut files, 1, "a.txt").unwrap();
        let file = opened.file;
        let update = typed(&doc, 0, "x");
        files.handle(1, ToHost::Update { file, update });
        files.handle(1, ToHost::Create { path: "n".into() });
        files.handle(1, ToHost::Reload { file });
        assert_eq!(files.open[&file].text, "one\n");
        assert!(!dir.path().join("n").exists());
        let refused = |(who, message): &(u32, ToGuest)| {
            *who == 1 && matches!(message, ToGuest::Refused { .. })
        };
        assert!(files.out.iter().any(refused));

        // Only the owner can change that.
        files.handle(1, ToHost::Rights(WRITE));
        assert!(!files.rights.write);
        files.handle(OWNER, ToHost::Rights(WRITE));
        let update = typed(&doc, 0, "y");
        files.handle(1, ToHost::Update { file, update });
        assert_eq!(
            files.open[&file].text, "one\n",
            "it builds on what was refused"
        );
        let (_, again) = open(&mut files, 1, "a.txt").unwrap();
        let update = typed(&again, 0, "z");
        files.handle(1, ToHost::Update { file, update });
        assert_eq!(files.open[&file].text, "zone\n");
    }

    #[test]
    fn agents_read_and_are_seen() {
        let (_dir, mut files) = room(WRITE);
        for (path, found) in [("a.txt", true), (".env", false), ("../x", false)] {
            let path = path.to_owned();
            files.handle(1, ToHost::Read { id: 1, path });
            let (_, answer) = files.out.pop().unwrap();
            assert!(matches!(answer, ToGuest::Read { result, .. } if result.is_ok() == found));
        }
        assert!(files.open.is_empty());
        let (opened, _) = open(&mut files, 1, "a.txt").unwrap();
        let file = opened.file;
        for number in 0..40 {
            let caret = Some(CaretAt {
                anchor: vec![0],
                focus: vec![0],
            });
            let agent = Some(format!("bot {number}"));
            files.handle(1, ToHost::Caret { file, agent, caret });
        }
        assert!(files.carets.len() <= MAX_AGENTS + 1);
        files.leave(1);
        assert!(files.carets.is_empty());
    }

    #[test]
    fn changes_made_apart_go_together() {
        let base = "one\ntwo\nthree\nfour\n";
        let merged = merge(base, "xone\ntwo\nthree\nfoury\n", "one\n2\nthree!\nfour\n");
        assert_eq!(merged.unwrap(), "xone\n2\nthree!\nfoury\n");
        assert_eq!(merge("a b\n", "xa b\n", "a by\n").unwrap(), "xa by\n");
        assert_eq!(merge("", "", "a").unwrap(), "a");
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
    fn a_room_without_an_owner_saves_and_merges() {
        let (dir, mut files) = room(WRITE);
        files.alone = true;
        let path = dir.path().join("a.txt");
        fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let (opened, doc) = open(&mut files, 1, "a.txt").unwrap();
        let file = opened.file;
        let update = typed(&doc, 0, "x");
        files.handle(1, ToHost::Update { file, update });
        files.look_after();
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntwo\nthree\n");
        // Another program changes the file before that is saved.
        fs::write(&path, "one\ntwo\n3\nfour\n").unwrap();
        files.open.get_mut(&file).unwrap().due = Some(Instant::now());
        files.look_after();
        assert_eq!(fs::read_to_string(&path).unwrap(), "xone\ntwo\n3\nfour\n");
        // Again, and without changes here.
        fs::write(&path, "xone\n2\n3\nfour\n").unwrap();
        files.merge_disk(file).unwrap();
        assert_eq!(files.open[&file].text, "xone\n2\n3\nfour\n");
        assert!(!files.open[&file].is_dirty());
        for (_, message) in files.out.drain(..) {
            if let ToGuest::Update { update, .. } = message {
                let update = read_update(&update).unwrap();
                doc.transact_mut().apply_update(update).unwrap();
            }
        }
        let text = doc.get_or_insert_text(TEXT).get_string(&doc.transact());
        assert_eq!(text, files.open[&file].text);

        let update = typed(&doc, 0, "y");
        files.handle(1, ToHost::Update { file, update });
        files.leave(1);
        files.finish();
        assert_eq!(fs::read_to_string(&path).unwrap(), "yxone\n2\n3\nfour\n");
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
