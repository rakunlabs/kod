//! What to tell an agent so that it connects itself.

use std::env;
use std::path::Path;

use kod_core::wsl;
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::App;

/// The command for WSL terminals, which is next to `kod.exe`.
const WSL_COMMAND: &str = "kod";

/// How a shell inside WSL sees a file on a Windows drive.
fn in_wsl(program: &str) -> Option<String> {
    let (drive, rest) = program.split_once(":\\")?;
    let is_drive = drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic());
    let rest = rest.replace('\\', "/");
    is_drive.then(|| format!("/mnt/{}/{rest}", drive.to_lowercase()))
}

/// This program, as an agent that works in `root` has to call it.
fn program(root: Option<&Path>) -> String {
    let Ok(own) = env::current_exe() else {
        return "kod".into();
    };
    if root.and_then(wsl::distro).is_some() {
        let command = own.with_file_name(WSL_COMMAND);
        let command = if command.exists() { command } else { own };
        let command = command.to_string_lossy();
        return in_wsl(&command).unwrap_or(command.into_owned());
    }
    let own = own.to_string_lossy();
    // Linux says this after an update has replaced the file.
    own.strip_suffix(" (deleted)").unwrap_or(&own).to_owned()
}

fn prompt(program: &str) -> String {
    format!(
        "\
Connect yourself to kod, the code editor that I have open. It has an MCP server, which you start as \
a local (stdio) server with this command:

\"{program}\" mcp

Add it to your own MCP settings under the name \"kod\", for all projects. Keep the settings that are \
there. For example:

- Claude Code: claude mcp add --scope user kod -- \"{program}\" mcp
- OpenCode: opencode mcp add kod --global -- \"{program}\" mcp
- Others: use your own command or settings file for MCP servers. The program is \"{program}\" and its \
only argument is \"mcp\".

The server connects to the kod window that has your working directory open. If you start servers in \
another directory, add the path of the project as a second argument after \"mcp\". If no window has \
it open, the server uses the window in which I am in a room of somebody else.

Then check it by calling the tool open_files. If the tools only appear after a restart, tell me to \
restart you. From then on, read and edit the files of the project with the tools of kod in place of \
your own, so that I see your changes in the editor."
    )
}

/// Goes under the setting that lets agents in.
pub fn view(app: &App, k: &Kit) -> El {
    let prompt = prompt(&program(app.root.as_deref()));
    let copied = prompt.clone();
    let copy = Button::new("Copy Prompt")
        .variant(ButtonVariant::Neutral)
        .on_press(move |_: &mut App, tx: &mut Tx| tx.copy(copied.clone()))
        .build(k)
        .key("agents-copy");
    let small = |label: &str| text(label.to_owned()).font(k.ty.small).wrap();
    let about = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(small("Connect an agent").color(k.c.text_base))
        .child(
            small("Paste this to your agent, and it adds kod to its settings.")
                .color(k.c.text_faint),
        );
    let head = row().w_full().gap(12.0).center_y().child(about).child(copy);
    let shown = small(&prompt).color(k.c.text_muted).selectable(true);
    col()
        .key("agents-prompt")
        .w_full()
        .py(10.0)
        .gap(10.0)
        .child(head)
        .child(col().w_full().padding(12.0).fill(k.c.layer_01).child(shown))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_program_from_wsl() {
        let path = r"C:\Users\a b\kod\kod";
        assert_eq!(in_wsl(path).unwrap(), "/mnt/c/Users/a b/kod/kod");
        assert_eq!(in_wsl("/usr/bin/kod"), None);
        assert_eq!(in_wsl(r"\\server\x"), None);
    }
}
