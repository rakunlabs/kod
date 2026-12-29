//! Lines so long that laying them out would block the window, as in minified files. Only the part
//! around the caret is drawn. The text itself stays whole.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use rune::edit::Caret;
use rune::{El, TextStyle, Tx};

use crate::app::{App, Doc};
use crate::guides::{PAD_X, PAD_Y, TAB, find};

/// Longer lines are drawn in part.
const MAX_LINE: usize = 10_000;
/// Measuring a longer text takes too long.
pub const MAX_WIDTH: usize = 2000;
/// The part moves in steps of this many bytes, so that it stays put while the caret is near.
const STEP: usize = 3_000;

#[derive(Default)]
pub struct LongLines {
    /// The text that was last looked at.
    revision: Option<u64>,
    /// The long lines, without their line breaks.
    lines: Vec<Range<usize>>,
    /// The line of the caret and the part of it that is drawn.
    near: Option<(usize, usize)>,
    /// Something should be hidden now.
    hides: bool,
    /// Where the text is in the window.
    rect: Rc<Cell<Option<[f32; 4]>>>,
}

impl LongLines {
    pub fn near(&self) -> Option<(usize, usize)> {
        self.near
    }
}

impl Doc {
    /// Hides what is far from the caret in long lines. Returns whether another part is shown.
    pub fn hide_long_lines(&mut self) -> bool {
        let revision = self.edit.content_revision();
        let known = self.long.revision == Some(revision);
        let same = known && self.long.hides == self.edit.has_concealed();
        if !known {
            let mut start = 0;
            let lines = self.edit.text.split('\n').map(|line| {
                let range = start..start + line.len();
                start = range.end + 1;
                range
            });
            self.long.lines = lines.filter(|line| line.len() > MAX_LINE).collect();
            self.long.revision = Some(revision);
        }
        let caret = self.edit.focus;
        let lines = self.long.lines.iter().enumerate();
        let mut near = lines.filter(|(_, line)| (line.start..=line.end).contains(&caret));
        let near = near
            .next()
            .map(|(index, line)| (index, (caret - line.start) / STEP));
        let moved = self.long.near != near && !(near.is_none() && same);
        if same && !moved {
            return false;
        }
        if self.long.lines.is_empty() && !self.edit.has_concealed() {
            self.long.near = None;
            self.long.hides = false;
            return false;
        }
        self.long.near = near;
        let text = &self.edit.text;
        let hidden = self
            .long
            .lines
            .iter()
            .enumerate()
            .flat_map(|(index, line)| {
                let step = near.map_or(0, |(own, step)| if own == index { step } else { 0 });
                let from = line.start + step.saturating_sub(1) * STEP;
                let from = text.floor_char_boundary(from);
                let to = text.floor_char_boundary((from + 3 * STEP).min(line.end));
                [line.start..from, to..line.end]
            });
        let hidden: Vec<_> = hidden.filter(|range| !range.is_empty()).collect();
        self.long.hides = !hidden.is_empty();
        if self.edit.has_extra_carets() {
            // They can't be where nothing is drawn.
            let is_drawn = |caret: &Caret| {
                let is_in = |at: usize| hidden.iter().any(|h| h.start < at && at < h.end);
                !is_in(caret.anchor) && !is_in(caret.focus)
            };
            let mut others = self.edit.carets();
            let own = others.remove(0);
            if !others.iter().all(is_drawn) {
                self.edit
                    .set_carets(own, others.into_iter().filter(is_drawn));
            }
        }
        self.edit.set_concealed(hidden);
        moved
    }

    /// Has to run before the caret is moved or the text is changed from here, because the editor
    /// moves carets and edits out of what is hidden. [`Self::hide_long_lines`] hides it again.
    pub fn show_long_lines(&mut self) {
        if self.edit.has_concealed() {
            self.edit.clear_concealed();
        }
    }

    /// Whether the editor can't be asked where things are.
    #[cfg(test)]
    pub fn hides(&self) -> bool {
        self.edit.has_concealed()
    }

    /// The bytes of a line that are drawn.
    pub fn drawn(&self, line: Range<usize>) -> Range<usize> {
        let hidden = self.edit.concealed();
        let first = hidden.partition_point(|hidden| hidden.end <= line.start);
        let mut drawn = line.clone();
        for hidden in hidden[first..].iter().take_while(|h| h.start < line.end) {
            if hidden.start <= line.start {
                drawn.start = hidden.end;
            } else {
                drawn.end = hidden.start;
            }
        }
        drawn
    }

    /// Where the text is in the window.
    pub fn text_rect(&self) -> Option<[f32; 4]> {
        self.long.rect.get()
    }

    /// Where a byte is in the text, in points.
    pub fn position(&self, byte: usize, style: TextStyle) -> Option<[f32; 2]> {
        // A mark of a linter can be inside of a character after an edit.
        let byte = self.edit.text.floor_char_boundary(byte);
        let (row, range) = self.row_of(&self.rows(style), byte);
        let y = row as f32 * style.line_height;
        let before = &self.edit.text[range.start..byte.clamp(range.start, range.end)];
        if before.len() <= MAX_WIDTH {
            let hints = self.hint_space(range.start..byte, style);
            return Some([width(before, style) + hints, y]);
        }
        // Measuring it takes too long, so all characters are taken to be as wide as this one.
        let width = rune::text::advance("0", style);
        let columns = before.chars().fold(0, |at, char| match char {
            '\t' => (at / TAB + 1) * TAB,
            _ => at + 1,
        });
        Some([columns as f32 * width, y])
    }
}

/// The width of the start of a line.
pub fn width(text: &str, style: TextStyle) -> f32 {
    let tab = rune::text::advance("0", style) * TAB as f32;
    let mut parts = text.split('\t');
    let first = parts.next().unwrap_or_default();
    parts.fold(rune::text::advance(first, style), |at, part| {
        // A little is lost in the sum, which must not lead to the tab before.
        ((at + 0.01) / tab).floor() * tab + tab + rune::text::advance(part, style)
    })
}

/// Finds out where the text is. The editor can tell too, but lays out all of the text again for
/// that after each change.
pub fn watch(editor: &mut El, doc: &Doc) {
    let rect = Rc::clone(&doc.long.rect);
    let wraps = doc.shape.wraps.get();
    // The editor itself watches the text in it.
    if let Some(pane) = find(editor, "code-pane") {
        let own = std::mem::replace(pane, rune::el());
        *pane = own.on_layout_any_exact(move |[x, y, width, height], tx| {
            let width = (width - 2.0 * PAD_X).max(0.0);
            let at = [x + PAD_X, y + PAD_Y, width, height - 2.0 * PAD_Y];
            let old = rect.replace(Some(at));
            // Another width wraps the lines at other places.
            if !wraps || old.is_some_and(|old| old[2] == width) {
                tx.live_only();
            }
        });
    }
    let layout = doc.layout.clone();
    if let Some(viewport) = find(editor, "scroll") {
        let own = std::mem::replace(viewport, rune::el());
        *viewport = own.chain_scroll_offset(move |at| layout.set_scroll_offset(at.offset));
    }
}

impl App {
    /// Shows the part of a long line that the caret has moved to.
    pub fn sync_long_lines(&mut self, tx: &mut Tx) -> bool {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return false;
        };
        let moved = doc.hide_long_lines();
        if moved {
            self.reveal_caret(tx);
        }
        moved
    }
}
