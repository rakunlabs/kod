//! A client for language servers. Nothing here blocks the caller: what a server says arrives as
//! [`Event`]s on another thread.

mod client;
mod paths;
mod types;

pub use client::{Client, Event, Launch, RequestId};
pub use paths::Paths;
pub use types::{
    Capabilities, Completion, Completions, Diagnostic, Encoding, Location, Position, Range,
    Severity, TextEdit, completions, hover_text, locations, text_edits,
};
