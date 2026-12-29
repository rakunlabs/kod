//! Lets AI agents use an open window. An agent starts `kod mcp` and talks to it with the Model
//! Context Protocol. That process passes what the agent asks for on to the window.

mod server;
mod tools;
mod window;

pub use server::serve;
pub use tools::COMMANDS;
pub use window::{Answer, Call, Door, Reply};
