//! Rooms in which several people work on the files of one of them, see [`kod_room`]. The owner keeps
//! the files. A guest has none of them on the disk, so their paths are in a folder that can't be.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use kod_core::command::Command;
use kod_core::file::{self, Format, Loaded, SaveError};
use kod_core::git::Status;
use kod_core::search::{Matches, Options};
use kod_core::workspace::Listing;
use kod_room::{
    Access, Account, Answer, CaretAt, Closed, Connection, Event, Invite, Known, Left, OWNER,
    Opened, Person, Question, Rights, ToGuest, ToHost,
};
use rune::{Color, El, ScrollSpec, TextEdit, TextHighlight, Tx, col, el, row, text};
use rune_kit::shell::PaneState;
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, IconButton, IconButtonVariant, Kit,
    SegmentedControl, TextInput,
};

use crate::accounts::{Accounts, Joining, Need, RoomInfo, SignIn, User, Way, Writers};
use crate::app::{App, Doc, DocId, Message, Place, Prompt};
use crate::copies::Copying;
use crate::guides::{PAD_X, PAD_Y};
use crate::invitations::{self, Friends, Invitation, Inviting};
use crate::picker::{PickerKind, Source};
use crate::shared::Shared;
use crate::view::TAB_BAR_HEIGHT;
use crate::viewer;

/// Where the files of a guest are. No real folder has this name.
const NOWHERE: &str = "\u{e000}room";
/// Those that people can choose from, by the names in the settings.
pub const COLORS: [(&str, &str, (u8, u8, u8)); kod_room::COLORS as usize] = [
    ("blue", "Blue", (0x4c, 0x8d, 0xf6)),
    ("orange", "Orange", (0xe8, 0x7d, 0x2f)),
    ("green", "Green", (0x35, 0xa8, 0x5a)),
    ("pink", "Pink", (0xe0, 0x56, 0x9b)),
    ("purple", "Purple", (0x9a, 0x6b, 0xf0)),
    ("teal", "Teal", (0x1f, 0xa5, 0xa8)),
];
/// Quitting waits no longer until the accounts have forgotten the room.
const GOODBYE: Duration = Duration::from_secs(3);
const NAME_HEIGHT: f32 = 16.0;
/// How often the owner's window looks whether somebody has changed who may enter on the web page.
pub const LOOK_EVERY: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 10_000 });
/// How long the others see where an agent has changed something.
const AGENT_STAYS: Duration = Duration::from_secs(20);

/// Somebody in the room, or one of their agents.
type Who = (u32, Option<String>);
type OnText = Box<dyn FnOnce(Result<String, String>)>;
type OnAnswer = Box<dyn FnOnce(&mut App, Answer)>;
type OnMatches = Box<dyn FnOnce(&Matches)>;

pub struct Online {
    /// The people, at the right side of the window.
    pub pane: PaneState,
    pub room: Option<Room>,
    /// Counts the rooms, so that what comes from an old one can be told.
    number: u64,
    /// What [`Prompt::JoinRoom`] is about.
    pub asked: Option<Invite>,
    /// Quit once the room is closed.
    quitting: bool,
    /// The person whose name the pointer is on, and the view.
    hovered: Option<(DocId, Who)>,
    /// Whom to let in, as it is typed.
    pub typed: TextEdit,
    password: TextEdit,
    /// The addresses with an account, and the names there.
    pub signed_in: Vec<(String, String)>,
    /// The browser is open to sign in.
    signing_in: bool,
    /// Somebody looks for invitations.
    pub watching: bool,
    pub invitations: Vec<Invitation>,
    /// By the addresses of the accounts.
    pub friends: BTreeMap<String, Friends>,
    /// The codes of this computer, by the addresses of the accounts.
    pub codes: BTreeMap<String, String>,
    /// What [`Prompt::InviteFriend`] is about.
    pub inviting: Option<Inviting>,
    /// Where [`Self::asked`] comes from, if it is no link.
    pub invited_by: Option<Invitation>,
}

pub struct Room {
    connection: Connection,
    pub owns: bool,
    invite: Invite,
    /// Set while there is a connection to the server.
    pub online: bool,
    /// Why there is none.
    why: String,
    /// The window's own number. `None` until the owner has answered.
    me: Option<u32>,
    pub writes: bool,
    /// What guests may do.
    pub rights: Rights,
    pub people: Vec<Person>,
    /// The files in the room, relative to the folder.
    files: HashSet<String>,
    /// For a guest, to show the tree again.
    listing: Listing,
    open: HashMap<u32, DocId>,
    /// The files that a guest waits for.
    opening: HashMap<String, Opening>,
    places: HashMap<Who, kod_room::Place>,
    /// Counts the changes of `places`.
    revision: u64,
    /// Where the others were told that the user is.
    told: Option<(DocId, u64, usize, usize)>,
    /// The person to go to once their file is open.
    wanted: Option<Who>,
    /// The agents of this window that the others see, in which file, and since when.
    agents: HashMap<String, (u32, Instant)>,
    /// What agents have asked the owner's side for.
    reads: HashMap<u64, OnText>,
    /// The same for what is not an open file.
    asked: HashMap<u64, OnAnswer>,
    search: Option<(u64, OnMatches)>,
    /// Whether language servers may run for guests, as the room was told.
    programs: bool,
    /// The same for git.
    git: bool,
    /// The address for commits that the owner was told.
    email: String,
    /// Whether guests may save a copy.
    pub copies: bool,
    pub copying: Option<Copying>,
    /// Whether the room sends files in pieces, which older ones don't.
    pub pieces: bool,
    /// The files to show that are on their way.
    pub loading: HashSet<PathBuf>,
    way: Arc<Way>,
    /// Who has which account of the server.
    accounts: Vec<(u32, Account)>,
    /// What the accounts know about the room, for its owner.
    info: Option<RoomInfo>,
    /// Counts what the accounts were asked, as only the last answer is right.
    infos: u64,
    /// Who may do something else than the other guests, by the ids of the accounts.
    writers: Writers,
    /// The friends who were invited to this room, by the ids of the accounts.
    pub invited: BTreeMap<String, User>,
}

struct Opening {
    place: Option<Place>,
    /// Not set for what only an agent needs.
    show: bool,
    /// The file is a new one.
    new: bool,
}

/// What a document has in a room.
pub struct Linked {
    /// `None` until the room has answered.
    file: Option<u32>,
    pub dirty: bool,
    /// What the room knows.
    format: Format,
    /// There are changes here that the room has not seen.
    unsent: bool,
    /// The text here does not count.
    stale: bool,
    /// That of [`Opened`].
    history: u64,
    /// The text when the connection broke.
    base: Option<String>,
    out: Rc<RefCell<Vec<Vec<u8>>>>,
    /// Whether the room can run a formatter for it.
    pub formatter: bool,
    /// The linters of the room that have failed, and why.
    pub failed: Vec<(String, String)>,
    /// What [`Doc::seen`] was made from.
    seen_at: (u64, u64),
}

impl Linked {
    fn new(shared: &Shared, format: Format, dirty: bool) -> Self {
        let out = Rc::default();
        shared.send_to(&out);
        Self {
            file: None,
            dirty,
            format,
            unsent: false,
            stale: false,
            history: 0,
            base: None,
            out,
            formatter: false,
            failed: Vec::new(),
            seen_at: (0, 0),
        }
    }

    /// Its number in the room, once that has answered.
    pub fn file(&self) -> Option<u32> {
        self.file
    }

    pub fn has_changes(&self) -> bool {
        !self.out.borrow().is_empty()
    }
}

/// Where somebody else is in a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub who: Who,
    pub anchor: usize,
    pub focus: usize,
}

/// Whether a file is only in a room and not on this computer.
pub fn is_remote(path: &Path) -> bool {
    path.starts_with(NOWHERE)
}

/// A path as the user should see it.
pub fn shown_path(path: &Path) -> String {
    let path = path.strip_prefix(NOWHERE).unwrap_or(path);
    path.display().to_string()
}

fn color_of(person: &Person) -> Color {
    let (_, _, (r, g, b)) = COLORS[usize::from(person.color) % COLORS.len()];
    Color::srgb_u8(r, g, b)
}

impl Default for Online {
    fn default() -> Self {
        Self {
            pane: PaneState::new(220.0).range(160.0, 480.0).collapsed(),
            room: None,
            number: 0,
            asked: None,
            quitting: false,
            hovered: None,
            typed: TextEdit::new(""),
            password: TextEdit::new("").secure(),
            signed_in: Vec::new(),
            signing_in: false,
            watching: false,
            invitations: Vec::new(),
            friends: BTreeMap::new(),
            codes: BTreeMap::new(),
            inviting: None,
            invited_by: None,
        }
    }
}

impl Online {
    #[cfg(test)]
    pub fn needs(&self) -> Option<Need> {
        self.room.as_ref()?.way.need()
    }

    #[cfg(test)]
    pub fn why(&self) -> &str {
        self.room.as_ref().map_or("", |room| &room.why)
    }

    #[cfg(test)]
    pub fn joining(&self) -> Option<Joining> {
        Some(self.room.as_ref()?.info.as_ref()?.access)
    }

    #[cfg(test)]
    pub fn account_names(&self) -> Vec<&str> {
        let accounts = self.room.iter().flat_map(|room| &room.accounts);
        accounts.map(|(_, account)| account.name.as_str()).collect()
    }

    pub fn connection(&self) -> Option<&Connection> {
        Some(&self.room.as_ref()?.connection)
    }
}

impl Room {
    fn person(&self, who: u32) -> Option<&Person> {
        self.people.iter().find(|person| person.id == who)
    }

    /// Whether what is done here reaches the files.
    fn is_connected(&self) -> bool {
        self.owns || (self.online && self.me.is_some())
    }

    pub fn invite(&self) -> &Invite {
        &self.invite
    }

    pub fn accounts_address(&self) -> Option<String> {
        self.way.address()
    }

    pub fn has_account(&self, id: &str) -> bool {
        self.accounts.iter().any(|(_, own)| own.id == id)
    }

    fn account(&self, who: u32) -> Option<&Account> {
        let mut accounts = self.accounts.iter();
        accounts.find(|(own, _)| *own == who).map(|(_, own)| own)
    }

    /// Whether a guest may write, as the owner knows it.
    fn lets_write(&self, who: u32) -> bool {
        let own = self.account(who).and_then(|own| self.writers.get(&own.id));
        own.copied().unwrap_or(self.rights.write)
    }

    fn name(&self, (who, agent): &Who) -> Option<String> {
        let person = &self.person(*who)?.name;
        Some(match agent {
            Some(agent) => format!("{person} / {agent}"),
            None => person.clone(),
        })
    }

    /// What was asked for does not come any more.
    fn forget_asked(&mut self) {
        self.agents.clear();
        self.reads.clear();
        self.asked.clear();
        self.search = None;
        self.copying = None;
        self.loading.clear();
    }

    pub fn files(&self) -> &HashSet<String> {
        &self.files
    }

    /// Whether there are more files than the room lists.
    pub fn has_more_files(&self) -> bool {
        self.listing.truncated
    }

    pub fn can_copy(&self) -> bool {
        !self.owns && self.is_ready() && self.copies && self.copying.is_none()
    }

    /// Whether there is a connection to the server, and for a guest, to the owner.
    fn is_ready(&self) -> bool {
        self.online && self.me.is_some()
    }

    fn state(&self) -> String {
        match self.people.len() {
            _ if !self.is_ready() => "Connecting…".into(),
            0 | 1 => "Only you are here".into(),
            count => format!("{count} people are here"),
        }
    }
}

impl App {
    pub fn is_guest(&self) -> bool {
        self.root.as_deref().is_some_and(is_remote)
    }

    /// The open folder, if it is on this computer.
    pub fn local_root(&self) -> Option<&PathBuf> {
        self.root.as_ref().filter(|root| !is_remote(root))
    }

    /// Whether the user may change a document.
    pub fn can_write(&self, doc: &Doc) -> bool {
        let room = self.online.room.as_ref();
        doc.linked.is_none() || room.is_none_or(|room| room.writes)
    }

    /// Whether changes would be lost if the document was closed. What is in a room stays there.
    pub fn would_lose(&self, doc: &Doc) -> bool {
        let connected = self.online.room.as_ref().is_some_and(Room::is_connected);
        doc.dirty && !(doc.linked.is_some() && connected)
    }

    /// The name that a file has in the room.
    pub fn name_in_room(&self, path: &Path) -> Option<String> {
        let inside = path.strip_prefix(self.root.as_ref()?).ok()?;
        let name = inside.to_str()?;
        Some(name.replace(std::path::MAIN_SEPARATOR, "/"))
    }

    pub fn path_in_room(&self, name: &str) -> Option<PathBuf> {
        let is_name = |part: Component| matches!(part, Component::Normal(_));
        let name = Path::new(name);
        name.components()
            .all(is_name)
            .then(|| Some(self.root.as_ref()?.iter().chain(name).collect()))?
    }

    /// Tells the part that owns the files something, if it runs here.
    pub fn tell_own_room(&self, message: ToHost) {
        if let Some(room) = self.online.room.as_ref().filter(|room| room.owns) {
            room.connection.send(message);
        }
    }

    /// Whether the panel with the people can be there.
    pub fn shows_people(&self) -> bool {
        self.config.settings.online || self.online.room.is_some()
    }

    pub fn can_run_room(&self, command: Command) -> bool {
        let room = self.online.room.as_ref();
        match command {
            Command::ToggleRoom => self.shows_people(),
            Command::CreateRoom => room.is_none() && self.local_root().is_some(),
            Command::JoinRoom => room.is_none(),
            Command::SaveCopy => room.is_some_and(Room::can_copy),
            _ => room.is_some(),
        }
    }

    pub fn run_room(&mut self, command: Command, tx: &mut Tx) {
        if !self.can_run_room(command) {
            self.notice = Some(match command {
                Command::ToggleRoom => "Turn on Online in the settings first".into(),
                Command::CreateRoom if self.root.is_none() => "Open a folder first".into(),
                Command::CreateRoom | Command::JoinRoom => "This window is in a room".into(),
                Command::SaveCopy => match &self.online.room {
                    None => "This window is not in a room".into(),
                    Some(room) if room.owns => "You have the files of this room already".into(),
                    Some(room) if room.copying.is_some() => "A copy is being saved already".into(),
                    Some(room) if !room.is_ready() => "There is no connection to the room".into(),
                    Some(_) => "The owner doesn't let guests save a copy".into(),
                },
                _ => "This window is not in a room".into(),
            });
            return;
        }
        match command {
            Command::ToggleRoom => self.online.pane.toggle(),
            Command::CreateRoom => self.prompt = Some(Prompt::CreateRoom),
            Command::JoinRoom => {
                self.open_picker_with(PickerKind::JoinRoom, Source::None, "", tx);
            }
            Command::CopyInvitation => {
                if let Some(link) = self.invitation() {
                    tx.copy(link);
                    self.notice =
                        Some("The invitation is copied. Whoever has it can come in".into());
                }
            }
            Command::SaveCopy => {
                let options = self.dialog("Save a Copy In");
                tx.open_folder(options, |app: &mut App, answer, _| match answer {
                    Ok(Some(parent)) => app.save_copy(parent),
                    Ok(None) => {}
                    Err(e) => app.notice = Some(format!("Could not show the file dialog: {e}")),
                });
            }
            Command::LeaveRoom => {
                if let Some(room) = &self.online.room {
                    room.connection.close();
                }
            }
            _ => {}
        }
    }

    /// The link to the room, for others.
    pub fn invitation(&self) -> Option<String> {
        Some(self.online.room.as_ref()?.invite.to_string())
    }

    /// Asks whether to go into a room.
    pub fn forget_asked_room(&mut self) {
        self.online.asked = None;
        self.online.invited_by = None;
    }

    pub fn ask_join(&mut self, link: &str) {
        self.online.invited_by = None;
        match Invite::parse(link) {
            _ if self.online.room.is_some() => {
                self.notice = Some("This window is in a room already".into());
            }
            Ok(invite) => {
                self.online.asked = Some(invite);
                self.prompt = Some(Prompt::JoinRoom);
            }
            Err(e) => self.notice = Some(e),
        }
    }

    fn hello(&self) -> ToHost {
        let settings = &self.config.settings;
        let own = settings.online_name.trim();
        let system = || env::var(if cfg!(windows) { "USERNAME" } else { "USER" });
        let name = match own.is_empty() {
            true => system().unwrap_or_default(),
            false => own.to_owned(),
        };
        let color = settings.online_color as u8;
        ToHost::Hello { name, color }
    }

    /// The answer to a question that says so also turns it on.
    fn turn_on(&mut self) {
        if !self.config.settings.online {
            self.change_setting("online", true);
            self.watch_invitations();
        }
    }

    fn on_event(&mut self) -> impl Fn(Event) + Clone + Send + 'static {
        self.online.number += 1;
        let number = self.online.number;
        let (sender, waker) = self.outside();
        move |event| {
            if sender.send(Message::Room { number, event }).is_ok()
                && let Some(wake) = &waker
            {
                wake();
            }
        }
    }

    pub fn create_room(&mut self, write: bool) {
        self.turn_on();
        let Some(root) = self.local_root().cloned() else {
            return;
        };
        let server = self.config.settings.online_server.clone();
        let agents = self.config.settings.room_agents;
        let rights = Rights { write, agents };
        let on_event = self.on_event();
        let way = Way::new(self.accounts(), &server);
        let (languages, access) = (self.languages.clone(), way.clone());
        let made = kod_room::host(root, rights, &server, languages, access, on_event);
        match made {
            Ok((connection, invite)) => {
                connection.send(self.hello());
                let writers = self.local_root().map(|root| way.writers(root));
                let writers = writers.unwrap_or_default();
                connection.send(ToHost::Writers(writers.clone()));
                self.enter((connection, way), invite, true, rights);
                if let Some(room) = &mut self.online.room {
                    room.writers = writers;
                }
                self.watch_info();
                self.set_copies(self.config.settings.room_copies);
            }
            Err(e) => self.notice = Some(format!("Could not create a room: {e}")),
        }
    }

    pub fn join_asked(&mut self) {
        let Some(invite) = self.online.asked.take() else {
            return;
        };
        self.took_invitation();
        self.turn_on();
        let way = Way::new(self.accounts(), &invite.server);
        let (hello, on_event) = (self.hello(), self.on_event());
        match kod_room::join(invite.clone(), hello, way.clone(), on_event) {
            Ok(connection) => {
                // Until the owner says more.
                let rights = Rights {
                    write: false,
                    agents: Access::Off,
                };
                self.enter((connection, way), invite, false, rights);
            }
            Err(e) => self.notice = Some(format!("Could not join the room: {e}")),
        }
    }

    fn enter(
        &mut self,
        (connection, way): (Connection, Arc<Way>),
        invite: Invite,
        owns: bool,
        rights: Rights,
    ) {
        self.online.typed = TextEdit::new("");
        self.online.password = TextEdit::new("").secure();
        self.online.pane.set_open(true);
        self.online.room = Some(Room {
            connection,
            owns,
            invite,
            online: false,
            why: "Connecting to the server".into(),
            me: None,
            writes: owns,
            rights,
            people: Vec::new(),
            files: HashSet::new(),
            listing: Listing::default(),
            open: HashMap::new(),
            opening: HashMap::new(),
            places: HashMap::new(),
            revision: 1,
            told: None,
            wanted: None,
            agents: HashMap::new(),
            reads: HashMap::new(),
            asked: HashMap::new(),
            search: None,
            programs: false,
            git: false,
            email: String::new(),
            copies: false,
            copying: None,
            pieces: false,
            loading: HashSet::new(),
            way,
            accounts: Vec::new(),
            info: None,
            infos: 0,
            writers: Writers::new(),
            invited: BTreeMap::new(),
        });
    }

    pub fn on_room(&mut self, number: u64, event: Event, tx: &mut Tx) {
        if number != self.online.number {
            return;
        }
        let Some(room) = &mut self.online.room else {
            return;
        };
        match event {
            Event::Online => {
                (room.online, room.why) = (true, String::new());
                if room.owns && room.way.address().is_some() {
                    self.load_info();
                }
            }
            Event::Offline(why) => {
                (room.online, room.why) = (false, why);
                room.forget_asked();
                self.notice.take_if(|own| own.starts_with(viewer::LOADING));
                if !room.owns {
                    // The owner greets again after the break, and the files are opened again.
                    room.me = None;
                    room.email.clear();
                    room.open.clear();
                    let mut saving = Vec::new();
                    for doc in &mut self.docs {
                        let is_saving = doc.is_saving();
                        if let Some(linked) = &mut doc.linked {
                            linked.file = None;
                            linked.formatter = false;
                            if linked.base.is_none() {
                                linked.base = Some(doc.edit.text.clone());
                            }
                            // The last changes may not have arrived.
                            linked.unsent |= linked.dirty;
                            saving.extend(is_saving.then_some(doc.id));
                        }
                    }
                    for id in saving {
                        self.save_failed(id);
                    }
                    self.forget_remote(|_| true);
                }
            }
            Event::Invite(invite) => {
                room.invite = invite;
                self.invite_again();
            }
            Event::Message(message) => self.room_says(message, tx),
            // This is for rooms without a window.
            Event::People(_) => {}
            Event::Closed(closed) => self.room_closed(closed, tx),
        }
    }

    fn room_says(&mut self, message: ToGuest, tx: &mut Tx) {
        let Some(room) = &mut self.online.room else {
            return;
        };
        let doc_of = |room: &Room, file: u32| room.open.get(&file).copied();
        match message {
            ToGuest::Welcome {
                you,
                project,
                rights,
            } => {
                room.me = Some(you);
                room.told = None;
                if room.owns {
                    return;
                }
                (room.writes, room.rights) = (rights.write, rights);
                // It becomes a part of paths, and comes from somebody else.
                let is_name = |char: &char| !char.is_control() && !r#"/\:"#.contains(*char);
                let name: String = project.chars().filter(is_name).collect();
                let name = match name.trim_matches(['.', ' ']) {
                    "" => "room",
                    name => name,
                };
                let root = Path::new(NOWHERE).join(name);
                if self.root.as_ref() != Some(&root) {
                    self.set_root(root);
                }
                self.open_again();
            }
            ToGuest::Rights(rights) => (room.writes, room.rights) = (rights.write, rights),
            ToGuest::Copies(on) => room.copies = on,
            ToGuest::Accounts(accounts) => room.accounts = accounts,
            ToGuest::Pieces => room.pieces = true,
            ToGuest::Refused { file } => {
                if let Some(id) = doc_of(room, file) {
                    self.notice = Some("The owner lets you only read now".into());
                    self.read_again(id);
                }
            }
            ToGuest::Servers(servers) => self.room_servers(servers, tx),
            ToGuest::Problems {
                server,
                file,
                items,
                text,
            } => self.remote_problems(server, file, &items, text),
            ToGuest::Answer {
                server,
                id,
                result,
                texts,
            } => self.remote_answer(server, id, result, texts, tx),
            ToGuest::Tools {
                file,
                formatter,
                linters,
            } => self.room_tools(file, formatter, linters),
            ToGuest::AskAgain { server } => self.remote_refresh(server, tx),
            ToGuest::Git(status) => {
                if let Some(root) = self.root.clone().filter(|_| !room.owns) {
                    let status = status.map(|status| Status {
                        top: root.clone(),
                        ..*status
                    });
                    self.git_status(root, status, tx);
                    self.refresh_git();
                }
            }
            ToGuest::Told { id, answer } => {
                if let Answer::Failed(e) = &answer {
                    self.notice = Some(format!("The room could not do this: {e}"));
                }
                if let Some(on_answer) = room.asked.remove(&id) {
                    on_answer(self, answer);
                }
            }
            ToGuest::Wrote { path, by } => {
                // Without trust, git is off, so nothing says when to forget it.
                let path = self.path_in_room(&path);
                if let Some(path) = path.filter(|path| self.is_trusted(path)) {
                    self.helped(path, by);
                    self.refresh_git();
                }
            }
            ToGuest::NotChanged(reason) => self.notice = Some(reason),
            ToGuest::Read { id, result } => {
                if let Some(answer) = room.reads.remove(&id) {
                    answer(result);
                }
            }
            ToGuest::People(people) => {
                room.places
                    .retain(|(who, _), _| people.iter().any(|person| person.id == *who));
                room.people = people;
                room.revision += 1;
            }
            ToGuest::Listing(listing) => self.room_listed(listing, tx),
            ToGuest::Opened { path, result } => self.room_opened(&path, result, tx),
            ToGuest::Update { file, update } => {
                let id = doc_of(room, file);
                if let Some(doc) = id.and_then(|id| self.doc_mut(id))
                    && !doc.receive(&update)
                {
                    self.read_again(doc_id(id));
                }
            }
            ToGuest::State {
                file,
                dirty,
                format,
            } => {
                let id = doc_of(room, file);
                if let Some(doc) = id.and_then(|id| self.doc_mut(id))
                    && let Some(linked) = &mut doc.linked
                {
                    linked.dirty = dirty;
                    linked.format = format;
                    doc.format = format;
                    doc.changed();
                }
            }
            ToGuest::Saved { file, stamp } => {
                let doc = doc_of(room, file).and_then(|id| self.doc(id));
                if let Some(doc) = doc
                    && let Some(path) = doc.path.clone()
                {
                    let project = doc.project.clone().unwrap_or_default();
                    let text = (doc.edit.text.clone(), doc.format);
                    self.saved(doc.id, path, project, text, Ok(stamp), tx);
                }
            }
            ToGuest::NotSaved {
                file,
                reason,
                changed,
            } => {
                let owns = room.owns;
                let doc = doc_of(room, file).and_then(|id| self.doc(id));
                if let Some(doc) = doc
                    && let Some(path) = doc.path.clone()
                {
                    let project = doc.project.clone().unwrap_or_default();
                    let error = match changed {
                        true if owns => SaveError::Changed,
                        true => SaveError::Io(std::io::Error::other(
                            "it has changed on the disk of the owner, who has to save it",
                        )),
                        false => SaveError::Io(std::io::Error::other(reason)),
                    };
                    let text = (String::new(), doc.format);
                    self.saved(doc.id, path, project, text, Err(error), tx);
                }
            }
            ToGuest::Caret { who, agent, place } => {
                let who = (who, agent);
                match place {
                    Some(place) => room.places.insert(who, place),
                    None => room.places.remove(&who),
                };
                room.revision += 1;
            }
            ToGuest::Found {
                id,
                for_agent: true,
                matches,
            } => {
                if let Some((_, answer)) = room.search.take_if(|(own, _)| *own == id) {
                    answer(&matches);
                }
            }
            ToGuest::Found { id, matches, .. } => self.searched(id, matches),
            ToGuest::Moved { file, path } => {
                let id = doc_of(room, file);
                if let Some(id) = id
                    && let Some(path) = self.path_in_room(&path)
                    && self
                        .doc(id)
                        .is_some_and(|doc| doc.path.as_ref() != Some(&path))
                {
                    self.set_path(id, path);
                }
            }
            // The connection keeps these for itself.
            ToGuest::Secret(_) | ToGuest::Ended(_) => {}
        }
    }

    fn room_listed(&mut self, listing: Listing, tx: &mut Tx) {
        let Some(room) = &mut self.online.room else {
            return;
        };
        let files = listing.entries.iter().filter(|entry| !entry.dir);
        room.files = files.map(|entry| entry.path.clone()).collect();
        if !room.owns
            && let Some(root) = self.root.clone()
        {
            room.listing = listing.clone();
            self.listed(root, listing, tx);
        }
    }

    /// Shows a guest the files again, without what was only in the tree.
    pub fn list_room(&self) {
        let guest = self.root.clone().filter(|root| is_remote(root));
        if let Some((root, room)) = guest.zip(self.online.room.as_ref()) {
            let listing = room.listing.clone();
            self.deliver()(Message::Listed { root, listing });
        }
    }

    /// Asks for the open files again after a break.
    fn open_again(&mut self) {
        let Some(room) = &self.online.room else {
            return;
        };
        for (name, opening) in &room.opening {
            let (path, known) = (name.clone(), Known::Nothing);
            // A new one may have been made before the break.
            room.connection
                .send(match opening.new && !room.files.contains(name) {
                    true => ToHost::Create { path },
                    false => ToHost::Open { path, known },
                });
        }
        for doc in self.docs.iter().filter(|doc| doc.linked.is_some()) {
            let name = doc.path.as_deref().and_then(|path| self.name_in_room(path));
            let shared = doc.shared.as_ref().zip(doc.linked.as_ref());
            if let Some((path, (shared, linked))) = name.zip(shared) {
                let known = Known::Vector {
                    history: linked.history,
                    vector: shared.vector(),
                };
                room.connection.send(ToHost::Open { path, known });
            }
        }
    }

    /// Takes the text of the room in place of the one here.
    fn read_again(&mut self, id: DocId) {
        let name = self.doc(id).and_then(|doc| doc.path.as_deref());
        let Some(path) = name.and_then(|path| self.name_in_room(path)) else {
            return;
        };
        if let Some(linked) = self.doc_mut(id).and_then(|doc| doc.linked.as_mut()) {
            (linked.file, linked.stale, linked.unsent) = (None, true, false);
            linked.out.borrow_mut().clear();
        }
        if let Some(room) = &mut self.online.room {
            room.open.retain(|_, own| *own != id);
            let known = Known::Nothing;
            room.connection.send(ToHost::Open { path, known });
        }
    }

    /// Opens a file as a guest.
    pub fn open_in_room(&mut self, path: PathBuf, place: Option<Place>) {
        let Some(name) = self.name_in_room(&path) else {
            return;
        };
        if self.docs.iter().any(|doc| doc.path.as_ref() == Some(&path)) {
            // It only gets shown, whatever the text is here.
            let empty = Loaded {
                text: String::new(),
                format: Format::default(),
                stamp: None,
            };
            self.deliver()(Message::Loaded {
                path,
                project: PathBuf::new(),
                place,
                result: Ok(empty),
            });
            return;
        }
        if let Some(room) = &mut self.online.room {
            let opening = Opening {
                place,
                show: true,
                new: false,
            };
            room.opening.insert(name.clone(), opening);
            let (path, known) = (name, Known::Nothing);
            room.connection.send(ToHost::Open { path, known });
        }
    }

    pub fn create_in_room(&mut self, path: &Path) {
        let name = self.name_in_room(path);
        if let Some((name, room)) = name.zip(self.online.room.as_mut()) {
            let opening = Opening {
                place: None,
                show: true,
                new: true,
            };
            room.opening.insert(name.clone(), opening);
            room.connection.send(ToHost::Create { path: name });
        }
    }

    /// Searches as a guest. Returns whether it is one.
    pub fn search_room(&self, id: u64, text: &str) -> bool {
        if !self.is_guest() {
            return false;
        }
        if let Some(room) = &self.online.room {
            let (text, options) = (text.to_owned(), self.find.options);
            room.connection.send(ToHost::Search {
                id,
                for_agent: false,
                text,
                options,
            });
        }
        true
    }

    /// Whether the owner lets agents of this guest use a tool.
    pub fn check_agent_rights(&self, tool: &str) -> Result<(), String> {
        let Some(room) = self.online.room.as_ref().filter(|room| !room.owns) else {
            return Ok(());
        };
        if room.me.is_none() {
            return Err("There is no connection to the room now, so try again later".into());
        }
        let writes = [
            "edit_file",
            "create_file",
            "save_files",
            "undo_edit",
            "rename_symbol",
        ]
        .contains(&tool);
        match room.rights.agents {
            Access::Off => Err("The owner of the room does not let agents of guests in".into()),
            Access::Read if writes => Err("Agents of guests can only read in this room".into()),
            Access::Write if writes && !room.writes => {
                Err("The owner of the room lets this person only read".into())
            }
            _ => Ok(()),
        }
    }

    /// What an agent has to know about the room.
    pub fn room_for_agent(&self) -> Option<String> {
        let room = self.online.room.as_ref()?;
        let owner = room
            .person(OWNER)
            .map(|person| format!(" of {}", person.name));
        let owner = owner.unwrap_or_default();
        let mut out = match room.owns {
            true => "The folder is in a room, where others work on it too.".to_owned(),
            false => {
                let folder = self.root.as_deref().and_then(Path::file_name);
                let folder = folder.unwrap_or_default().to_string_lossy();
                format!("This is a room with the folder {folder}{owner}, on another computer.")
            }
        };
        for person in room
            .people
            .iter()
            .filter(|person| Some(person.id) != room.me)
        {
            let place = room.places.get(&(person.id, None));
            let place = place.map_or(String::new(), |place| format!(", in {}", place.path));
            out += &format!("\n{} is here{place}.", person.name);
        }
        Some(out + "\n")
    }

    pub fn is_in_room(&self, path: &Path) -> bool {
        let name = self.name_in_room(path);
        let room = self.online.room.as_ref();
        name.is_some_and(|name| room.is_some_and(|room| room.files.contains(&name)))
    }

    /// Opens a file for an agent, behind the others. `new` makes it.
    pub fn open_for_agent_in_room(&mut self, path: &Path, new: bool) {
        let Some((name, room)) = self.name_in_room(path).zip(self.online.room.as_mut()) else {
            return;
        };
        // The user may wait for it already.
        if room.opening.contains_key(&name) {
            return;
        }
        let opening = Opening {
            place: None,
            show: false,
            new,
        };
        room.opening.insert(name.clone(), opening);
        let known = Known::Nothing;
        room.connection.send(match new {
            true => ToHost::Create { path: name },
            false => ToHost::Open { path: name, known },
        });
    }

    /// Asks for something about a file of the room. Without a connection, `on_answer` never runs.
    pub fn ask_room(
        &mut self,
        path: &Path,
        question: impl FnOnce(String) -> Question,
        on_answer: impl FnOnce(&mut App, Answer) + 'static,
    ) {
        let id = self.take_id();
        let name = self.name_in_room(path);
        let Some((name, room)) = name.zip(self.online.room.as_mut()) else {
            return;
        };
        if !room.is_ready() {
            return;
        }
        room.asked.insert(id, Box::new(on_answer));
        let question = question(name);
        room.connection.send(ToHost::Tell { id, question });
    }

    /// Asks for the text of a file that is not open.
    pub fn read_in_room(
        &mut self,
        path: &Path,
        answer: impl FnOnce(Result<String, String>) + 'static,
    ) -> Result<(), String> {
        let path = self
            .name_in_room(path)
            .ok_or("the file is not in the room")?;
        let id = self.take_id();
        let room = self.online.room.as_mut().ok_or("the room is closed")?;
        room.reads.insert(id, Box::new(answer));
        room.connection.send(ToHost::Read { id, path });
        Ok(())
    }

    /// Only one search of agents runs at a time.
    pub fn is_agent_searching(&self) -> bool {
        let room = self.online.room.as_ref();
        room.is_some_and(|room| room.search.is_some())
    }

    pub fn search_room_for_agent(
        &mut self,
        text: String,
        options: Options,
        answer: impl FnOnce(&Matches) + 'static,
    ) -> Result<(), String> {
        let id = self.take_id();
        let room = self.online.room.as_mut().ok_or("the room is closed")?;
        room.search = Some((id, Box::new(answer)));
        room.connection.send(ToHost::Search {
            id,
            for_agent: true,
            text,
            options,
        });
        Ok(())
    }

    /// Shows the others where an agent of this window has changed something.
    pub fn tell_agent(&mut self, id: DocId, agent: &str, range: Range<usize>) {
        // The place can be in text that they don't have yet.
        self.send_changes(id);
        let doc = self.docs.iter().find(|doc| doc.id == id);
        let shared = doc.and_then(|doc| Some((doc.linked.as_ref()?.file?, doc.shared.as_ref()?)));
        let (Some((file, shared)), Some(room)) = (shared, &mut self.online.room) else {
            return;
        };
        let places = shared.place(range.start).zip(shared.place(range.end));
        if let Some((anchor, focus)) = places {
            let caret = Some(CaretAt { anchor, focus });
            room.agents.insert(agent.to_owned(), (file, Instant::now()));
            let agent = Some(agent.to_owned());
            room.connection.send(ToHost::Caret { file, agent, caret });
            self.spawn_after(AGENT_STAYS, || Message::AgentsDue);
        }
    }

    /// Hides agents that have done nothing for a while.
    fn hide_agents(&mut self) {
        let Some(room) = &mut self.online.room else {
            return;
        };
        let connection = &room.connection;
        room.agents.retain(|agent, (file, since)| {
            let stays = since.elapsed() < AGENT_STAYS;
            if !stays {
                connection.send(ToHost::Caret {
                    file: *file,
                    agent: Some(agent.clone()),
                    caret: None,
                });
            }
            stays
        });
    }

    pub fn set_rights(&mut self, rights: Rights) {
        if let Some(room) = self.online.room.as_mut().filter(|room| room.owns) {
            room.rights = rights;
            room.connection.send(ToHost::Rights(rights));
        }
    }

    /// Lets one guest write or not, whatever the others may. Only accounts can be known again.
    fn set_writes(&mut self, who: u32, on: bool) {
        let Some(root) = self.local_root().cloned() else {
            return;
        };
        let Some(room) = self.online.room.as_mut().filter(|room| room.owns) else {
            return;
        };
        let Some(id) = room.account(who).map(|account| account.id.clone()) else {
            return;
        };
        let own = (on != room.rights.write).then_some(on);
        match own {
            Some(on) => drop(room.writers.insert(id.clone(), on)),
            None => drop(room.writers.remove(&id)),
        }
        room.connection.send(ToHost::Writers(room.writers.clone()));
        if let Err(e) = room.way.set_writer(&root, &id, own) {
            self.notice = Some(e);
        }
    }

    pub fn set_copies(&mut self, on: bool) {
        if let Some(room) = self.online.room.as_mut().filter(|room| room.owns) {
            room.copies = on;
            room.connection.send(ToHost::Copies(on));
        }
    }

    fn room_opened(&mut self, name: &str, result: Result<Opened, String>, tx: &mut Tx) {
        let Some(path) = self.path_in_room(name) else {
            return;
        };
        let Some(room) = &mut self.online.room else {
            return;
        };
        let (owns, opening) = (room.owns, room.opening.remove(name));
        let error = result.as_ref().err().map(String::as_str);
        let for_agent = self.agent_was_waiting(&path, error);
        let known = self
            .docs
            .iter()
            .find(|doc| doc.path.as_ref() == Some(&path));
        let mut id = known.filter(|doc| doc.linked.is_some()).map(|doc| doc.id);
        let opened = match result {
            Ok(opened) => opened,
            Err(e) => {
                self.glances.remove(&path);
                match id {
                    // It went away during a break.
                    Some(id) if !owns => self.keep_text(id),
                    // Such as a file that is too large. It stays out of the room.
                    Some(id) => {
                        if let Some(doc) = self.doc_mut(id) {
                            doc.linked = None;
                            doc.changed();
                        }
                    }
                    None => {}
                }
                if !for_agent || opening.is_some_and(|opening| opening.show) {
                    self.notice = Some(format!("Could not open {name} in the room: {e}"));
                }
                return;
            }
        };
        let file = opened.file;
        let is_new = id.is_none();
        if let (None, Some(opening)) = (id, opening) {
            let Some(shared) = Shared::from_room(&opened.update) else {
                self.notice = Some(format!("Could not read {name}"));
                return;
            };
            let loaded = Loaded {
                text: shared.text().to_owned(),
                format: opened.format,
                stamp: opened.stamp,
            };
            let project = self.root.clone().unwrap_or_default();
            if opening.show {
                self.loaded(path.clone(), project, opening.place, Ok(loaded), tx);
            } else {
                let id = self.add_doc(Some(path.clone()), Some(project), loaded);
                self.load_base(id);
                if self.active.is_none() {
                    self.select(id, tx);
                }
            }
            let mut docs = self.docs.iter_mut();
            if let Some(doc) = docs.find(|doc| doc.path.as_ref() == Some(&path)) {
                doc.linked = Some(Linked::new(&shared, opened.format, opened.dirty));
                doc.shared = Some(Box::new(shared));
                id = Some(doc.id);
            }
        }
        let Some(room) = &mut self.online.room else {
            return;
        };
        let docs = &mut self.docs;
        let Some(doc) = docs.iter_mut().find(|doc| Some(doc.id) == id) else {
            // The tab was closed in the meantime.
            room.connection.send(ToHost::Close { file });
            return;
        };
        let id = doc.id;
        let stale = doc.linked.as_ref().is_some_and(|linked| linked.stale);
        // The room was opened again in the meantime, and has read the file from the disk.
        let linked = doc.linked.as_mut().filter(|_| !owns && !is_new);
        let base = linked.and_then(|linked| {
            let base = linked.base.take();
            base.filter(|_| linked.history != opened.history)
        });
        let read = match () {
            () if stale => doc.adopt(&opened.update, None),
            () if base.is_some() => doc.adopt(&opened.update, base.as_deref()),
            // Somebody has opened the file before the owner.
            () if owns && !opened.taken => {
                let base = doc.saved_text().to_owned();
                doc.adopt(&opened.update, Some(&base))
            }
            () => opened.update.is_empty() || doc.receive(&opened.update),
        };
        if !read {
            self.notice = Some(format!("Could not read {name}"));
            return;
        }
        let mine = doc.stamp;
        doc.stamp = opened.stamp;
        if !opened.taken {
            doc.format = opened.format;
        }
        if let Some((linked, shared)) = doc.linked.as_mut().zip(doc.shared.as_ref()) {
            linked.file = Some(file);
            (linked.history, linked.base) = (opened.history, None);
            linked.format = opened.format;
            linked.dirty = opened.dirty;
            (linked.stale, linked.unsent) = (false, false);
            // All that the room does not have, also from before.
            let typed = std::mem::take(&mut *linked.out.borrow_mut());
            let same = typed.is_empty() && (is_new || opened.taken || stale);
            if !same && let Some(update) = shared.missing_in(&opened.vector) {
                room.connection.send(ToHost::Update { file, update });
            }
        }
        doc.changed();
        room.open.insert(file, id);
        room.told = None;
        if opened.taken && mine != opened.stamp {
            match opened.dirty {
                // The text here is older than the one on the disk.
                true if self.prompt.is_none() => self.prompt = Some(Prompt::Overwrite(id)),
                true => {}
                false => room.connection.send(ToHost::Reload { file }),
            }
        }
    }

    /// Turns a file of a room into a new one, which only the user has.
    fn keep_text(&mut self, id: DocId) {
        if let Some(doc) = self.doc_mut(id) {
            doc.unlink();
            (doc.path, doc.project, doc.stamp) = (None, None, None);
            doc.set_saved(String::new(), doc.format);
        }
    }

    fn room_closed(&mut self, closed: Closed, tx: &mut Tx) {
        let Some(room) = self.online.room.take() else {
            return;
        };
        self.online.hovered = None;
        self.agents_left_room();
        self.forget_remote(|_| true);
        if room.owns {
            if room.way.address().is_some() {
                // Such a room never opens again.
                let (way, (done, forgotten)) = (room.way.clone(), channel());
                std::thread::spawn(move || done.send(way.forget()));
                if self.online.quitting {
                    forgotten.recv_timeout(GOODBYE).ok();
                }
            }
            self.take_back(closed.left);
            self.helpers.keep_all();
        } else {
            let linked = self
                .docs
                .iter()
                .filter_map(|doc| Some((doc.id, doc.linked.as_ref()?)));
            let ids: Vec<_> = linked.map(|(id, linked)| (id, linked.unsent)).collect();
            let is_viewer =
                |doc: &&Doc| doc.linked.is_none() && doc.path.as_deref().is_some_and(is_remote);
            let viewers = self.docs.iter().filter(is_viewer);
            let viewers = viewers.map(|doc| (doc.id, false));
            let ids: Vec<_> = ids.into_iter().chain(viewers).collect();
            self.forget_room_pictures();
            for (id, unsent) in ids {
                match unsent {
                    true => self.keep_text(id),
                    false => self.remove(id, tx),
                }
            }
            if self.is_guest() {
                self.forget_root();
            }
        }
        if !closed.reason.is_empty() {
            self.notice = Some(closed.reason);
        }
        if std::mem::take(&mut self.online.quitting) && self.can_quit() {
            tx.quit();
        }
    }

    /// Gives the owner the files back, with what nobody has saved.
    fn take_back(&mut self, left: Vec<Left>) {
        for doc in &mut self.docs {
            doc.unlink();
        }
        for left in left {
            let Some(path) = self.path_in_room(&left.path) else {
                continue;
            };
            let known = self
                .docs
                .iter()
                .find(|doc| doc.path.as_ref() == Some(&path));
            let id = match known.map(|doc| doc.id) {
                Some(id) => id,
                None if (&left.text, left.format) == (&left.saved, left.saved_format) => continue,
                None => {
                    let loaded = Loaded {
                        text: left.saved.clone(),
                        format: left.saved_format,
                        stamp: left.stamp,
                    };
                    let project = self.root.clone();
                    let id = self.add_doc(Some(path), project, loaded);
                    self.load_base(id);
                    id
                }
            };
            if let Some(doc) = self.doc_mut(id) {
                (doc.stamp, doc.format) = (left.stamp, left.format);
                if doc.edit.text != left.text {
                    doc.set_text(&left.text, doc.edit.focus);
                }
                doc.set_saved(left.saved, left.saved_format);
            }
        }
    }

    /// Tells the room that a file or a folder has another name.
    pub fn tell_moved(&self, from: &Path, to: &Path) {
        let names = self.name_in_room(from).zip(self.name_in_room(to));
        if let Some((from, to)) = names {
            self.tell_own_room(ToHost::Moved { from, to });
        }
    }

    /// Closes the room before the window. Returns whether that has to be waited for.
    pub fn leave_to_quit(&mut self) -> bool {
        match &self.online.room {
            Some(room) if room.owns => {
                room.connection.close();
                self.online.quitting = true;
                true
            }
            _ => false,
        }
    }

    /// Saves a file that is in a room. `false` if it is not in one.
    pub fn save_in_room(&mut self, id: DocId, force: bool) -> bool {
        let file = match self.doc(id).map(|doc| &doc.linked) {
            Some(Some(linked)) => linked.file,
            _ => return false,
        };
        // What was typed has to be there before.
        self.send_changes(id);
        let Some(room) = &self.online.room else {
            return false;
        };
        let connection = file.filter(|_| room.is_connected());
        match connection {
            Some(file) if room.writes => room.connection.send(ToHost::Save { file, force }),
            Some(_) => {
                self.notice = Some("You can only read in this room".into());
                self.save_failed(id);
            }
            None => {
                self.notice = Some("There is no connection to the room now".into());
                self.save_failed(id);
            }
        }
        true
    }

    /// Takes the text on the disk again. `false` if the file is not in a room.
    pub fn reload_in_room(&self, id: DocId) -> bool {
        let Some(Some(linked)) = self.doc(id).map(|doc| &doc.linked) else {
            return false;
        };
        if let Some(file) = linked.file {
            self.tell_own_room(ToHost::Reload { file });
        }
        true
    }

    pub fn send_changes(&mut self, id: DocId) {
        let docs = &mut self.docs;
        let Some(doc) = docs.iter_mut().find(|doc| doc.id == id) else {
            return;
        };
        let (Some(room), Some(linked)) = (&self.online.room, &mut doc.linked) else {
            return;
        };
        let out = std::mem::take(&mut *linked.out.borrow_mut());
        let Some(file) = linked.file else {
            // Once the room has answered, it gets all that it does not have.
            linked.unsent |= !out.is_empty();
            return;
        };
        if !out.is_empty() && !room.writes {
            self.notice = Some("You can only read in this room".into());
            return self.read_again(id);
        }
        for update in out {
            room.connection.send(ToHost::Update { file, update });
        }
        if linked.format != doc.format {
            linked.format = doc.format;
            let format = doc.format;
            room.connection.send(ToHost::Format { file, format });
        }
    }

    /// Tells the room what has happened here, and finds where the others are.
    pub fn sync_room(&mut self, tx: &mut Tx) -> bool {
        let Some(room) = &self.online.room else {
            return false;
        };
        if !self.config.settings.online {
            room.connection.close();
        }
        if room.owns {
            let settings = &self.config.settings;
            let root = self.root.as_deref();
            let trusted = root.is_some_and(|root| self.is_trusted(root));
            let programs = settings.room_servers && trusted;
            if let Some(room) = &mut self.online.room
                && room.programs != programs
            {
                room.programs = programs;
                room.connection.send(ToHost::Programs(programs));
            }
            if let Some(room) = &mut self.online.room
                && room.git != trusted
            {
                room.git = trusted;
                room.connection.send(ToHost::Git(trusted));
            }
            self.link_files();
        } else if let Some(room) = &mut self.online.room
            && room.me.is_some()
            && room.email != self.config.settings.commit_email
        {
            room.email.clone_from(&self.config.settings.commit_email);
            room.connection.send(ToHost::Email(room.email.clone()));
        }
        for id in self.docs.iter().map(|doc| doc.id).collect::<Vec<_>>() {
            self.send_changes(id);
        }
        let Some(room) = &mut self.online.room else {
            return false;
        };
        let docs = &self.docs;
        room.open.retain(|&file, id| {
            let open = docs.iter().any(|doc| doc.id == *id);
            if !open {
                room.connection.send(ToHost::Close { file });
            }
            open
        });
        self.tell_caret();
        self.sync_pictures();
        self.hide_agents();
        let changed = self.find_people();
        self.go_to_wanted(tx);
        changed
    }

    /// Brings the open files of the owner into the room.
    fn link_files(&mut self) {
        let Some(room) = &self.online.room else {
            return;
        };
        let is_new = |doc: &&Doc| {
            doc.linked.is_none()
                && doc.viewer.is_none()
                && doc.stamp.is_some()
                && !doc.is_saving()
                && doc.edit.preedit().is_none()
        };
        let new = self.docs.iter().filter(is_new).filter_map(|doc| {
            let name = self.name_in_room(doc.path.as_deref()?)?;
            room.files.contains(&name).then_some((doc.id, name))
        });
        for (id, path) in new.collect::<Vec<_>>() {
            let docs = &mut self.docs;
            let (Some(doc), Some(room)) =
                (docs.iter_mut().find(|doc| doc.id == id), &self.online.room)
            else {
                continue;
            };
            let on_disk = doc.path.as_deref().and_then(file::stamp);
            let is_old = on_disk != doc.stamp;
            let state = doc.link();
            // If another program has changed the file, the room reads it, and what is not saved here
            // goes into that. Otherwise the next save would undo what the program did.
            let known = match is_old {
                true => Known::Nothing,
                false => Known::State(state),
            };
            room.connection.send(ToHost::Open { path, known });
        }
    }

    fn tell_caret(&mut self) {
        let doc = self
            .active
            .and_then(|id| self.docs.iter().find(|doc| doc.id == id));
        let Some(room) = &mut self.online.room else {
            return;
        };
        let Some((doc, linked)) = doc.and_then(|doc| Some((doc, doc.linked.as_ref()?))) else {
            // The last file is only left when nothing of the room is shown.
            if let Some((id, ..)) = room.told.take()
                && let Some((&file, _)) = room.open.iter().find(|(_, own)| **own == id)
            {
                room.connection.send(ToHost::Caret {
                    file,
                    agent: None,
                    caret: None,
                });
            }
            return;
        };
        let (anchor, focus) = (doc.edit.anchor, doc.edit.focus);
        let now = Some((doc.id, doc.edit.content_revision(), anchor, focus));
        if room.told == now {
            return;
        }
        if let (Some(file), Some(shared)) = (linked.file, &doc.shared)
            && let (Some(anchor), Some(focus)) = (shared.place(anchor), shared.place(focus))
        {
            room.told = now;
            let caret = Some(CaretAt { anchor, focus });
            let agent = None;
            room.connection.send(ToHost::Caret { file, agent, caret });
        }
    }

    /// Finds the places of the others in the open files. Returns whether something has changed.
    fn find_people(&mut self) -> bool {
        let Some(room) = &self.online.room else {
            return false;
        };
        let root = self.root.clone().unwrap_or_default();
        let mut changed = false;
        for doc in &mut self.docs {
            let (Some(linked), Some(shared)) = (&mut doc.linked, &doc.shared) else {
                continue;
            };
            let now = (doc.edit.content_revision(), room.revision);
            if linked.seen_at == now {
                continue;
            }
            linked.seen_at = now;
            let here = doc
                .path
                .as_deref()
                .and_then(|path| path.strip_prefix(&root).ok());
            let places = room.places.iter();
            let places = places.filter(|(who, place)| {
                Some(who.0) != room.me && Some(Path::new(&place.path)) == here
            });
            let mut seen: Vec<_> = places
                .filter_map(|(who, place)| {
                    Some(Seen {
                        who: who.clone(),
                        anchor: shared.at_place(&place.caret.anchor)?,
                        focus: shared.at_place(&place.caret.focus)?,
                    })
                })
                .collect();
            seen.sort_by(|a, b| a.who.cmp(&b.who));
            changed |= seen != doc.seen;
            doc.seen = seen;
        }
        changed
    }

    fn go_to_person(&mut self, who: Who) {
        let place = self
            .online
            .room
            .as_ref()
            .and_then(|room| room.places.get(&who));
        let Some(path) = place.and_then(|place| self.path_in_room(&place.path)) else {
            self.notice = Some("They have no file of the room open".into());
            return;
        };
        if let Some(room) = &mut self.online.room {
            room.wanted = Some(who);
        }
        self.open_file(path, None);
    }

    fn go_to_wanted(&mut self, tx: &mut Tx) {
        let Some(who) = self
            .online
            .room
            .as_ref()
            .and_then(|room| room.wanted.clone())
        else {
            return;
        };
        let seen = self.active_doc().and_then(|doc| {
            let seen = doc.seen.iter().find(|seen| seen.who == who)?;
            Some((doc.id, seen.focus))
        });
        if let (Some((id, at)), Some(room)) = (seen, &mut self.online.room) {
            room.wanted = None;
            self.show_bytes(id, at..at, tx);
        }
    }

    fn remove_person(&mut self, who: u32) {
        let Some(room) = &mut self.online.room else {
            return;
        };
        // The link changes, and they must not get the new one.
        let id = room.account(who).map(|account| account.id.clone());
        id.and_then(|id| room.invited.remove(&id));
        room.connection.remove(who);
        if let Some(account) = room.account(who).filter(|_| room.way.address().is_some()) {
            let id = account.id.clone();
            self.ask_accounts(move |way| way.block(&id, true));
        }
    }

    pub fn accounts(&self) -> Option<Accounts> {
        self.config.dir().map(Accounts::new)
    }

    pub fn load_accounts(&mut self) {
        let accounts = self.accounts();
        self.online.signed_in = accounts.map(|own| own.signed_in()).unwrap_or_default();
        let online = &mut self.online;
        let is_in = |address: &str| online.signed_in.iter().any(|(own, _)| own == address);
        online.invitations.retain(|one| is_in(one.address()));
        online.friends.retain(|address, _| is_in(address));
        online.codes.retain(|address, _| is_in(address));
    }

    /// Does something elsewhere, and then goes on here.
    pub fn work<T: Send + 'static>(
        &mut self,
        work: impl FnOnce() -> T + Send + 'static,
        go_on: impl FnOnce(&mut App, T, &mut Tx) + Send + 'static,
    ) {
        self.spawn(move || {
            let result = work();
            Message::Then(Box::new(move |app, tx| go_on(app, result, tx)))
        });
    }

    /// Changes what the accounts know about the room, and shows that.
    fn ask_accounts(&mut self, change: impl FnOnce(&Way) -> Result<(), String> + Send + 'static) {
        self.ask_info(change, false);
    }

    /// Looks again and again what the accounts know, as the owner can also change it on the web page.
    fn watch_info(&mut self) {
        let number = self.online.number;
        self.spawn_after(LOOK_EVERY, move || {
            Message::Then(Box::new(move |app, _| {
                if number != app.online.number {
                    return;
                }
                let Some(room) = &app.online.room else {
                    return;
                };
                if room.online && room.info.is_some() {
                    app.ask_info(|_| Ok(()), true);
                }
                app.watch_info();
            }))
        });
    }

    /// `quiet` is for what the user has not asked for.
    fn ask_info(
        &mut self,
        change: impl FnOnce(&Way) -> Result<(), String> + Send + 'static,
        quiet: bool,
    ) {
        let number = self.online.number;
        let Some(room) = &mut self.online.room else {
            return;
        };
        room.infos += 1;
        let (way, asked) = (room.way.clone(), room.infos);
        let work = move || {
            let changed = change(&way);
            (changed, way.info())
        };
        self.work(work, move |app, (changed, info), _| {
            if number != app.online.number {
                return;
            }
            let Some(room) = &mut app.online.room else {
                return;
            };
            let info = changed.and(info);
            match info {
                // Another question came after this one.
                Ok(_) if asked != room.infos => {}
                Ok(info) => {
                    // The server only learns this with a new ticket.
                    let is_open = |info: &RoomInfo| info.access == Joining::Anyone;
                    if room
                        .info
                        .as_ref()
                        .is_some_and(|old| is_open(old) != is_open(&info))
                    {
                        room.connection.connect_again();
                    }
                    room.info = Some(info);
                }
                Err(_) if quiet => {}
                Err(e) => app.notice = Some(e),
            }
        });
    }

    pub fn set_joining(&mut self, access: Joining) {
        self.ask_accounts(move |way| way.set_joining(access));
    }

    fn load_info(&mut self) {
        self.ask_accounts(|_| Ok(()));
    }

    /// Lets the user whose name was typed into the room.
    fn choose_typed(&mut self) {
        let name = self.online.typed.text.trim().to_owned();
        if !name.is_empty() {
            self.online.typed = TextEdit::new("");
            self.ask_accounts(move |way| way.choose(&name, true));
        }
    }

    fn use_typed_password(&mut self) {
        let password = self.online.password.text.trim().to_owned();
        let Some(room) = self.online.room.as_ref().filter(|_| !password.is_empty()) else {
            return;
        };
        match room.way.set_password(&password) {
            Ok(()) => room.connection.connect_again(),
            Err(e) => self.notice = Some(e),
        }
        self.online.password = TextEdit::new("").secure();
    }

    /// Opens the browser to sign in. `again` forgets the account that is there.
    fn sign_in(&mut self, address: String, again: bool) {
        let Some(accounts) = self.accounts() else {
            self.notice = Some("There is no folder to keep an account in".into());
            return;
        };
        if std::mem::replace(&mut self.online.signing_in, true) {
            return;
        }
        let own = accounts.clone();
        let start = move || {
            if again {
                own.sign_out(&address)?;
            }
            SignIn::start(&address)
        };
        self.work(start, move |app, started, tx| {
            let started = started.and_then(|sign_in| match tx.open_url(&sign_in.url) {
                Ok(_) => Ok(sign_in),
                Err(_) => Err("Could not open the browser".into()),
            });
            match started {
                Ok(sign_in) => app.work(
                    move || sign_in.finish(&accounts),
                    |app, done, _| app.has_signed_in(done.map(drop)),
                ),
                Err(e) => app.has_signed_in(Err(e)),
            }
        });
    }

    pub fn has_signed_in(&mut self, done: Result<(), String>) {
        self.online.signing_in = false;
        self.load_accounts();
        match done {
            Ok(()) => {
                self.watch_invitations();
                if let Some(room) = self.online.room.as_ref().filter(|room| !room.online) {
                    room.connection.connect_again();
                }
            }
            Err(e) => self.notice = Some(e),
        }
    }

    fn sign_out(&mut self, address: String) {
        if let Some(accounts) = self.accounts() {
            let work = move || accounts.sign_out(&address);
            self.work(work, |app, done, _| {
                app.load_accounts();
                app.notice = done.err();
            });
        }
    }
}

fn doc_id(id: Option<DocId>) -> DocId {
    id.unwrap_or_default()
}

impl Doc {
    /// Makes the text ready for a room. Returns it with its history.
    fn link(&mut self) -> Vec<u8> {
        let (format, dirty) = (self.format, self.dirty);
        let shared = self.shared_now();
        let state = shared.state();
        self.linked = Some(Linked::new(shared, format, dirty));
        state
    }

    fn unlink(&mut self) {
        if self.linked.take().is_some() {
            self.seen.clear();
            if let Some(shared) = &self.shared {
                shared.send_no_more();
            }
            self.saving_ended();
        }
    }

    /// Takes the text of the room, which has another history. What was changed here since the text was
    /// `base` goes into it.
    fn adopt(&mut self, update: &[u8], base: Option<&str>) -> bool {
        let Some(mut shared) = Shared::from_room(update) else {
            return false;
        };
        if let Some(linked) = &self.linked {
            shared.send_to(&linked.out);
        }
        let changed = base.filter(|base| *base != self.edit.text);
        if let Some(base) = changed {
            let Some(merged) = kod_room::merge(base, &self.edit.text, shared.text()) else {
                return false;
            };
            shared.type_all(&merged);
        }
        self.replace_shared(shared);
        true
    }
}

/// What the others have selected.
pub fn marks(app: &App, doc: &Doc) -> Vec<TextHighlight> {
    let Some(room) = &app.online.room else {
        return Vec::new();
    };
    let marks = doc.seen.iter().filter_map(|seen| {
        let range: Range<usize> = seen.anchor.min(seen.focus)..seen.anchor.max(seen.focus);
        let color = color_of(room.person(seen.who.0)?);
        (!range.is_empty()).then(|| TextHighlight::new(range, color.alpha(0.25)).radius(0.0))
    });
    marks.collect()
}

/// The carets of the others, with their names above them.
pub fn carets(app: &App, doc: &Doc, lines: &[usize], k: &Kit) -> Vec<El> {
    let Some(room) = &app.online.room else {
        return Vec::new();
    };
    let (style, view) = (app.config.style, doc.view);
    let carets = doc
        .seen
        .iter()
        .filter(|seen| lines.contains(&doc.line_at(seen.focus)));
    let carets = carets.filter_map(|seen| {
        let person = room.person(seen.who.0)?;
        let key = match &seen.who {
            (who, Some(agent)) => format!("person-{who}-{agent}"),
            (who, None) => format!("person-{who}"),
        };
        let [x, y] = doc.position(seen.focus, style)?;
        let (x, y) = (PAD_X + x, PAD_Y + y);
        let color = color_of(person);
        let own = (view, seen.who.clone());
        let clear = app.online.hovered.as_ref() == Some(&own);
        let name = text(room.name(&seen.who)?)
            .font(k.ty.small)
            .color(if clear {
                Color::WHITE
            } else {
                color.alpha(0.6)
            })
            .nowrap();
        let name = row()
            .key("name")
            .h(NAME_HEIGHT)
            .px(4.0)
            .center_y()
            .fill(color.alpha(if clear { 1.0 } else { 0.12 }))
            .child(name);
        // There is no space above the first line.
        let above = y >= NAME_HEIGHT;
        let (top, bar) = match above {
            true => (y - NAME_HEIGHT, NAME_HEIGHT),
            false => (y, 0.0),
        };
        let name = name.pin(
            Some(0.0),
            Some(if above { 0.0 } else { style.line_height }),
            None,
            None,
        );
        let bar = el()
            .pin(Some(0.0), Some(bar), None, None)
            .w(2.0)
            .h(style.line_height)
            .fill(color)
            .key("bar");
        let hover = move |app: &mut App, over: bool, _: &mut Tx| {
            if over {
                app.online.hovered = Some(own.clone());
            } else {
                app.online.hovered.take_if(|hovered| *hovered == own);
            }
        };
        Some(
            el().key(key)
                .pin(Some(x - 1.0), Some(top), None, None)
                .w(2.0)
                .h(style.line_height + NAME_HEIGHT)
                .child(bar.on_hover_change(hover.clone()))
                .child(name.on_hover_change(hover)),
        )
    });
    carets.collect()
}

fn mark(color: Color, size: f32) -> El {
    el().size(size, size).fill(color)
}

/// Shows in the title bar whether there is a connection. A click opens the panel.
pub fn button(app: &App, k: &Kit) -> Option<El> {
    if !app.shows_people() {
        return None;
    }
    let (color, label, help) = match &app.online.room {
        None if !app.online.invitations.is_empty() => {
            let count = app.online.invitations.len();
            let label = match count {
                1 => "1 invitation".to_owned(),
                _ => format!("{count} invitations"),
            };
            (k.c.info.icon, label, String::new())
        }
        None if app.friend_requests() > 0 => {
            let label = match app.friend_requests() {
                1 => "1 friend request".to_owned(),
                count => format!("{count} friend requests"),
            };
            (k.c.info.icon, label, String::new())
        }
        None => (k.c.text_faint, "Not in a room".to_owned(), String::new()),
        Some(room) if room.is_ready() => {
            let count = room.people.len().max(1);
            (k.c.success.fg, count.to_string(), room.state())
        }
        Some(room) => (k.c.warning.icon, "Connecting…".into(), room.why.clone()),
    };
    let help = match help.is_empty() {
        true => Command::ToggleRoom.title().to_owned(),
        false => format!("{help}\n{}", Command::ToggleRoom.title()),
    };
    let open = app.online.pane.is_open();
    Some(
        row()
            .key("online")
            .role("button")
            .label(Command::ToggleRoom.title())
            .help(help)
            .h(24.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .fill(if open {
                k.c.pressed
            } else {
                Color::TRANSPARENT
            })
            .hover(k.c.hover)
            .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::ToggleRoom, tx))
            .child(mark(color, 8.0))
            .child(text(label).font(k.ty.small).color(k.c.text_muted)),
    )
}

fn person_row(room: &Room, who: Who, k: &Kit) -> Option<El> {
    let person = room.person(who.0)?;
    let is_me = Some(who.0) == room.me && who.1.is_none();
    let is_agent = who.1.is_some();
    let (name, key) = match &who.1 {
        Some(agent) => (agent.clone(), format!("room-{}-{agent}", who.0)),
        None => (person.name.clone(), format!("room-{}", who.0)),
    };
    let role = match who.0 {
        _ if is_agent => "",
        _ if is_me => "you",
        OWNER => "owner",
        _ => "",
    };
    let account = room.account(who.0).filter(|_| !is_agent);
    let place = room.places.get(&who).map(|place| place.path.clone());
    let color = color_of(person).alpha(if is_agent { 0.5 } else { 1.0 });
    let small = |label: String| text(label).font(k.ty.small).truncate().min_w(0.0);
    let name = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(small(name).color(k.c.text_base))
        .children(account.map(|account| {
            // Everybody can choose any name, but not this one.
            small(format!("@{}", account.name))
                .color(k.c.text_muted)
                .help("The account, as the server says")
        }))
        .child(small(role.to_owned()).color(k.c.text_faint));
    let place = place.filter(|_| !is_me).map(|place| {
        let file = place.rsplit('/').next().unwrap_or_default().to_owned();
        small(file).color(k.c.text_faint).help(place)
    });
    let goes = place.is_some();
    let words = col().grow(1.0).min_w(0.0).child(name).children(place);
    let remove = (room.owns && !is_me && !is_agent).then(|| {
        let id = who.0;
        IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help(format!(
                "Remove {}. They can't come back with the link that they have",
                person.name
            ))
            .on_press(move |app: &mut App| app.remove_person(id))
            .build(k)
            .key(format!("room-remove-{id}"))
    });
    let writes = (room.owns && !is_me && account.is_some()).then(|| {
        let (id, on) = (who.0, room.lets_write(who.0));
        let help = match on {
            true => format!("{} can write. Click to let them only read", person.name),
            false => format!("{} can only read. Click to let them write", person.name),
        };
        Button::new(if on { "Writes" } else { "Reads" })
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help(help)
            .on_press(move |app: &mut App, _: &mut Tx| app.set_writes(id, !on))
            .build(k)
            .key(format!("room-writes-{id}"))
    });
    let line = row()
        .key(key)
        .w_full()
        .pl(if is_agent { 28.0 } else { 12.0 })
        .pr(6.0)
        .py(5.0)
        .gap(8.0)
        .center_y()
        .child(mark(color, 8.0))
        .child(words)
        .children(writes)
        .children(remove);
    Some(match goes {
        true => line
            .role("button")
            .hover(k.c.hover)
            .cursor(rune::Cursor::Pointer)
            .on_press(move |app: &mut App, _: &mut Tx| app.go_to_person(who.clone())),
        false => line,
    })
}

/// What the user has to do before there can be a connection.
fn need_part(app: &App, need: Need, k: &Kit) -> El {
    let small = |label: String| text(label).font(k.ty.small).color(k.c.text_muted).wrap();
    let part = col().key("room-need").w_full().px(12.0).py(8.0).gap(8.0);
    let sign_in = |label: &str, address: String, again: bool| {
        Button::new(if app.online.signing_in {
            "Waiting for the Browser"
        } else {
            label
        })
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Small)
        .disabled(app.online.signing_in)
        .on_press(move |app: &mut App, _: &mut Tx| app.sign_in(address.clone(), again))
        .build(k)
        .key("sign-in")
        .w_full()
    };
    match need {
        Need::Password { wrong } => {
            let note = match wrong {
                true => "The password is wrong.",
                false => "To open a room on this server, you need its password.",
            };
            part.child(small(note.into()))
                .child(
                    TextInput::new(&app.online.password)
                        .label("Password")
                        .placeholder("Password")
                        .width(None)
                        .on_edit(|app: &mut App| &mut app.online.password)
                        .on_submit(|app: &mut App, _| app.use_typed_password())
                        .build(k)
                        .key("room-password"),
                )
                .child(
                    Button::new("Open Room")
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Small)
                        .on_press(|app: &mut App, _: &mut Tx| app.use_typed_password())
                        .build(k)
                        .key("use-password")
                        .w_full(),
                )
        }
        Need::SignIn(address) => part
            .child(small(format!(
                "You need an account at {address}. You sign in there with your browser."
            )))
            .child(sign_in("Sign In", address, false)),
        Need::OtherAccount(address) => part
            .child(small(format!(
                "Your account at {address} may not come in. The owner can change that."
            )))
            .child(sign_in("Use Another Account", address, true)),
    }
}

/// A field for a username.
pub fn typed(app: &App, label: &'static str, enter: fn(&mut App), k: &Kit) -> El {
    TextInput::new(&app.online.typed)
        .label(label)
        .placeholder(label)
        .width(None)
        .on_edit(|app: &mut App| &mut app.online.typed)
        .on_submit(move |app: &mut App, _| enter(app))
        .build(k)
        .key("room-typed")
}

/// Who may join, for the owner of a room on a server with accounts.
fn joining_part(app: &App, info: &RoomInfo, k: &Kit) -> El {
    let small = |label: String| text(label).font(k.ty.small).color(k.c.text_faint).wrap();
    // The same words as on the web page of kod.cafe, as it is the same setting.
    let choices = [
        (Joining::Anyone, "Everybody with the link"),
        (Joining::Accounts, "Everybody with an account"),
        (Joining::Friends, "Your friends"),
        (Joining::Chosen, "Only people on the list"),
    ];
    let choices = choices
        .into_iter()
        .enumerate()
        .map(|(index, (access, name))| {
            let is_on = access == info.access;
            row()
                .key(format!("joining-{index}"))
                .role("radio")
                .label(name)
                .a11y_selected(is_on)
                .w_full()
                .h(24.0)
                .px(8.0)
                .center_y()
                .fill(if is_on { k.c.layer_04 } else { k.c.layer_02 })
                .hover(k.c.hover)
                .cursor(rune::Cursor::Pointer)
                .on_press(move |app: &mut App, _: &mut Tx| {
                    if !is_on {
                        app.set_joining(access);
                    }
                })
                .child(
                    text(name)
                        .font(k.ty.small)
                        .color(if is_on { k.c.text_base } else { k.c.text_muted })
                        .truncate()
                        .min_w(0.0),
                )
        });
    let control = col()
        .key("room-joining")
        .role("radiogroup")
        .label("Who may enter")
        .w_full()
        .children(choices);
    let row_of = |name: &str,
                  help: &str,
                  key: String,
                  undo: fn(&Way, &str) -> Result<(), String>,
                  id: String| {
        row()
            .key(key.clone())
            .w_full()
            .center_y()
            .child(
                text(name.to_owned())
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                IconButton::new(k.glyph.close)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help(help)
                    .on_press(move |app: &mut App| {
                        let id = id.clone();
                        app.ask_accounts(move |way| undo(way, &id));
                    })
                    .build(k)
                    .key(format!("{key}-undo")),
            )
    };
    let mut part = col()
        .key("room-accounts")
        .w_full()
        .gap(6.0)
        .child(small("Who may enter".into()))
        .child(control);
    if info.access == Joining::Chosen {
        for user in &info.people {
            let (name, key) = (&user.username, format!("chosen-{}", user.id));
            let undo = |way: &Way, name: &str| way.choose(name, false);
            part = part.child(row_of(
                name,
                "Don't let in any more",
                key,
                undo,
                name.clone(),
            ));
        }
        part = part.child(typed(app, "Username to let in", App::choose_typed, k));
    }
    if !info.blocked.is_empty() {
        part = part.child(small("Kept out".into()));
        for user in &info.blocked {
            let (name, key) = (&user.username, format!("blocked-{}", user.id));
            let undo = |way: &Way, id: &str| way.block(id, false);
            part = part.child(row_of(
                name,
                "Let in again, with the new link",
                key,
                undo,
                user.id.clone(),
            ));
        }
    }
    part
}

/// Who is in the room, and what they may do.
pub fn panel(app: &App, k: &Kit) -> El {
    let small = |label: String| text(label).font(k.ty.small).color(k.c.text_faint).wrap();
    let button = |command: Command, label: &str| {
        Button::new(label)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .disabled(!app.can_run_room(command))
            .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
            .build(k)
            .key(format!("panel-{}", command.id()))
            .w_full()
    };
    let title = text("Room").font(k.ty.small_medium).color(k.c.text_muted);
    let line = || el().fill(k.c.border_base).a11y_hidden();
    // As high as the tabs, so that the lines under both are one.
    let header = row()
        .key("people-header")
        .w_full()
        .h(TAB_BAR_HEIGHT)
        .px(12.0)
        .center_y()
        .child(title)
        .child(
            line()
                .key("people-line")
                .pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(1.0),
        );
    let page = col()
        .key("people")
        .w_full()
        .h_full()
        .fill(k.c.bg_deep)
        .child(header);
    let edge = line()
        .key("people-edge")
        .pin(Some(0.0), Some(0.0), None, Some(0.0))
        .w(1.0);
    let Some(room) = &app.online.room else {
        let about = "In a room, several people work on the same files.";
        let body = col()
            .key("people-start")
            .w_full()
            .padding(12.0)
            .gap(8.0)
            .children(invitations::received(app, k))
            .child(small(about.into()))
            .child(button(Command::CreateRoom, "Create Room"))
            .child(button(Command::JoinRoom, "Join Room"))
            .children(app.online.signed_in.iter().map(|(address, name)| {
                let own = address.clone();
                col()
                    .key(format!("account-{address}"))
                    .w_full()
                    .pt(8.0)
                    .gap(6.0)
                    .child(small(format!("You are {name} at {address}")))
                    .children(invitations::account_friends(app, address, k))
                    .children(app.online.codes.get(address).map(|code| {
                        small(format!("This computer has the code\n{code}")).help(
                            "Friends who invite you can compare this code, to be sure that only you get the invitation",
                        )
                    }))
                    .child(
                        Button::new("Sign Out")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |app: &mut App, _: &mut Tx| app.sign_out(own.clone()))
                            .build(k)
                            .key("sign-out")
                            .w_full(),
                    )
            }));
        return page.child(body).child(edge);
    };
    let mut state = col()
        .key("people-state")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .child(small(room.state()));
    if !room.is_ready() && !room.why.is_empty() {
        state = state.child(small(room.why.clone()).color(k.c.warning.fg));
    }
    if room.me.is_some() && !room.writes {
        state = state.child(small("You can only read here".into()));
    }
    let mut people = col().w_full();
    for person in &room.people {
        people = people.children(person_row(room, (person.id, None), k));
        let agents = room.places.keys().filter(|own| own.0 == person.id);
        let mut agents: Vec<_> = agents.filter(|own| own.1.is_some()).cloned().collect();
        agents.sort();
        people = people.children(
            agents
                .into_iter()
                .filter_map(|own| person_row(room, own, k)),
        );
    }
    people = people.children(invitations::friends(app, k));
    let people = col()
        .key("people-list")
        .w_full()
        .h_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(people);
    let mut foot = col().key("people-foot").w_full().padding(12.0).gap(8.0);
    if room.owns {
        let rights = room.rights;
        let write = !rights.write;
        let guests = Checkbox::new(rights.write)
            .label("Guests can write")
            .on_toggle(move |app: &mut App| app.set_rights(Rights { write, ..rights }))
            .build(k)
            .key("room-write");
        let choices = [Access::Write, Access::Read, Access::Off];
        let at = choices.iter().position(|choice| *choice == rights.agents);
        let agents = SegmentedControl::new(&["Write", "Read", "Off"], at);
        // Its own fill is the color of the panel.
        let agents = match at {
            Some(at) => agents.segment_active_fill(at, k.c.layer_04),
            None => agents,
        };
        let agents = agents
            .label("What agents of guests may do")
            .fit()
            .flat()
            .on_pick(move |app: &mut App, index, _| {
                let agents = choices[index];
                app.set_rights(Rights { agents, ..rights });
            })
            .build(k)
            .key("room-agents");
        let copies = room.copies;
        let copy = Checkbox::new(copies)
            .label("Guests can save a copy")
            .on_toggle(move |app: &mut App| app.set_copies(!copies))
            .build(k)
            .key("room-copies");
        foot = foot
            .children(room.info.as_ref().map(|info| joining_part(app, info, k)))
            .child(guests)
            .child(copy)
            .child(small("Agents of guests".into()))
            .child(agents);
    }
    let leave = if room.owns {
        "Close Room"
    } else {
        "Leave Room"
    };
    if let Some(copying) = &room.copying {
        let megabytes = copying.bytes as f64 / 1024.0 / 1024.0;
        let note = format!(
            "Saving a copy: {} of {} files, {megabytes:.1} MB",
            copying.done, copying.total
        );
        let stop = Button::new("Stop Copying")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(|app: &mut App, _: &mut Tx| app.stop_copy())
            .build(k)
            .key("stop-copying")
            .w_full();
        foot = foot.child(small(note).key("room-copying")).child(stop);
    }
    foot = foot
        .child(button(Command::CopyInvitation, "Copy Invitation"))
        .children(
            (!room.owns && room.copies && room.copying.is_none())
                .then(|| button(Command::SaveCopy, "Save a Copy")),
        )
        .child(button(Command::LeaveRoom, leave));
    let need = room.way.need().filter(|_| !room.online);
    page.child(state)
        .children(need.map(|need| need_part(app, need, k)))
        .child(
            col()
                .key("people-area")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(k.scroll_bar(people)),
        )
        .child(
            el().key("people-end")
                .w_full()
                .h(1.0)
                .fill(k.c.border_muted),
        )
        .child(foot)
        .child(edge)
}

/// Reads a place that somebody else has sent.
pub fn catch<T>(work: impl FnOnce() -> Option<T>) -> Option<T> {
    // The CRDT was not made for places that somebody has damaged on purpose.
    catch_unwind(AssertUnwindSafe(work)).ok().flatten()
}
