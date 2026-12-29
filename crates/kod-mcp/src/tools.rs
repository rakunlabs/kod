//! What agents are told about the tools. The window runs them.

use serde_json::{Value, json};

/// Whether a tool changes something.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    Reads,
    Changes,
}

fn tool(name: &str, effect: Effect, about: &str, properties: Value, required: &[&str]) -> Value {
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
