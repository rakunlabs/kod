//! A client for language servers. Nothing here blocks the caller: what a server says arrives as
//! [`Event`]s on another thread.

mod client;
mod snippet;
mod types;

pub use client::{Client, Event, Launch, RequestId};
pub use kod_rpc::Paths;
pub use snippet::Snippet;
pub use types::{
    Action, Capabilities, Completion, Completions, Diagnostic, Encoding, FileEdit, Location,
    Position, Range, Resolved, Severity, Signature, Symbol, TextEdit, actions, completions,
    hierarchy, hover_text, locations, resolved, signature, symbols, text_edits, workspace_edit,
};
