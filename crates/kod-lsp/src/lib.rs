//! A client for language servers. Nothing here blocks the caller: what a server says arrives as
//! [`Event`]s on another thread.

mod client;
mod paths;
mod snippet;
mod types;

pub use client::{Client, Event, Launch, RequestId};
pub use paths::Paths;
pub use snippet::Snippet;
pub use types::{
    Action, Capabilities, Completion, Completions, Diagnostic, Encoding, FileEdit, Location,
    Position, Range, Resolved, Severity, Signature, TextEdit, actions, completions, hover_text,
    locations, resolved, signature, text_edits, workspace_edit,
};
