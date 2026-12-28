//! The lines where a program should stop.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kod_core::git::follow_lines;
use kod_rpc::Paths;
use rune::{Icon, Tx};
use rune_kit::Kit;
use rune_kit::code_editor::GutterMarker;
use serde_json::{Map, Value, json};

use super::Purpose;
use crate::app::{App, Doc, DocId};
use crate::files::moved_path;
use crate::picker::{PickerKind, Source};

static BREAKPOINT: Icon = Icon {
    name: "kod-breakpoint",
    view: 16.0,
    body: r#"<path d="M3.5 3.5H12.5V12.5H3.5Z" fill="currentColor"/>"#,
};
static CONDITION: Icon = Icon {
    name: "kod-breakpoint-condition",
    view: 16.0,
    body: r#"<path fill-rule="evenodd" d="M3.5 3.5H12.5V12.5H3.5ZM5.5 6V7.2H10.5V6ZM5.5 8.8V10H10.5V8.8Z" fill="currentColor"/>"#,
};
/// One that the debugger has no code for.
static UNKNOWN: Icon = Icon {
    name: "kod-breakpoint-unknown",
    view: 16.0,
    body: r#"<path d="M4 4H12V12H4Z" fill="none" stroke="currentColor"/>"#,
};
static HERE: Icon = Icon {
    name: "kod-here",
    view: 16.0,
    body: r#"<path d="M4 3L12.5 8L4 13Z" fill="currentColor"/>"#,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Breakpoint {
    line: usize,
    /// It only stops when this is true.
    condition: Option<String>,
    /// The debugger's number for it.
    id: Option<i64>,
    /// Whether the debugger has a place for it. `None` when there is no debugger.
    verified: Option<bool>,
}

#[derive(Default)]
struct File {
    /// By line.
    points: Vec<Breakpoint>,
    /// The text that the lines are for, once it is open, and its revision.
    text: Option<(u64, String)>,
}

#[derive(Default)]
pub struct Breakpoints(BTreeMap<PathBuf, File>);

impl Breakpoints {
    /// Reads what [`Self::to_state`] gives.
    pub fn from_state(state: &Value) -> Self {
        let files = state.as_object().into_iter().flatten();
        let files = files.map(|(path, points)| {
            let points = points.as_array().into_iter().flatten();
            let points = points.filter_map(|point| {
                Some(Breakpoint {
                    line: usize::try_from(point["line"].as_u64()?).ok()?,
                    condition: point["condition"].as_str().map(str::to_owned),
                    ..Breakpoint::default()
                })
            });
            let file = File {
                points: points.collect(),
                text: None,
            };
            (PathBuf::from(path), file)
        });
        Self(files.collect())
    }

    fn to_state(&self) -> Value {
        let files = self.0.iter().map(|(path, file)| {
            let points = file.points.iter().map(|point| match &point.condition {
                Some(condition) => json!({ "line": point.line, "condition": condition }),
                None => json!({ "line": point.line }),
            });
            (path.to_string_lossy().into_owned(), points.collect())
        });
        Value::Object(files.collect::<Map<_, _>>())
    }

    /// Follows a file or a folder that got another path.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        let all = std::mem::take(&mut self.0);
        let moved = all.into_iter().map(|(path, file)| {
            let new = moved_path(&path, from, to);
            (new.unwrap_or(path), file)
        });
        self.0 = moved.collect();
    }

    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.0.keys().map(PathBuf::as_path)
    }

    /// What to send for a file. It replaces all of its breakpoints.
    pub fn request(&self, file: &Path, paths: &Paths) -> Value {
        let points = self.0.get(file).into_iter().flat_map(|file| &file.points);
        let points = points.map(|point| {
            let mut wanted = json!({ "line": point.line + 1 });
            if let Some(condition) = &point.condition {
                wanted["condition"] = condition.as_str().into();
            }
            wanted
        });
        json!({
            "source": {
                "name": file.file_name().unwrap_or_default().to_string_lossy(),
                "path": paths.to_program(file),
            },
            "breakpoints": points.collect::<Vec<_>>(),
        })
    }

    /// Reads the answer to [`Self::request`], which is in the same order.
    pub fn confirmed(&mut self, file: &Path, body: &Value) {
        let answers = body["breakpoints"].as_array().into_iter().flatten();
        if let Some(file) = self.0.get_mut(file) {
            for (point, answer) in file.points.iter_mut().zip(answers) {
                point.id = answer["id"].as_i64();
                point.verified = Some(answer["verified"] == true);
            }
        }
    }

    /// Reads news about one breakpoint.
    pub fn changed(&mut self, news: &Value) {
        let id = news["id"].as_i64();
        let mut points = self.0.values_mut().flat_map(|file| &mut file.points);
        if let Some(point) = points.find(|point| id.is_some() && point.id == id) {
            point.verified = Some(news["verified"] == true);
        }
    }

    pub fn forget_session(&mut self) {
        for point in self.0.values_mut().flat_map(|file| &mut file.points) {
            point.id = None;
            point.verified = None;
        }
    }
}

impl App {
    /// Moves the breakpoints with their lines. Returns whether some have moved.
    pub fn sync_breakpoints(&mut self) -> bool {
        let mut moved = false;
        for doc in &self.docs {
            let path = doc.path.as_ref();
            let Some(file) = path.and_then(|path| self.debug.breakpoints.0.get_mut(path)) else {
                continue;
            };
            let revision = doc.edit.content_revision();
            if let Some((old, text)) = &file.text {
                if *old == revision {
                    continue;
                }
                let lines: Vec<_> = file.points.iter().map(|point| point.line).collect();
                let now = follow_lines(text, &doc.edit.text, &lines);
                let mut now = now.into_iter();
                file.points.retain_mut(|point| match now.next().flatten() {
                    Some(line) => {
                        moved |= point.line != line;
                        point.line = line;
                        true
                    }
                    None => {
                        moved = true;
                        false
                    }
                });
                file.points.dedup_by_key(|point| point.line);
            }
            file.text = Some((revision, doc.edit.text.clone()));
        }
        moved
    }

    pub fn toggle_breakpoint(&mut self, id: DocId, line: usize) {
        self.change_breakpoint(id, |points| {
            match points.binary_search_by_key(&line, |point| point.line) {
                Ok(at) => drop(points.remove(at)),
                Err(at) => points.insert(
                    at,
                    Breakpoint {
                        line,
                        ..Breakpoint::default()
                    },
                ),
            }
        });
    }

    fn change_breakpoint(&mut self, id: DocId, change: impl FnOnce(&mut Vec<Breakpoint>)) {
        let Some(doc) = self.docs.iter().find(|doc| doc.id == id) else {
            return;
        };
        let Some(path) = doc.path.clone() else {
            self.notice = Some("Save the file first".into());
            return;
        };
        let text = (doc.edit.content_revision(), doc.edit.text.clone());
        self.sync_breakpoints();
        let file = self.debug.breakpoints.0.entry(path.clone()).or_default();
        file.text = Some(text);
        change(&mut file.points);
        if let Some(session) = &mut self.debug.session {
            let arguments = self.debug.breakpoints.request(&path, &session.paths);
            session.ask("setBreakpoints", arguments, Purpose::Breakpoints(path));
        }
        self.debug
            .breakpoints
            .0
            .retain(|_, file| !file.points.is_empty());
        self.keep_breakpoints();
    }

    /// Keeps the breakpoints for the next start.
    pub fn keep_breakpoints(&mut self) {
        let state = self.debug.breakpoints.to_state();
        self.save_state("breakpoints", state);
    }

    pub fn ask_condition(&mut self, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let line = doc.edit.line_of_byte(doc.edit.focus);
        let path = doc.path.as_ref();
        let file = path.and_then(|path| self.debug.breakpoints.0.get(path));
        let mut points = file.into_iter().flat_map(|file| &file.points);
        let condition = points.find(|point| point.line == line);
        let condition = condition.and_then(|point| point.condition.clone());
        let condition = condition.unwrap_or_default();
        self.open_picker_with(PickerKind::Condition, Source::None, &condition, tx);
    }

    /// Makes the breakpoint at the caret stop only when `condition` is true.
    pub fn set_condition(&mut self, condition: String) {
        let Some(doc) = self.active_doc() else { return };
        let (id, line) = (doc.id, doc.edit.line_of_byte(doc.edit.focus));
        let new = Breakpoint {
            line,
            condition: (!condition.is_empty()).then_some(condition),
            ..Breakpoint::default()
        };
        self.change_breakpoint(id, |points| {
            match points.binary_search_by_key(&line, |point| point.line) {
                Ok(at) => points[at] = new,
                Err(at) => points.insert(at, new),
            }
        });
    }
}

/// What to draw next to the line numbers.
pub fn marks(app: &App, doc: &Doc, k: &Kit) -> Vec<GutterMarker> {
    let Some(path) = &doc.path else {
        return Vec::new();
    };
    let file = app.debug.breakpoints.0.get(path);
    let points = file.into_iter().flat_map(|file| &file.points);
    let mut marks: Vec<_> = points
        .map(|point| {
            let known = point.verified != Some(false);
            let glyph = match point.condition {
                _ if !known => &UNKNOWN,
                Some(_) => &CONDITION,
                None => &BREAKPOINT,
            };
            let help = match &point.condition {
                _ if !known => "The debugger has no code for this line".to_owned(),
                Some(condition) => format!("Stops when {condition}"),
                None => "Breakpoint".to_owned(),
            };
            GutterMarker::new(format!("break-{}", point.line), point.line, glyph)
                .color(k.c.danger.icon)
                .label("Breakpoint")
                .help(help)
        })
        .collect();
    let session = app.debug.session.as_ref();
    if let Some((line, last)) = session.and_then(|session| session.line_in(path)) {
        let color = if last {
            k.c.warning.icon
        } else {
            k.c.text_muted
        };
        let here = GutterMarker::new("here", line, &HERE);
        marks.push(here.color(color).label("The program is here").priority(1));
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_and_sends_breakpoints() {
        let state = json!({ "/a": [{ "line": 2 }, { "line": 5, "condition": "x > 1" }] });
        let mut all = Breakpoints::from_state(&state);
        assert_eq!(all.to_state(), state);
        let sent = all.request(Path::new("/a"), &Paths::Local);
        let points = json!([{ "line": 3 }, { "line": 6, "condition": "x > 1" }]);
        assert_eq!(sent["breakpoints"], points);
        let answer =
            json!({ "breakpoints": [{ "id": 1, "verified": false }, { "verified": true }]});
        all.confirmed(Path::new("/a"), &answer);
        let verified = |all: &Breakpoints| {
            let points = all.0[Path::new("/a")].points.iter();
            points.map(|point| point.verified).collect::<Vec<_>>()
        };
        assert_eq!(verified(&all), [Some(false), Some(true)]);
        all.changed(&json!({ "id": 1, "verified": true }));
        assert_eq!(verified(&all), [Some(true), Some(true)]);
        all.forget_session();
        assert_eq!(verified(&all), [None, None]);
    }
}
