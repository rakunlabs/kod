//! What the owner's side and those in the room tell each other. A change here needs another version
//! in [`crate::crypt`].

use std::collections::BTreeMap;

use kod_core::file::{Format, Stamp};
use kod_core::git::{At, CoAuthor, Commit, Status};
use kod_core::lint::Problem;
use kod_core::search::{Matches, Options};
use kod_core::workspace::Listing;
use kod_lsp::{Capabilities, Encoding, Failure, RequestId, TextEdit};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// The number of the owner among the people. Guests count from 1.
pub const OWNER: u32 = 0;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Person {
    pub id: u32,
    pub name: String,
    /// An index in the colors that windows have for people.
    pub color: u8,
}

/// What the agents of guests may do. Their windows see to it, as the owner can't tell who has typed
/// something.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    #[default]
    Write,
    Read,
    Off,
}

/// Who somebody is for the accounts of the server. Others can't choose it, but the server has to be
/// believed.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Account {
    pub id: String,
    pub name: String,
}

/// What guests may do.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Rights {
    pub write: bool,
    pub agents: Access,
}

/// Tells texts apart without sending them.
pub type Digest = [u8; 8];

pub fn digest(text: impl AsRef<[u8]>) -> Digest {
    let hash = <Sha256 as sha2::Digest>::digest(text);
    std::array::from_fn(|at| hash[at])
}

/// A language server that runs where the files are.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct RoomServer {
    pub id: u32,
    pub name: String,
    pub state: ServerState,
    /// The open files that it knows.
    pub files: Vec<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum ServerState {
    Starting,
    Ready(Capabilities),
    Stopped(String),
}

/// What somebody already has of a file that they open.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum Known {
    Nothing,
    /// What the text is made of, as the CRDT counts it. For coming back after a break. `history` is
    /// that of [`Opened`].
    Vector {
        history: u64,
        vector: Vec<u8>,
    },
    /// The whole text with its history. Only the owner can bring one.
    State(Vec<u8>),
}

/// Places in the text that stay where they are when it changes, from the CRDT.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CaretAt {
    pub anchor: Vec<u8>,
    pub focus: Vec<u8>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Place {
    pub path: String,
    pub caret: CaretAt,
}

/// Files have the names that they have in the room.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum Question {
    /// The staged or committed text.
    Base(String),
    History(String),
    Compare {
        path: String,
        start: StartAt,
        with_current: bool,
    },
    /// A file that is not text, such as an image. Newer guests ask for [`Self::Piece`].
    Bytes(String),
    /// A piece of a file for a copy of the folder, with what is not saved yet. The whole file at once
    /// would hold up what others type.
    Copy {
        path: String,
        from: u64,
        length: u32,
    },
    /// A piece of a file on the disk, to show it. The answer is [`Answer::Copied`].
    Piece {
        path: String,
        from: u64,
        length: u32,
    },
    /// The text as a formatter writes it, which is a program where the files are. `text` is what the
    /// guest sees.
    Format {
        path: String,
        text: Digest,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum StartAt {
    Newest,
    Unstaged,
    Staged,
    /// By its id.
    Commit(String),
}

/// What a linter has said about a file.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Linted {
    pub name: String,
    /// Why it has failed otherwise.
    pub result: Result<Vec<Problem>, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Copied {
    pub bytes: Vec<u8>,
    /// Of the whole file.
    pub size: u64,
    /// Pieces only belong together if this is the same.
    pub version: Digest,
    pub executable: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum Answer {
    Failed(String),
    Base(Option<String>),
    History(Vec<Commit>),
    Compared {
        at: At,
        history: Vec<Commit>,
        texts: [String; 2],
    },
    Bytes(Vec<u8>),
    Copied(Result<Copied, String>),
    /// `None` if the formatter is not installed.
    Formatted(Result<Option<String>, String>),
}

/// Paths are relative to the folder, separated by `/`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum ToHost {
    /// Comes first.
    Hello {
        name: String,
        color: u8,
    },
    Open {
        path: String,
        known: Known,
    },
    /// Makes a new file, and opens it.
    Create {
        path: String,
    },
    Close {
        file: u32,
    },
    Update {
        file: u32,
        update: Vec<u8>,
    },
    Format {
        file: u32,
        format: Format,
    },
    /// `agent` is the name of one that the person has brought.
    Caret {
        file: u32,
        agent: Option<String>,
        caret: Option<CaretAt>,
    },
    /// `force` is for the owner, when the file has changed on the disk.
    Save {
        file: u32,
        force: bool,
    },
    /// Ends the search before it, but only one of the same kind.
    Search {
        id: u64,
        for_agent: bool,
        text: String,
        options: Options,
    },
    /// Asks for the text of a file without opening it.
    Read {
        id: u64,
        path: String,
    },
    /// Asks a language server something. `params` is JSON, in which files have the names of
    /// [`kod_lsp::Paths::Room`]. `text` is what the guest sees.
    Ask {
        server: u32,
        id: RequestId,
        file: u32,
        method: String,
        params: String,
        text: Digest,
    },
    Cancel {
        server: u32,
        id: RequestId,
    },
    /// Makes changes that a server has offered, in files that the guest doesn't have open.
    Change {
        encoding: Encoding,
        files: Vec<(String, Vec<TextEdit>)>,
    },
    /// Only from the owner: whether language servers may run for guests.
    Programs(bool),
    /// Only from the owner.
    Rights(Rights),
    /// Only from the owner: the files on the disk may have changed.
    Refresh,
    /// Only from the owner: takes what is on the disk.
    Reload {
        file: u32,
    },
    /// Only from the owner.
    Moved {
        from: String,
        to: String,
    },
    /// Only from the owner: whether git may run for guests.
    Git(bool),
    /// Asks for what is not in the open files.
    Tell {
        id: u64,
        question: Question,
    },
    /// Where the person can be named in commits. Only the owner's window gets to know it.
    Email(String),
    /// Only from the owner: whether guests may save a copy of the folder.
    Copies(bool),
    /// Only from the owner: the accounts for which another thing holds than [`Rights::write`], by
    /// their ids, and whether they may write. Takes the place of the ones before.
    Writers(BTreeMap<String, bool>),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Opened {
    pub file: u32,
    /// Tells apart the times that the text was read from the disk. Texts with another one can't be
    /// merged by the CRDT, as it would take all of the text for something new.
    pub history: u64,
    /// What is missing in what was known.
    pub update: Vec<u8>,
    /// What the room has, so that the other side can send what is missing here.
    pub vector: Vec<u8>,
    pub format: Format,
    pub dirty: bool,
    pub stamp: Option<Stamp>,
    /// The [`Known::State`] was taken.
    pub taken: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum ToGuest {
    /// The answer to [`ToHost::Hello`].
    Welcome {
        you: u32,
        project: String,
        rights: Rights,
    },
    Rights(Rights),
    People(Vec<Person>),
    Listing(Listing),
    Opened {
        path: String,
        result: Result<Opened, String>,
    },
    Update {
        file: u32,
        update: Vec<u8>,
    },
    /// A change was not taken, so the text is another one there.
    Refused {
        file: u32,
    },
    /// Whether it has changes that are not on the disk.
    State {
        file: u32,
        dirty: bool,
        format: Format,
    },
    Saved {
        file: u32,
        stamp: Stamp,
    },
    /// `changed` is set if the file on the disk is not the one that was opened.
    NotSaved {
        file: u32,
        reason: String,
        changed: bool,
    },
    Caret {
        who: u32,
        agent: Option<String>,
        place: Option<Place>,
    },
    Found {
        id: u64,
        for_agent: bool,
        matches: Matches,
    },
    /// All that run now.
    Servers(Vec<RoomServer>),
    /// The problems in a file, as JSON. `text` is what they are about, if that is known.
    Problems {
        server: u32,
        file: u32,
        items: String,
        text: Option<Digest>,
    },
    /// The answer to [`ToHost::Ask`], as JSON.
    Answer {
        server: u32,
        id: RequestId,
        result: Result<String, Failure>,
        /// What the texts have to be for the changes in it.
        texts: Vec<(String, Digest)>,
    },
    /// A server knows more now.
    AskAgain {
        server: u32,
    },
    /// Why [`ToHost::Change`] did not work.
    NotChanged(String),
    Read {
        id: u64,
        result: Result<String, String>,
    },
    Moved {
        file: u32,
        path: String,
    },
    /// The new secret of the link, after somebody was removed.
    Secret([u8; 32]),
    /// There is no way back into the room.
    Ended(String),
    /// What git says about the folder. `None` if it is in no repository, or git is off.
    Git(Option<Box<Status>>),
    /// The answer to [`ToHost::Tell`].
    Told {
        id: u64,
        answer: Answer,
    },
    /// Only for the owner: what a guest has written in a file was saved.
    Wrote {
        path: String,
        by: CoAuthor,
    },
    /// Whether [`Question::Copy`] is answered.
    Copies(bool),
    /// [`Question::Piece`] is answered here.
    Pieces,
    /// The programs that are not language servers, for an open file. Takes the place of what was said
    /// about them before.
    Tools {
        file: u32,
        /// Whether [`Question::Format`] can be asked.
        formatter: bool,
        linters: Vec<Linted>,
    },
    /// Those in the room who have an account, by their numbers.
    Accounts(Vec<(u32, Account)>),
}
