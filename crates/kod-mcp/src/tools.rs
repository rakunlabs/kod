//! What agents are told about the tools. The window runs them.

use kod_core::command::Command;
use serde_json::{Value, json};

/// The commands that agents can run. They only change what the window shows.
pub const COMMANDS: &[Command] = &[
    Command::GoBack,
    Command::GoForward,
    Command::NextProblem,
    Command::NextTab,
    Command::PreviousTab,
    Command::SplitRight,
    Command::SplitDown,
    Command::MoveTab,
    Command::NextPane,
    Command::JoinPanes,
    Command::Fold,
    Command::Unfold,
    Command::FoldAll,
    Command::UnfoldAll,
    Command::ToggleSidebar,
    Command::ShowFiles,
    Command::ShowGit,
    Command::GitGraph,
    Command::OpenChanges,
    Command::FileHistory,
    Command::TogglePreview,
    Command::ToggleMinimap,
    Command::ToggleWrap,
    Command::PeekDefinition,
    Command::PeekReferences,
];

/// Whether a tool changes something.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    Reads,
    Changes,
}

fn tool(name: &str, effect: Effect, about: &str, properties: Value, required: &[&str]) -> Value {
    let mut properties = properties;
    properties["as"] = json!({
        "type": "string",
        "description": "Your own name, if another agent has started you, such as \"tests\". The user sees it, and your changes are undone apart from those of others",
    });
    json!({
        "name": name,
        "description": about,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": {
            "readOnlyHint": effect == Effect::Reads,
            "destructiveHint": false,
            "openWorldHint": false,
        },
    })
}

pub fn all() -> Vec<Value> {
    use Effect::{Changes, Reads};
    let path = json!({ "type": "string", "description": "The file, relative to the open folder" });
    let line = json!({ "type": "integer", "minimum": 1 });
    let symbol =
        json!({ "type": "string", "description": "The name as it is written in that line" });
    let part =
        json!({ "type": "string", "description": "Only this text, which has to be in the lines" });
    let ids: Vec<_> = COMMANDS.iter().map(|command| command.id()).collect();
    let names = COMMANDS
        .iter()
        .map(|command| (command.id(), command.title()));
    let commands: Vec<_> = names.map(|(id, title)| format!("{id}: {title}")).collect();
    let options = |more: Value| {
        let mut all = json!({
            "query": { "type": "string" },
            "match_case": { "type": "boolean" },
            "whole_word": { "type": "boolean" },
            "regex": { "type": "boolean" },
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            all[key] = value.clone();
        }
        all
    };
    vec![
        tool(
            "open_files",
            Reads,
            "Lists the files that are open in the editor, with the one the user looks at, what is \
             selected in it, and which have unsaved changes.",
            json!({}),
            &[],
        ),
        tool(
            "read_file",
            Reads,
            "Reads a text file as it is in the editor, with changes that are not saved yet.",
            json!({ "path": path, "start_line": line, "end_line": line }),
            &["path"],
        ),
        tool(
            "edit_file",
            Changes,
            "Replaces parts of a file in the editor, as one step that the user can undo. Each \
             old_text has to be in the file exactly once, unless all is true. Nothing changes if \
             one of them does not fit. The file is not saved.",
            json!({
                "path": path,
                "version": {
                    "type": "string",
                    "description": "The version from read_file. The edit fails if the file has changed since then.",
                },
                "edits": { "type": "array", "minItems": 1, "items": {
                    "type": "object",
                    "properties": {
                        "old_text": { "type": "string" },
                        "new_text": { "type": "string" },
                        "all": { "type": "boolean", "description": "Replace it everywhere" },
                    },
                    "required": ["old_text", "new_text"],
                }},
            }),
            &["path", "edits"],
        ),
        tool(
            "create_file",
            Changes,
            "Opens a new file with a text in the editor. It is on the disk after save_files.",
            json!({ "path": path, "text": { "type": "string" } }),
            &["path", "text"],
        ),
        tool(
            "save_files",
            Changes,
            "Saves files that are open. Some language servers only look for all problems then.",
            json!({ "paths": { "type": "array", "minItems": 1, "items": path } }),
            &["paths"],
        ),
        tool(
            "open_file",
            Changes,
            "Opens a file in a tab. With show, the user is taken there, so only use that when the \
             user wants to see it.",
            json!({ "path": path, "line": line, "show": { "type": "boolean" } }),
            &["path"],
        ),
        tool(
            "close_file",
            Changes,
            "Closes the tab of a file that has no unsaved changes.",
            json!({ "path": path }),
            &["path"],
        ),
        tool(
            "undo_edit",
            Changes,
            "Undoes your own last change in an open file, also if others have changed it since.",
            json!({ "path": path }),
            &["path"],
        ),
        tool(
            "show_files",
            Reads,
            "Shows 1 to 4 files next to each other to the user, in place of the splits that there \
             are. Good before several agents work on them.",
            json!({ "paths": { "type": "array", "minItems": 1, "maxItems": 4, "items": path } }),
            &["paths"],
        ),
        tool(
            "zoom",
            Reads,
            "Makes everything in the window larger or smaller. 100 is the normal size.",
            json!({ "percent": { "type": "integer", "minimum": 50, "maximum": 300 } }),
            &["percent"],
        ),
        tool(
            "run_command",
            Reads,
            &format!(
                "Runs a command of the editor that changes what the user sees. Those about the \
                 text act on the active file, at the caret. {}",
                commands.join(", ")
            ),
            json!({ "command": { "type": "string", "enum": ids } }),
            &["command"],
        ),
        tool(
            "highlight",
            Reads,
            "Colors parts of a file for the user, such as to explain code or to show what you talk \
             about. The colors stay on their text until you or the user remove them. The file \
             itself does not change.",
            json!({
                "path": path,
                "parts": { "type": "array", "minItems": 1, "items": {
                    "type": "object",
                    "properties": {
                        "line": line,
                        "end_line": line,
                        "text": part,
                        "background": { "type": "string", "description": "Such as #ffcc0055. The last two digits make it transparent, so that the colors of the code stay readable" },
                        "color": { "type": "string", "description": "Of the text, such as #ff8800" },
                        "note": { "type": "string", "description": "A few words that are shown after the line" },
                    },
                    "required": ["line"],
                }},
                "show": { "type": "boolean", "description": "Take the user to the first part" },
            }),
            &["path", "parts"],
        ),
        tool(
            "clear_highlights",
            Reads,
            "Removes the colors from a file, or from all files without a path.",
            json!({ "path": path }),
            &[],
        ),
        tool(
            "select_text",
            Changes,
            "Takes the user to a place and selects it: whole lines, or a text in them. This moves \
             the user's caret. Use highlight to only point at something.",
            json!({ "path": path, "line": line, "end_line": line, "text": part }),
            &["path", "line"],
        ),
        tool(
            "find_in_file",
            Changes,
            "Opens the search of the editor for the user, with all matches marked in the file, and \
             tells you their lines.",
            options(json!({ "path": path })),
            &["path", "query"],
        ),
        tool(
            "search_folder",
            Reads,
            "Searches all files of the folder, with changes that are not saved yet. With show, the \
             user sees the list of matches too.",
            options(json!({ "show": { "type": "boolean" } })),
            &["query"],
        ),
        tool(
            "problems",
            Reads,
            "Shows the errors and warnings of language servers and linters: those of a file, or of \
             all open files without a path.",
            json!({ "path": path }),
            &[],
        ),
        tool(
            "file_symbols",
            Reads,
            "Lists the functions, types and other symbols of a file with their lines.",
            json!({ "path": path }),
            &["path"],
        ),
        tool(
            "find_symbols",
            Reads,
            "Finds functions, types and other symbols in the whole project by name. A file of the \
             same language has to be open.",
            json!({ "query": { "type": "string" } }),
            &["query"],
        ),
        tool(
            "find_places",
            Reads,
            "Asks the language server where a symbol is defined or used. More exact than searching \
             for text.",
            json!({
                "path": path,
                "line": line,
                "symbol": symbol,
                "what": { "type": "string", "enum": [
                    "definition", "type_definition", "implementations", "references", "callers",
                    "calls", "supertypes", "subtypes",
                ]},
            }),
            &["path", "line", "symbol", "what"],
        ),
        tool(
            "describe_symbol",
            Reads,
            "Shows the type and documentation of a symbol.",
            json!({ "path": path, "line": line, "symbol": symbol }),
            &["path", "line", "symbol"],
        ),
        tool(
            "rename_symbol",
            Changes,
            "Renames a symbol everywhere in the project with the language server. Files that are \
             not open are changed on the disk.",
            json!({
                "path": path,
                "line": line,
                "symbol": symbol,
                "new_name": { "type": "string" },
            }),
            &["path", "line", "symbol", "new_name"],
        ),
    ]
}
