//! What the owner's side and those in the room tell each other. A change here needs another version
//! in [`crate::crypt`].

use kod_core::file::{Format, Stamp};
use kod_core::search::{Matches, Options};
use kod_core::workspace::Listing;
use serde::{Deserialize, Serialize};

/// The number of the owner among the people. Guests count from 1.
pub const OWNER: u32 = 0;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Person {
    pub id: u32,
    pub name: String,
    /// An index in the colors that windows have for people.
    pub color: u8,
}

/// What guests may do.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Rights {
    pub write: bool,
}

/// What somebody already has of a file that they open.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum Known {
    Nothing,
    /// What the text is made of, as the CRDT counts it. For coming back after a break.
    Vector(Vec<u8>),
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
    Caret {
        file: u32,
        caret: Option<CaretAt>,
    },
    /// `force` is for the owner, when the file has changed on the disk.
    Save {
        file: u32,
        force: bool,
    },
    Search {
        id: u64,
        text: String,
        options: Options,
    },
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
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Opened {
    pub file: u32,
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
        place: Option<Place>,
    },
    Found {
        id: u64,
        matches: Matches,
    },
    Moved {
        file: u32,
        path: String,
    },
    /// The new secret of the link, after somebody was removed.
    Secret([u8; 32]),
    /// There is no way back into the room.
    Ended(String),
}
