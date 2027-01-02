//! A room, in which several people work on the files of one of them.
//!
//! The files belong to a part that runs apart from any window, see [`host`]. The window of the owner
//! takes part as the guests do, only without a server in between.

#![deny(unsafe_code)]

mod asks;
mod check;
mod crypt;
mod files;
mod invite;
mod message;
mod net;
mod programs;
mod room;
mod servers;
mod tools;

pub use check::{read_place, read_update};
pub use crypt::{Keys, open_letter, seal_letter};
pub use files::{Left, is_visible, merge};
pub use invite::{Invite, server as server_address};
pub use message::{
    Access, Account, Answer, CaretAt, Copied, Digest, Known, Linted, OWNER, Opened, Person, Place,
    Question, Rights, RoomServer, ServerState, StartAt, ToGuest, ToHost, digest,
};
pub use net::{Access as ServerAccess, NoAccess};
pub use programs::{checks_folder, linter_key, problems_of, run_formatter, run_linter};
pub use room::{Closed, Connection, Event, Identity, host, host_alone, join, wait_for_end};

/// The name of the text in the CRDT of a file.
pub const TEXT: &str = "text";
/// How many colors there are for people.
pub const COLORS: u8 = 6;
