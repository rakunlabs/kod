//! What language servers and debuggers have in common: a program that runs where the files are,
//! also inside WSL, and exchanges JSON messages with the editor.

mod message;
mod paths;
mod process;

pub use message::{read_message, write_message};
pub use paths::Paths;
pub use process::{Launch, Output, tail, wait};
