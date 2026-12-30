//! A client for language servers. Nothing here blocks the caller: what a server says arrives as
//! [`Event`]s on another thread.

mod client;
mod snippet;
mod sync;
mod types;

pub use client::{Client, Event, Failure, Launch, RequestId};
pub use kod_rpc::Paths;
pub use snippet::Snippet;
pub use sync::change;
pub use types::{
    Action, Capabilities, Completion, Completions, Diagnostic, Encoding, FileEdit, FoundSymbol,
    Location, Position, Range, Resolved, Severity, Signature, Symbol, TextEdit, Token, actions,
    completions, diagnostics, found_symbols, hierarchy, highlights, hints, hover_text, locations,
    resolved, signature, symbols, text_edits, tokens, workspace_edit,
};
