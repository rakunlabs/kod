//! What servers add to the text for the reader, such as the types of variables and the names of
//! parameters. It takes space between the characters, but is not a part of the text.

use std::ops::Range;

use kod_lsp::Encoding;
use rune::{El, SpanBox, TextStyle, text};
use rune_kit::Kit;
use serde_json::{Value, json};

use super::{Doc, Purpose};
use crate::app::{App, DocId};
use crate::guides::{PAD_X, PAD_Y, find};

/// Larger texts have none, as they have to be laid out again for them.
const MAX_BYTES: usize = 512 * 1024;
/// Longer ones are cut off.
const MAX_CHARS: usize = 40;
/// The space in a hint at its sides, and around it.
const PADDING: f32 = 4.0;
const MARGIN: f32 = 2.0;

#[derive(Clone, Debug, PartialEq)]
struct Hint {
    at: usize,
    label: String,
}

#[derive(Default)]
pub struct Hints {
    /// In the order of the text, and only one at each place.
    all: Vec<Hint>,
    asked: Option<u64>,
}

fn small(style: TextStyle) -> TextStyle {
    TextStyle {
        size: style.size * 0.85,
        features: "",
        ..style
    }
}

fn width(label: &str, style: TextStyle) -> f32 {
    (rune::text::advance(label, small(style)) + 2.0 * (PADDING + MARGIN)).ceil()
}

impl Hints {
    pub fn ask_again(&mut self) {
        self.asked = None;
    }

    pub fn copy(&mut self, from: &Self) -> bool {
        let other = self.all != from.all;
        if other {
            self.all.clone_from(&from.all);
        }
        other
    }

    /// Keeps them at their places after an edit.
    pub fn follow(&mut self, moved: impl Fn(usize) -> usize) {
        for hint in &mut self.all {
            hint.at = moved(hint.at);
        }
        self.all.dedup_by_key(|hint| hint.at);
    }

    fn inside(&self, range: Range<usize>) -> &[Hint] {
        let first = self.all.partition_point(|hint| hint.at < range.start);
        let last = self.all.partition_point(|hint| hint.at < range.end);
        &self.all[first..last.max(first)]
    }
}

impl Doc {
    /// The space that hints take in a part of a line. One at the end of the part is not in it.
    pub fn hint_space(&self, range: Range<usize>, style: TextStyle) -> f32 {
        // Where lines break is not known with them, and nothing is drawn next to hidden text.
        if self.shape.wraps.get() || self.edit.has_concealed() {
            return 0.0;
        }
        let hints = self.hints.inside(range).iter();
        hints.map(|hint| width(&hint.label, style)).sum()
    }
}

impl App {
    /// Asks about the active document when its text is new.
    pub fn sync_hints(&mut self) {
        let on = self.config.settings.inlay_hints;
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        if doc.viewer.is_some() {
            return;
        }
        if !on || doc.edit.text.len() > MAX_BYTES {
            doc.hints = Hints::default();
            return;
        }
        let (id, revision) = (doc.id, doc.edit.content_revision());
        let quiet = self.doc(id).is_some_and(|doc| self.can_ask_much(doc));
        let Some(doc) = self.doc(id).filter(|_| quiet) else {
            return;
        };
        let asked = doc.hints.asked == Some(revision);
        let mut pending = self.lsp.pending.iter();
        if asked || pending.any(|own| matches!(own.purpose, Purpose::Hints { .. })) {
            return;
        }
        let asked = self.ask(
            id,
            "textDocument/inlayHint",
            |server| server.capabilities().is_some_and(|c| c.hints),
            Purpose::Hints { revision },
            |server, doc| {
                let text = &doc.edit.text;
                let end = kod_lsp::Position::from_byte(text, text.len(), server.encoding());
                json!({
                    "textDocument": { "uri": server.uri(doc) },
                    "range": { "start": { "line": 0, "character": 0 }, "end": end },
                })
            },
        );
        if let Some(doc) = self.doc_mut(id).filter(|_| asked) {
            doc.hints.asked = Some(revision);
        }
    }

    pub(super) fn hints_came(
        &mut self,
        id: DocId,
        revision: u64,
        result: &Value,
        encoding: Encoding,
    ) {
        let Some(doc) = self.doc_mut(id) else { return };
        if doc.edit.content_revision() != revision {
            return;
        }
        let mut all: Vec<Hint> = Vec::new();
        for (at, label) in kod_lsp::hints(result, &doc.edit.text, encoding) {
            let label = label.trim();
            // An empty line has no character that could make room.
            let line = doc.line(doc.line_at(at));
            if label.is_empty() || line.is_empty() {
                continue;
            }
            let mut short: String = label.chars().take(MAX_CHARS).collect();
            if short.len() < label.len() {
                short.push('…');
            }
            match all.last_mut().filter(|last| last.at == at) {
                Some(last) => last.label = format!("{} {short}", last.label),
                None => all.push(Hint { at, label: short }),
            }
        }
        doc.hints.all = all;
    }
}

/// Makes room for the hints in the text, and draws those in `lines`.
pub fn draw(editor: &mut El, app: &App, doc: &Doc, lines: &[usize], k: &Kit) {
    if doc.hints.all.is_empty() || doc.shape.wraps.get() || doc.edit.has_concealed() {
        return;
    }
    let style = doc.style(app.config.style);
    let content = &doc.edit.text;
    // By the character that makes the room, before and after it.
    let mut rooms: Vec<(Range<usize>, [f32; 2])> = Vec::new();
    for hint in &doc.hints.all {
        let space = width(&hint.label, style);
        let next = content[hint.at..].chars().next();
        let (range, side) = match next.filter(|next| !matches!(next, '\n' | '\r')) {
            Some(next) => (hint.at..hint.at + next.len_utf8(), 0),
            None => {
                let before = content[..hint.at].chars().next_back();
                let Some(before) = before.filter(|before| *before != '\n') else {
                    continue;
                };
                (hint.at - before.len_utf8()..hint.at, 1)
            }
        };
        match rooms.last_mut().filter(|(last, _)| *last == range) {
            Some((_, room)) => room[side] += space,
            None => {
                let mut room = [0.0; 2];
                room[side] = space;
                rooms.push((range, room));
            }
        }
    }
    if let Some(input) = find(editor, "input") {
        let own = std::mem::replace(input, rune::el());
        *input =
            own.span_boxes(rooms.into_iter().map(|(range, [left, right])| {
                (range, SpanBox::new().pad_x(left, right).radius(0.0))
            }));
    }
    let shown = lines.iter().flat_map(|&line| {
        let line = doc.line(line);
        doc.hints.inside(line.start..line.end + 1)
    });
    let labels = shown.filter_map(|hint| {
        let [x, y] = doc.position(hint.at, app.config.style)?;
        let font = small(style);
        let label = text(hint.label.clone())
            .font(font)
            .color(k.c.text_faint)
            .nowrap();
        let place = rune::row()
            .key(format!("hint-{}", hint.at))
            .pin(Some(PAD_X + x + MARGIN), Some(PAD_Y + y + 1.0), None, None)
            .h(style.line_height - 2.0)
            .px(PADDING)
            .center_y()
            .fill(k.c.layer_01)
            .inert()
            .a11y_hidden();
        Some(place.child(label))
    });
    let labels: Vec<_> = labels.collect();
    if let Some(pane) = find(editor, "code-pane") {
        // The text is the last one.
        let at = pane.children.len().saturating_sub(1);
        pane.children.splice(at..at, labels);
    }
}
