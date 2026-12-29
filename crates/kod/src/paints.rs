//! Parts of a text that agents color, to show them to the user.

use std::ops::Range;
use std::time::{Duration, Instant};

use rune::{Color, TextHighlight, Tx};
use rune_kit::Kit;

use crate::app::{App, Doc, DocId};
use crate::shared::{Hunk, difference, moved_range};

/// How long the changes of an agent are marked.
pub const FRESH: Duration = Duration::from_secs(4);
/// The place that was last shown to the user.
const SHOWN_KEY: &str = "shown-mark";

#[derive(Clone, Debug, PartialEq)]
pub struct Paint {
    pub range: Range<usize>,
    pub background: Option<Color>,
    pub color: Option<Color>,
    /// Shown after the first line.
    pub note: Option<String>,
    pub until: Option<Instant>,
}

#[derive(Clone, Default, PartialEq)]
pub struct Paints {
    all: Vec<Paint>,
    shown: usize,
    /// The text that they are about. Only kept while there are any.
    text: String,
}

impl Paints {
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    pub fn add(&mut self, paint: Paint, text: &str) {
        if self.all.is_empty() {
            text.clone_into(&mut self.text);
        }
        self.all.push(paint);
    }

    /// Keeps them on their text. `text` is the new one.
    pub fn follow(&mut self, hunks: &[Hunk], text: &str) {
        if self.all.is_empty() {
            return;
        }
        self.all.retain_mut(|paint| {
            paint.range = moved_range(&paint.range, hunks);
            !paint.range.is_empty()
        });
        text.clone_into(&mut self.text);
    }

    /// Removes those whose time is over. Returns whether there were any.
    fn fade(&mut self) -> bool {
        let count = self.all.len();
        let now = Instant::now();
        self.all
            .retain(|paint| paint.until.is_none_or(|until| until > now));
        self.all.len() != count
    }

    /// The lines with a note, what it says, and its color.
    pub fn notes(&self, doc: &Doc) -> impl Iterator<Item = (usize, String, Option<Color>)> {
        let mut notes: Vec<(usize, String, Option<Color>)> = Vec::new();
        for paint in &self.all {
            let Some(note) = &paint.note else { continue };
            let line = doc.line_at(paint.range.start);
            match notes.iter_mut().find(|(other, ..)| *other == line) {
                Some((_, all, _)) => *all += &format!(" · {note}"),
                None => {
                    let color = paint.background.map(|color| Color { a: 1.0, ..color });
                    notes.push((line, note.clone(), color));
                }
            }
        }
        notes.into_iter()
    }
}

impl Doc {
    /// Keeps the colors on their text after the user has changed it.
    pub fn follow_paints(&mut self) {
        if !self.paints.is_empty()
            && let Some(hunk) = difference(&self.paints.text, &self.edit.text)
        {
            self.paints.follow(&[hunk], &self.edit.text);
        }
    }
}

impl App {
    pub fn clear_paints(&mut self) {
        for doc in &mut self.docs {
            doc.paints = Paints::default();
        }
    }

    pub fn fade_paints(&mut self) {
        for doc in &mut self.docs {
            doc.paints.fade();
        }
    }

    /// Shows a place to the user, whose caret stays where it is.
    pub fn show_place(&mut self, id: DocId, range: Range<usize>, tx: &mut Tx) {
        self.activate(id);
        let Some(doc) = self.doc_mut(id) else { return };
        doc.paints.shown = range.start;
        doc.show_folded(range);
        self.terminals.maximized = false;
        self.focus_editor(tx);
        tx.scroll_center_unless_visible_in_instant(self.editor_key(id), SHOWN_KEY);
    }
}

/// Text on a background that hides what the theme has behind it needs another color than the
/// theme's.
fn readable(on: Color) -> Color {
    if on.contrast(Color::WHITE) > on.contrast(Color::BLACK) {
        Color::WHITE
    } else {
        Color::BLACK
    }
}

pub fn marks(doc: &Doc, k: &Kit) -> Vec<TextHighlight> {
    let text = &doc.edit.text;
    let shown = text.floor_char_boundary(doc.paints.shown);
    let shown = TextHighlight::caret(shown, Color::TRANSPARENT).key(SHOWN_KEY);
    let marks = doc.paints.all.iter().map(|paint| {
        let plain = paint.color.is_none() && paint.background.is_none();
        let default = plain.then(|| k.c.text_accent.alpha(0.3));
        let background = paint.background.or(default);
        let mark = TextHighlight::new(
            paint.range.clone(),
            background.unwrap_or(Color::TRANSPARENT),
        );
        let hides = background.filter(|color| color.a > 0.6);
        match paint.color.or(hides.map(readable)) {
            Some(color) => mark.color(color).radius(0.0),
            None => mark.radius(0.0),
        }
    });
    marks.chain([shown]).collect()
}
