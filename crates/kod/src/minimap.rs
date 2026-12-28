//! The small picture of the whole text at the right of the editor.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use kod_core::git::{Change, ChangeKind};
use rune::{Color, Cx, Drag, El, ImageFilter, Phase, Pixels, TextEdit, Tx, col, el};
use rune_kit::Kit;
use rune_kit::syntax::{Highlight, Highlighter, SyntaxTheme};

use crate::app::{App, Doc, editor_key, scroll_key};
use crate::columns;

pub const WIDTH: f32 = 100.0;
/// The height of a line in points. The last one stays empty.
const PITCH: usize = 3;
/// Changed lines have a mark this wide at the left.
const MARK: usize = 3;
const OPACITY: f32 = 0.65;
/// The text is highlighted in blocks of this many lines, so that scrolling can reuse them.
const BLOCK: usize = 500;
/// Text with very long lines gets no colors.
const MAX_HIGHLIGHT: usize = 256 * 1024;

#[derive(PartialEq)]
struct Drawn {
    revision: u64,
    lines: Range<usize>,
    theme: SyntaxTheme,
    text: Color,
    changes: Rc<[Change]>,
    tab: usize,
}

struct Colors {
    revision: u64,
    theme: SyntaxTheme,
    block: usize,
    /// Where the highlighted text starts.
    from: usize,
    highlights: Rc<[Highlight]>,
}

/// The picture as last drawn.
#[derive(Default)]
pub struct Minimap {
    picture: RefCell<Option<(Drawn, Pixels)>>,
    colors: RefCell<Option<Colors>>,
}

/// Where things are, in points.
#[derive(Clone, Copy)]
struct Geometry {
    first: usize,
    slider: f32,
    slider_height: f32,
    line_height: f32,
    height: f32,
    max_scroll: f32,
    /// How far the text scrolls for each point the slider moves.
    ratio: f32,
}

impl Geometry {
    fn new(lines: usize, scroll: f32, line_height: f32, height: f32) -> Self {
        let pitch = PITCH as f32;
        let max_scroll = (lines as f32 * line_height - height).max(0.0);
        let at = if max_scroll > 0.0 {
            (scroll / max_scroll).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let content = lines as f32 * pitch;
        let first = (at * (content - height).max(0.0) / pitch) as usize;
        let slider_height = (height / line_height * pitch).min(height);
        let room = (content.min(height) - slider_height).max(0.0);
        Self {
            first,
            slider: at * room,
            slider_height,
            line_height,
            height,
            max_scroll,
            ratio: if room > 0.0 { max_scroll / room } else { 0.0 },
        }
    }

    /// The scroll position that puts the line at `y` in the middle.
    fn scroll_to(&self, y: f32) -> f32 {
        let line = self.first as f32 + y / PITCH as f32;
        line * self.line_height - self.height / 2.0
    }
}

pub fn view(
    app: &App,
    doc: &Doc,
    height: f32,
    theme: SyntaxTheme,
    cx: &mut Cx<App>,
    k: &Kit,
) -> El {
    let id = doc.id;
    let editor = editor_key(id);
    // Reading where the text is makes the view follow the scrolling.
    let text = cx.window_layout_in_with(&editor, "body", |rect| rect[1].round());
    let top = cx.window_layout_with("editor-area", |rect| rect[1].round());
    let scroll = match (text, top) {
        (Some(text), Some(top)) => (top - text).max(0.0),
        _ => doc.layout.scroll_offset()[1],
    };
    let lines = doc.edit.line_of_byte(doc.edit.text.len()) + 1;
    let at = Geometry::new(lines, scroll, app.config.style.line_height, height);
    let shown = (height / PITCH as f32).ceil() as usize;
    let drawn = Drawn {
        revision: doc.edit.content_revision(),
        lines: at.first..(at.first + shown).min(lines),
        theme,
        text: k.c.text_base,
        changes: Rc::clone(&doc.changes),
        tab: usize::from(doc.indent().width),
    };
    let rows = drawn.lines.len() * PITCH;
    let pixels = doc.minimap.picture(doc, drawn, k);

    let slider = el()
        .key("minimap-slider")
        .pin(Some(0.0), Some(at.slider), Some(0.0), None)
        .h(at.slider_height)
        .fill(k.c.hover);
    col()
        .key("minimap")
        .label("Minimap")
        .w(WIDTH)
        .h(height)
        .clip_rounded(0.0)
        .fill(k.c.page)
        .child(
            el().key("minimap-picture")
                .w(WIDTH)
                .h(rows as f32)
                .pixels(&pixels)
                .image_filter(ImageFilter::Nearest)
                .a11y_hidden(),
        )
        .child(slider)
        .on_wheel(move |_: &mut App, wheel, tx| {
            let zooms = wheel.mods.primary();
            if !zooms {
                tx.forward_wheel_to(scroll_key(id));
            }
            !zooms
        })
        .on_drag(move |app: &mut App, drag: &mut Drag, tx: &mut Tx| {
            let Some(doc) = app.doc(id) else { return };
            let [x, y] = doc.layout.scroll_offset();
            let to = match drag.phase {
                Phase::Down => {
                    let on_slider = (at.slider..at.slider + at.slider_height).contains(&drag.y);
                    let to = if on_slider { y } else { at.scroll_to(drag.y) };
                    drag.data = to.clamp(0.0, at.max_scroll);
                    drag.data
                }
                Phase::Move => drag.data + drag.dy * at.ratio,
                Phase::Up => return,
            };
            tx.scroll_to_instant(scroll_key(id), x, to.clamp(0.0, at.max_scroll));
        })
}

impl Minimap {
    fn picture(&self, doc: &Doc, wanted: Drawn, k: &Kit) -> Pixels {
        let mut picture = self.picture.borrow_mut();
        if let Some((drawn, pixels)) = &*picture
            && *drawn == wanted
        {
            return pixels.clone();
        }
        let (from, highlights) = self.highlights(doc, &wanted);
        let pixels = draw(&doc.edit, &wanted, from, &highlights, k);
        *picture = Some((wanted, pixels.clone()));
        pixels
    }

    fn highlights(&self, doc: &Doc, wanted: &Drawn) -> (usize, Rc<[Highlight]>) {
        let block = wanted.lines.start / BLOCK;
        let mut colors = self.colors.borrow_mut();
        if let Some(old) = &*colors
            && (old.revision, old.block) == (wanted.revision, block)
            && old.theme == wanted.theme
        {
            return (old.from, Rc::clone(&old.highlights));
        }
        let edit = &doc.edit;
        // It starts a block earlier, for comments that begin above.
        let from = edit.line_range(block.saturating_sub(1) * BLOCK).start;
        let last = edit.line_of_byte(edit.text.len());
        let to = edit.line_range((block + 3) * BLOCK).end;
        let to = if (block + 3) * BLOCK >= last {
            edit.text.len()
        } else {
            to
        };
        let language = doc.language.as_ref();
        let language = language.and_then(|language| language.highlight.as_deref());
        let highlights = if let Some(columns) = &doc.columns {
            columns::highlight(&edit.text[from..to], columns.separator, &wanted.theme).into()
        } else if language.is_some() && to - from <= MAX_HIGHLIGHT {
            Highlighter::builtin().highlight(language, &edit.text[from..to])
        } else {
            Rc::new([])
        };
        *colors = Some(Colors {
            revision: wanted.revision,
            theme: wanted.theme,
            block,
            from,
            highlights: Rc::clone(&highlights),
        });
        (from, highlights)
    }
}

pub fn bytes(color: Color, opacity: f32) -> [u8; 4] {
    let color = color.alpha(color.a * opacity).hex();
    let value = u32::from_str_radix(color.trim_start_matches('#'), 16);
    value.unwrap_or_default().to_be_bytes()
}

pub fn change_color(kind: ChangeKind, k: &Kit) -> Color {
    match kind {
        ChangeKind::Added => k.c.success.fg,
        ChangeKind::Modified => k.c.info.fg,
        ChangeKind::Deleted => k.c.danger.fg,
    }
}

fn draw(edit: &TextEdit, wanted: &Drawn, from: usize, highlights: &[Highlight], k: &Kit) -> Pixels {
    let width = WIDTH as usize;
    let mut rgba = vec![0; width * wanted.lines.len() * PITCH * 4];
    let mut set = |x: usize, row: usize, color: [u8; 4]| {
        let at = (row * width + x) * 4;
        rgba[at..at + 4].copy_from_slice(&color);
    };
    let plain = bytes(wanted.text, OPACITY);
    let start = edit.line_range(wanted.lines.start).start;
    let mut next = highlights.partition_point(|(range, _)| from + range.end <= start);
    for (index, line) in wanted.lines.clone().enumerate() {
        let range = edit.line_range(line);
        let mut x = MARK + 2;
        for (offset, char) in edit.text[range.clone()].char_indices() {
            if x >= width {
                break;
            }
            if char == '\t' {
                x += wanted.tab.max(1);
                continue;
            }
            if !char.is_whitespace() {
                let byte = range.start + offset;
                while highlights
                    .get(next)
                    .is_some_and(|(range, _)| from + range.end <= byte)
                {
                    next += 1;
                }
                let color = match highlights.get(next) {
                    Some((range, paint)) if from + range.start <= byte => {
                        bytes(wanted.theme.paint(*paint), OPACITY)
                    }
                    _ => plain,
                };
                for row in 0..PITCH - 1 {
                    set(x, index * PITCH + row, color);
                }
            }
            x += 1;
        }
    }
    for change in wanted.changes.iter() {
        let color = bytes(change_color(change.kind, k), 1.0);
        let end = change.lines.end.max(change.lines.start + 1);
        let shown = change.lines.start.max(wanted.lines.start)..end.min(wanted.lines.end);
        for line in shown {
            for row in 0..PITCH {
                for x in 0..MARK {
                    set(x, (line - wanted.lines.start) * PITCH + row, color);
                }
            }
        }
    }
    Pixels::from_rgba(width as u32, (wanted.lines.len() * PITCH) as u32, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slider_goes_from_end_to_end() {
        let at = |scroll| Geometry::new(10_000, scroll, 20.0, 600.0);
        assert_eq!((at(0.0).first, at(0.0).slider), (0, 0.0));
        let end = at(10_000.0 * 20.0 - 600.0);
        assert_eq!(end.first, 10_000 - 200);
        assert_eq!(end.slider + end.slider_height, 600.0);
        // A short text doesn't fill the height.
        let short = Geometry::new(60, 600.0, 20.0, 600.0);
        assert_eq!((short.first, short.slider), (0, 90.0));
        assert_eq!(Geometry::new(3, 0.0, 20.0, 600.0).ratio, 0.0);
    }
}
