//! The parts of the protocol the editor uses.

use std::ops;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Paths;

/// How a server counts the characters of a line.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

impl Position {
    pub fn from_byte(text: &str, byte: usize, encoding: Encoding) -> Self {
        let before = &text[..text.floor_char_boundary(byte)];
        let start = before.rfind('\n').map_or(0, |at| at + 1);
        let character = match encoding {
            Encoding::Utf8 => before.len() - start,
            Encoding::Utf16 => before[start..].encode_utf16().count(),
        };
        Self {
            line: before.matches('\n').count() as u32,
            character: character as u32,
        }
    }

    /// The nearest byte in `text`.
    pub fn to_byte(self, text: &str, encoding: Encoding) -> usize {
        let start = match self.line {
            0 => 0,
            line => match text.match_indices('\n').nth(line as usize - 1) {
                Some((at, _)) => at + 1,
                None => return text.len(),
            },
        };
        let line = text[start..].split('\n').next().unwrap_or_default();
        let line = line.strip_suffix('\r').unwrap_or(line);
        let target = self.character as usize;
        let column = match encoding {
            Encoding::Utf8 => line.floor_char_boundary(target),
            Encoding::Utf16 => utf16_byte(line, target),
        };
        start + column
    }
}

/// The byte after `target` UTF-16 units of `text`.
fn utf16_byte(text: &str, target: usize) -> usize {
    let mut units = 0;
    let found = text.char_indices().find(|(_, c)| {
        units += c.len_utf16();
        units > target
    });
    found.map_or(text.len(), |(byte, _)| byte)
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

impl Range {
    pub fn from_bytes(text: &str, bytes: ops::Range<usize>, encoding: Encoding) -> Self {
        Self {
            start: Position::from_byte(text, bytes.start, encoding),
            end: Position::from_byte(text, bytes.end, encoding),
        }
    }

    pub fn to_bytes(self, text: &str, encoding: Encoding) -> ops::Range<usize> {
        let start = self.start.to_byte(text, encoding);
        start..self.end.to_byte(text, encoding).max(start)
    }
}

/// What a server can do.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub encoding: Encoding,
    pub completion: bool,
    /// Characters besides those of a word that ask for completions.
    pub triggers: Vec<String>,
    /// Can tell more about one completion.
    pub resolve: bool,
    pub signature: bool,
    /// Characters that ask for the parameters of a call.
    pub signature_triggers: Vec<String>,
    pub hover: bool,
    pub definition: bool,
    pub type_definition: bool,
    pub implementation: bool,
    pub references: bool,
    /// Who calls a function, and what it calls.
    pub calls: bool,
    /// What a type is made from, and what is made from it.
    pub types: bool,
    pub symbols: bool,
    pub rename: bool,
    pub actions: bool,
    pub formatting: bool,
    pub range_formatting: bool,
    /// Takes changes to a text in place of all of it.
    pub incremental: bool,
    /// Where else the name at a place is in the file.
    pub highlights: bool,
    /// Can add types and names of parameters to the text.
    pub hints: bool,
    /// Finds symbols in the whole project.
    pub folder_symbols: bool,
    /// The names of the kinds of tokens, by the numbers that the server uses. Empty when it can't
    /// tell about tokens.
    pub token_kinds: Vec<String>,
}

impl Capabilities {
    pub(crate) fn parse(result: &Value) -> Self {
        let server = &result["capabilities"];
        // A provider is `true` or an object with options.
        let has = |name: &str| !matches!(server[name], Value::Null | Value::Bool(false));
        let triggers = |provider: &str| {
            let list = server[provider]["triggerCharacters"].as_array();
            let list = list.into_iter().flatten();
            list.filter_map(|c| c.as_str().map(str::to_owned)).collect()
        };
        Self {
            encoding: if server["positionEncoding"] == "utf-8" {
                Encoding::Utf8
            } else {
                Encoding::Utf16
            },
            completion: has("completionProvider"),
            triggers: triggers("completionProvider"),
            resolve: server["completionProvider"]["resolveProvider"] == true,
            signature: has("signatureHelpProvider"),
            signature_triggers: triggers("signatureHelpProvider"),
            hover: has("hoverProvider"),
            definition: has("definitionProvider"),
            type_definition: has("typeDefinitionProvider"),
            implementation: has("implementationProvider"),
            calls: has("callHierarchyProvider"),
            types: has("typeHierarchyProvider"),
            symbols: has("documentSymbolProvider"),
            references: has("referencesProvider"),
            rename: has("renameProvider"),
            actions: has("codeActionProvider"),
            formatting: has("documentFormattingProvider"),
            range_formatting: has("documentRangeFormattingProvider"),
            incremental: {
                let sync = &server["textDocumentSync"];
                sync.as_u64().or_else(|| sync["change"].as_u64()) == Some(2)
            },
            highlights: has("documentHighlightProvider"),
            hints: has("inlayHintProvider"),
            folder_symbols: has("workspaceSymbolProvider"),
            token_kinds: {
                let tokens = &server["semanticTokensProvider"];
                let whole = !matches!(tokens["full"], Value::Null | Value::Bool(false));
                let kinds = tokens["legend"]["tokenTypes"].as_array();
                let kinds = kinds.filter(|_| whole).into_iter().flatten();
                kinds
                    .map(|kind| kind.as_str().unwrap_or_default().to_owned())
                    .collect()
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Information,
    Hint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub range: Range,
    pub severity: Severity,
    pub message: String,
    /// The problem as the server wrote it, to send back when asking for fixes.
    pub raw: Value,
}

/// Reads the problems that a server has found.
pub fn diagnostics(params: &Value) -> Vec<Diagnostic> {
    let items = params["diagnostics"].as_array().into_iter().flatten();
    items
        .filter_map(|item| {
            Some(Diagnostic {
                range: Range::deserialize(&item["range"]).ok()?,
                severity: match item["severity"].as_u64() {
                    Some(2) => Severity::Warning,
                    Some(3) => Severity::Information,
                    Some(4) => Severity::Hint,
                    _ => Severity::Error,
                },
                message: item["message"].as_str()?.to_owned(),
                raw: item.clone(),
            })
        })
        .collect()
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct TextEdit {
    pub range: Range,
    #[serde(rename = "newText")]
    pub text: String,
}

/// Reads the answer to a formatting request.
pub fn text_edits(result: &Value) -> Vec<TextEdit> {
    Option::deserialize(result)
        .ok()
        .flatten()
        .unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    /// The protocol's number for what it is, such as 3 for a function.
    pub kind: u64,
    pub detail: String,
    /// What typed text is matched against.
    pub filter: String,
    pub sort: String,
    /// The text to insert, and what it replaces when that is not the word before the caret.
    pub insert: String,
    /// Whether `insert` has the syntax of a [`crate::Snippet`].
    pub snippet: bool,
    /// Whether to insert it without following the indentation around it.
    pub as_is: bool,
    pub replace: Option<Range>,
    pub more: Resolved,
    /// The item as the server wrote it, to ask for the rest of it.
    pub raw: Value,
}

/// What a server may only tell when asked about one completion.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    pub detail: Option<String>,
    /// Markdown.
    pub doc: Option<String>,
    /// Changes elsewhere, such as an import.
    pub extra: Vec<TextEdit>,
}

/// Reads one completion's details, also from the answer to a request for them.
pub fn resolved(item: &Value) -> Resolved {
    Resolved {
        detail: item["detail"].as_str().map(str::to_owned),
        doc: markup(&item["documentation"]),
        extra: text_edits(&item["additionalTextEdits"]),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Completions {
    pub items: Vec<Completion>,
    /// Typing more needs a new request.
    pub incomplete: bool,
}

/// Reads the answer to a completion request.
pub fn completions(result: &Value) -> Completions {
    let items = result.as_array().or_else(|| result["items"].as_array());
    let defaults = &result["itemDefaults"];
    let mut items: Vec<_> = items
        .into_iter()
        .flatten()
        .filter_map(|item| completion(item, defaults))
        .collect();
    items.sort_by(|a, b| a.sort.cmp(&b.sort));
    Completions {
        items,
        incomplete: result["isIncomplete"] == true,
    }
}

fn completion(item: &Value, defaults: &Value) -> Option<Completion> {
    let string = |value: &Value| value.as_str().map(str::to_owned);
    let or_default = |name: &str| {
        let own = item[name].as_u64();
        own.or_else(|| defaults[name].as_u64())
    };
    let default_range = &defaults["editRange"];
    let mut raw = item.clone();
    if raw["data"].is_null() && !defaults["data"].is_null() {
        raw["data"] = defaults["data"].clone();
    }
    let label = string(&item["label"])?;
    let edit = &item["textEdit"];
    // An `InsertReplaceEdit` has `insert` in place of `range`.
    let range = [
        &edit["range"],
        &edit["insert"],
        default_range,
        &default_range["insert"],
    ];
    Some(Completion {
        kind: item["kind"].as_u64().unwrap_or_default(),
        snippet: or_default("insertTextFormat") == Some(2),
        as_is: or_default("insertTextMode") == Some(1),
        detail: string(&item["detail"])
            .or_else(|| string(&item["labelDetails"]["description"]))
            .unwrap_or_default(),
        filter: string(&item["filterText"]).unwrap_or_else(|| label.clone()),
        sort: string(&item["sortText"]).unwrap_or_else(|| label.clone()),
        insert: string(&edit["newText"])
            .or_else(|| string(&item["textEditText"]))
            .or_else(|| string(&item["insertText"]))
            .unwrap_or_else(|| label.clone()),
        replace: range
            .into_iter()
            .find_map(|range| Range::deserialize(range).ok()),
        more: resolved(item),
        label,
        raw,
    })
}

/// Reads the answer to a hover request as Markdown.
pub fn hover_text(result: &Value) -> Option<String> {
    markup(&result["contents"])
}

fn markup(value: &Value) -> Option<String> {
    fn text(value: &Value) -> String {
        match value {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts
                .iter()
                .map(text)
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n"),
            _ => {
                let value_text = value["value"].as_str().unwrap_or_default();
                match value["language"].as_str() {
                    Some(language) => format!("```{language}\n{value_text}\n```"),
                    None => value_text.to_owned(),
                }
            }
        }
    }
    let text = text(value);
    (!text.trim().is_empty()).then_some(text)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub range: Range,
}

/// Reads the answer to a request for definitions or references.
pub fn locations(result: &Value, paths: &Paths) -> Vec<Location> {
    let one = |value: &Value| {
        let (uri, range) = match value["targetUri"].as_str() {
            Some(uri) => (uri, &value["targetSelectionRange"]),
            None => (value["uri"].as_str()?, &value["range"]),
        };
        Some(Location {
            path: paths.from_uri(uri)?,
            range: Range::deserialize(range).ok()?,
        })
    };
    match result {
        Value::Array(items) => items.iter().filter_map(one).collect(),
        _ => one(result).into_iter().collect(),
    }
}

/// Reads the answer to a request for a call or type hierarchy. The places are where a caller makes
/// its calls, and otherwise where the function or type is.
pub fn hierarchy(result: &Value, paths: &Paths) -> Vec<Location> {
    let items = result.as_array().into_iter().flatten();
    let places = items.flat_map(|item| {
        let calls = item["fromRanges"]
            .as_array()
            .filter(|_| item["from"].is_object());
        let place = [&item["from"], &item["to"], item];
        let place = place.into_iter().find(|place| place["uri"].is_string());
        let path = place.and_then(|place| paths.from_uri(place["uri"].as_str()?));
        let ranges = match (calls, place) {
            (Some(calls), _) => calls.iter().collect(),
            (None, Some(place)) => vec![&place["selectionRange"]],
            (None, None) => Vec::new(),
        };
        ranges.into_iter().filter_map(move |range| {
            Some(Location {
                path: path.clone()?,
                range: Range::deserialize(range).ok()?,
            })
        })
    });
    places.collect()
}

/// A function, type or the like in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// The protocol's number for what it is.
    pub kind: u64,
    /// All of it.
    pub range: Range,
    /// Its name.
    pub at: Position,
}

/// Reads the answer to a request for the symbols of a file. What is in a symbol comes after it.
pub fn symbols(result: &Value) -> Vec<Symbol> {
    fn add(items: &Value, found: &mut Vec<Symbol>) {
        for item in items.as_array().into_iter().flatten() {
            let whole = match &item["range"] {
                Value::Null => &item["location"]["range"],
                range => range,
            };
            if let (Some(name), Ok(range)) = (item["name"].as_str(), Range::deserialize(whole)) {
                let at = Range::deserialize(&item["selectionRange"]).unwrap_or(range);
                found.push(Symbol {
                    name: name.to_owned(),
                    kind: item["kind"].as_u64().unwrap_or(0),
                    range,
                    at: at.start,
                });
            }
            add(&item["children"], found);
        }
    }
    let mut found = Vec::new();
    add(result, &mut found);
    found.sort_by_key(|symbol| (symbol.range.start, std::cmp::Reverse(symbol.range.end)));
    found
}

/// A function, type or the like somewhere in the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundSymbol {
    pub name: String,
    /// What it is in, such as a type or a module.
    pub container: String,
    pub place: Location,
}

/// Reads the answer to a search for symbols in the project.
pub fn found_symbols(result: &Value, paths: &Paths) -> Vec<FoundSymbol> {
    let items = result.as_array().into_iter().flatten();
    let found = items.filter_map(|item| {
        Some(FoundSymbol {
            name: item["name"].as_str()?.to_owned(),
            container: item["containerName"].as_str().unwrap_or_default().into(),
            place: locations(&item["location"], paths).pop()?,
        })
    });
    found.collect()
}

/// Reads the answer to a request for the places in a file with the same name.
pub fn highlights(result: &Value) -> Vec<Range> {
    let items = result.as_array().into_iter().flatten();
    let ranges = items.filter_map(|item| Range::deserialize(&item["range"]).ok());
    ranges.collect()
}

/// Reads the answer to a request for inlay hints: where each is in the text, in order, and what it
/// says.
pub fn hints(result: &Value, text: &str, encoding: Encoding) -> Vec<(usize, String)> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
    let items = result.as_array().into_iter().flatten();
    let found = items.filter_map(|item| {
        let position = Position::deserialize(&item["position"]).ok()?;
        let start = *starts.get(position.line as usize)?;
        let end = starts.get(position.line as usize + 1);
        let line = &text[start..end.map_or(text.len(), |end| end - 1)];
        let line = line.trim_end_matches('\r');
        let on_line = Position {
            line: 0,
            ..position
        };
        let label = match &item["label"] {
            Value::String(label) => label.clone(),
            parts => {
                let parts = parts.as_array()?.iter();
                parts.filter_map(|part| part["value"].as_str()).collect()
            }
        };
        Some((start + on_line.to_byte(line, encoding), label))
    });
    let mut found: Vec<_> = found.collect();
    found.sort_by_key(|(at, _)| *at);
    found
}

/// A word in a file, and what it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub range: ops::Range<usize>,
    /// An index in [`Capabilities::token_kinds`].
    pub kind: usize,
}

/// Reads the answer to a request for the tokens of a file. Those that don't fit the text are left
/// out.
pub fn tokens(result: &Value, text: &str, encoding: Encoding) -> Vec<Token> {
    let numbers = result["data"].as_array().into_iter().flatten();
    let numbers: Vec<_> = numbers
        .map(|number| number.as_u64().unwrap_or(0) as usize)
        .collect();
    let mut lines = text.split_inclusive('\n');
    let (mut line, mut line_start) = (lines.next().unwrap_or_default(), 0);
    let mut column = 0;
    let mut found = Vec::with_capacity(numbers.len() / 5);
    for &[down, right, length, kind, _] in numbers.as_chunks::<5>().0 {
        for _ in 0..down {
            line_start += line.len();
            line = match lines.next() {
                Some(line) => line,
                None => return found,
            };
            column = 0;
        }
        column += right;
        let byte = |at: usize| match encoding {
            Encoding::Utf8 => line.floor_char_boundary(at),
            Encoding::Utf16 if line.is_ascii() => at.min(line.len()),
            Encoding::Utf16 => utf16_byte(line, at),
        };
        let range = line_start + byte(column)..line_start + byte(column.saturating_add(length));
        if !range.is_empty() {
            found.push(Token { range, kind });
        }
    }
    found
}

/// The call around the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub label: String,
    /// The bytes of `label` with the parameter the caret is at.
    pub parameter: Option<ops::Range<usize>>,
    /// Markdown about the parameter, or else about the function.
    pub doc: Option<String>,
    /// Which of the function's signatures this is, from 1, and how many it has.
    pub number: usize,
    pub count: usize,
}

/// Reads the answer to a signature help request.
pub fn signature(result: &Value) -> Option<Signature> {
    let all = result["signatures"].as_array()?;
    let index = result["activeSignature"].as_u64().unwrap_or_default() as usize;
    let index = if index < all.len() { index } else { 0 };
    let signature = all.get(index)?;
    let label = signature["label"].as_str()?.to_owned();
    let active = match signature["activeParameter"].as_u64() {
        Some(active) => active,
        None => result["activeParameter"].as_u64().unwrap_or_default(),
    };
    let parameter = &signature["parameters"][active as usize];
    let place = match &parameter["label"] {
        Value::String(name) => label.find(name).map(|at| at..at + name.len()),
        Value::Array(ends) => {
            let byte = |end: usize| {
                let units = ends.get(end)?.as_u64()? as usize;
                Some(utf16_byte(&label, units))
            };
            byte(0).zip(byte(1)).map(|(start, end)| start..end)
        }
        _ => None,
    };
    let doc = markup(&parameter["documentation"]).or_else(|| markup(&signature["documentation"]));
    Some(Signature {
        parameter: place.filter(|place| place.start < place.end),
        label,
        doc,
        number: index + 1,
        count: all.len(),
    })
}

/// The changes to one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEdit {
    pub path: PathBuf,
    /// The version of the document the changes are for, if the server says so.
    pub version: Option<i64>,
    pub edits: Vec<TextEdit>,
}

/// Reads changes to files. `None` when a part of them is not only a change to a text.
pub fn workspace_edit(value: &Value, paths: &Paths) -> Option<Vec<FileEdit>> {
    let mut files: Vec<FileEdit> = Vec::new();
    let mut add = |uri: &str, version: Option<i64>, edits: &Value| {
        let path = paths.from_uri(uri)?;
        let edits = Vec::<TextEdit>::deserialize(edits).ok()?;
        match files.iter_mut().find(|file| file.path == path) {
            Some(file) => file.edits.extend(edits),
            None => files.push(FileEdit {
                path,
                version,
                edits,
            }),
        }
        Some(())
    };
    if let Some(changes) = value["documentChanges"].as_array() {
        for change in changes {
            let document = &change["textDocument"];
            let version = document["version"].as_i64();
            add(document["uri"].as_str()?, version, &change["edits"])?;
        }
    } else if let Some(changes) = value["changes"].as_object() {
        for (uri, edits) in changes {
            add(uri, None, edits)?;
        }
    }
    Some(files)
}

/// A fix or another change that a server offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub title: String,
    /// For [`workspace_edit`]. Null when there is none.
    pub edit: Value,
    /// The parameters of `workspace/executeCommand`, to run after the edit.
    pub command: Option<Value>,
}

/// Reads the answer to a code action request, the preferred ones first.
pub fn actions(result: &Value) -> Vec<Action> {
    let items = result.as_array().into_iter().flatten();
    let mut items: Vec<_> = items
        .filter(|item| item["disabled"].is_null())
        .filter_map(|item| {
            // An item is a command itself, or has one.
            let command = if item["command"].is_string() {
                item
            } else {
                &item["command"]
            };
            let command = command["command"].as_str().map(|name| {
                let arguments = match &command["arguments"] {
                    Value::Null => Value::Array(Vec::new()),
                    arguments => arguments.clone(),
                };
                json!({ "command": name, "arguments": arguments })
            });
            let action = Action {
                title: item["title"].as_str()?.to_owned(),
                edit: item["edit"].clone(),
                command,
            };
            let does_something = !action.edit.is_null() || action.command.is_some();
            does_something.then_some((item["isPreferred"] != true, action))
        })
        .collect();
    items.sort_by_key(|(other, _)| *other);
    items.into_iter().map(|(_, action)| action).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(line: u32, character: u32) -> Position {
        Position { line, character }
    }

    #[test]
    fn reads_symbols_and_callers() {
        let range = |from: u32, to: u32| json!({ "start": at(from, 0), "end": at(to, 0) });
        let method =
            json!({ "name": "b", "kind": 6, "range": range(1, 3), "selectionRange": range(1, 1) });
        let class = json!({ "name": "A", "kind": 5, "range": range(0, 4), "selectionRange": range(0, 0), "children": [method] });
        let old = json!({ "name": "c", "kind": 12, "location": { "uri": "file:///a", "range": range(5, 6) } });
        let found = symbols(&json!([old, class]));
        let names: Vec<_> = found.iter().map(|symbol| symbol.name.as_str()).collect();
        assert_eq!(names, ["A", "b", "c"]);
        assert_eq!(found[2].at, at(5, 0));

        let item = json!({ "uri": "file:///a", "selectionRange": range(7, 7) });
        let calls = json!([{ "from": item, "fromRanges": [range(1, 1), range(2, 2)] }]);
        let lines = |result| {
            let places = hierarchy(&result, &Paths::Local).into_iter();
            places
                .map(|place| place.range.start.line)
                .collect::<Vec<_>>()
        };
        assert_eq!(lines(calls), [1, 2]);
        assert_eq!(
            lines(json!([{ "to": item, "fromRanges": [range(1, 1)] }])),
            [7]
        );
        assert_eq!(lines(json!([item])), [7]);
        assert!(lines(Value::Null).is_empty());
    }

    #[test]
    fn reads_tokens() {
        let text = "ab ğ😀 c\n\n xy";
        let data = json!({ "data": [0, 0, 2, 1, 0, 0, 3, 3, 2, 0, 2, 1, 2, 3, 0, 9, 0, 1, 1, 0] });
        let found = tokens(&data, text, Encoding::Utf16);
        let words: Vec<_> = found
            .iter()
            .map(|token| (&text[token.range.clone()], token.kind))
            .collect();
        assert_eq!(words, [("ab", 1), ("ğ😀", 2), ("xy", 3)]);
        assert!(tokens(&Value::Null, text, Encoding::Utf8).is_empty());
    }

    #[test]
    fn positions_in_both_encodings() {
        let text = "ab\nğ😀x\r\nlast";
        let x = text.find('x').unwrap();
        assert_eq!(Position::from_byte(text, x, Encoding::Utf8), at(1, 6));
        assert_eq!(Position::from_byte(text, x, Encoding::Utf16), at(1, 3));
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            for (byte, _) in text.char_indices().filter(|(_, c)| *c != '\n') {
                assert_eq!(
                    Position::from_byte(text, byte, encoding).to_byte(text, encoding),
                    byte
                );
            }
            assert_eq!(
                at(1, 99).to_byte(text, encoding),
                x + 1,
                "stops before the line break"
            );
            assert_eq!(at(9, 0).to_byte(text, encoding), text.len());
        }
    }

    #[test]
    fn reads_completions_of_either_shape() {
        let range =
            json!({ "start": { "line": 0, "character": 1 }, "end": { "line": 0, "character": 2 } });
        let list = completions(&json!({ "isIncomplete": true, "items": [
            { "label": "b", "insertText": "b()" },
            { "label": "c", "sortText": "a", "textEdit": { "newText": "c!", "insert": range, "replace": range } },
        ]}));
        assert!(list.incomplete);
        assert_eq!(list.items[0].insert, "c!");
        assert_eq!(
            list.items[0].replace,
            Some(Range {
                start: at(0, 1),
                end: at(0, 2)
            })
        );
        assert_eq!(
            (list.items[1].insert.as_str(), list.items[1].replace),
            ("b()", None)
        );
        assert_eq!(completions(&json!([{ "label": "x" }])).items[0].insert, "x");
        assert_eq!(completions(&Value::Null), Completions::default());
    }

    #[test]
    fn reads_what_completions_share() {
        let list = completions(&json!({
            "itemDefaults": { "insertTextFormat": 2, "data": 7 },
            "items": [
                { "label": "a", "documentation": "about a" },
                { "label": "b", "insertTextFormat": 1, "data": 8 },
            ],
        }));
        let [a, b] = &list.items[..] else { panic!() };
        assert_eq!((a.snippet, &a.raw["data"]), (true, &json!(7)));
        assert_eq!((b.snippet, &b.raw["data"]), (false, &json!(8)));
        assert_eq!(a.more.doc.as_deref(), Some("about a"));
    }

    #[test]
    fn finds_the_parameter_at_the_caret() {
        let read = |parameter: Value, active: u64| {
            let parameters = [json!({ "label": "ğ: A" }), json!({ "label": parameter })];
            signature(&json!({ "activeParameter": active, "signatures": [
                { "label": "f(ğ: A, b: B)", "parameters": parameters, "documentation": "f" },
            ]}))
            .unwrap()
        };
        for label in [json!("b: B"), json!([8, 12])] {
            let found = read(label, 1);
            assert_eq!(&found.label[found.parameter.unwrap()], "b: B");
            assert_eq!(found.doc.as_deref(), Some("f"));
        }
        assert_eq!(read(json!("b: B"), 9).parameter, None);
        assert_eq!(signature(&json!({ "signatures": [] })), None);
        assert_eq!(signature(&Value::Null), None);
    }

    #[test]
    fn reads_changes_to_files() {
        let paths = Paths::Local;
        let uri = paths.to_uri(&std::env::temp_dir().join("a"));
        let edits = json!([{ "range": Range::default(), "newText": "x" }]);
        let old = json!({ "changes": { &uri: edits } });
        let new = json!({ "documentChanges": [
            { "textDocument": { "uri": uri, "version": 3 }, "edits": edits },
            { "textDocument": { "uri": uri, "version": 3 }, "edits": edits },
        ]});
        let read = |value: &Value| workspace_edit(value, &paths).unwrap().remove(0);
        assert_eq!((read(&old).version, read(&old).edits.len()), (None, 1));
        assert_eq!((read(&new).version, read(&new).edits.len()), (Some(3), 2));
        let create = json!({ "documentChanges": [{ "kind": "create", "uri": uri }] });
        assert_eq!(workspace_edit(&create, &paths), None);
    }

    #[test]
    fn reads_actions_of_either_shape() {
        let found = actions(&json!([
            { "title": "a", "command": "run", "arguments": [1] },
            { "title": "b", "command": { "title": "", "command": "go" } },
            { "title": "c", "edit": { "changes": {} }, "isPreferred": true },
            { "title": "d", "edit": {}, "disabled": { "reason": "no" } },
            { "title": "e" },
        ]));
        let titles: Vec<_> = found.iter().map(|action| action.title.as_str()).collect();
        assert_eq!(titles, ["c", "a", "b"]);
        assert_eq!(
            found[1].command,
            Some(json!({ "command": "run", "arguments": [1] }))
        );
        assert_eq!(
            found[2].command,
            Some(json!({ "command": "go", "arguments": [] }))
        );
    }

    #[test]
    fn reads_hovers_of_every_shape() {
        let hover = |contents: Value| hover_text(&json!({ "contents": contents }));
        assert_eq!(
            hover(json!({ "kind": "markdown", "value": "**a**" })).as_deref(),
            Some("**a**")
        );
        assert_eq!(
            hover(json!(["a", { "language": "go", "value": "b" }])).as_deref(),
            Some("a\n\n```go\nb\n```")
        );
        assert_eq!(hover(json!("")), None);
        assert_eq!(hover_text(&Value::Null), None);
    }
}
