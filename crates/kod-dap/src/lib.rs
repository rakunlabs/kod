//! A client for debuggers that speak the Debug Adapter Protocol. Nothing here blocks the caller:
//! what a debugger says arrives as [`Event`]s on another thread.

mod build;
mod client;
mod types;

pub use build::CargoBuild;
pub use client::{Client, Event, Launch, RequestId};
pub use types::{Capabilities, Frame, Scope, Thread, Variable, frames, scopes, threads, variables};
