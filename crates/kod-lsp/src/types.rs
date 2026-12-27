//! The parts of the protocol the editor uses.

use std::ops;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Paths;

/// How a server counts the characters of a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
            Encoding::Utf16 => {
                let mut units = 0;
                let found = line.char_indices().find(|(_, c)| {
                    units += c.len_utf16();
                    units > target
                });
                found.map_or(line.len(), |(byte, _)| byte)
            }
        };
        start + column
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

impl Range {
    pub fn to_bytes(self, text: &str, encoding: Encoding) -> ops::Range<usize> {
        let start = self.start.to_byte(text, encoding);
        start..self.end.to_byte(text, encoding).max(start)
    }
}

/// What a server can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub encoding: Encoding,
    pub completion: bool,
    /// Characters besides those of a word that ask for completions.
    pub triggers: Vec<String>,
    pub hover: bool,
    pub definition: bool,
    pub formatting: bool,
}

impl Capabilities {
    pub(crate) fn parse(result: &Value) -> Self {
        let server = &result["capabilities"];
        // A provider is `true` or an object with options.
        let has = |name: &str| !matches!(server[name], Value::Null | Value::Bool(false));
        let triggers = server["completionProvider"]["triggerCharacters"].as_array();
        Self {
            encoding: if server["positionEncoding"] == "utf-8" {
                Encoding::Utf8
            } else {
                Encoding::Utf16
            },
            completion: has("completionProvider"),
            triggers: triggers
                .into_iter()
                .flatten()
                .filter_map(|c| c.as_str().map(str::to_owned))
                .collect(),
            hover: has("hoverProvider"),
            definition: has("definitionProvider"),
            formatting: has("documentFormattingProvider"),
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
}

pub(crate) fn diagnostics(params: &Value) -> Vec<Diagnostic> {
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
            })
        })
        .collect()
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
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
    pub detail: String,
    /// What typed text is matched against.
    pub filter: String,
    pub sort: String,
    /// The text to insert, and what it replaces when that is not the word before the caret.
    pub insert: String,
    pub replace: Option<Range>,
    /// Changes elsewhere, such as an import.
    pub extra: Vec<TextEdit>,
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
    let default_range = &result["itemDefaults"]["editRange"];
    let mut items: Vec<_> = items
        .into_iter()
        .flatten()
        .filter_map(|item| completion(item, default_range))
        .collect();
    items.sort_by(|a, b| a.sort.cmp(&b.sort));
    Completions {
        items,
        incomplete: result["isIncomplete"] == true,
    }
}

fn completion(item: &Value, default_range: &Value) -> Option<Completion> {
    let string = |value: &Value| value.as_str().map(str::to_owned);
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
        extra: text_edits(&item["additionalTextEdits"]),
        label,
    })
}

/// Reads the answer to a hover request as Markdown.
pub fn hover_text(result: &Value) -> Option<String> {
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
    let text = text(&result["contents"]);
    (!text.trim().is_empty()).then_some(text)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub range: Range,
}

/// Reads the answer to a definition request.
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn at(line: u32, character: u32) -> Position {
        Position { line, character }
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
