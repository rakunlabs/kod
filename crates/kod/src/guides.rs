//! What is drawn around the text itself: colors for the indentation, signs for line ends, who
//! last changed a line, and the lines that say what the text at the top is in.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use kod_core::outline::{Indents, columns};
use kod_lang::IndentStyle;
use rune::{Color, Cx, El, TextStyle, Tx, col, el, row, text};
use rune_kit::Kit;
use rune_kit::syntax::SyntaxTheme;

use crate::app::{App, Doc, editor_key, scroll_key};
use crate::colors;
use crate::conflicts;
use crate::runs;

/// The space that the editor leaves around the text, and next to the line numbers.
pub const PAD_Y: f32 = 8.0;
pub const PAD_X: f32 = 10.0;
/// Tabs are always drawn this wide.
pub const TAB: usize = 4;
/// So many lines out of view are ready when the text scrolls.
const AROUND: usize = 20;
const MAX_LEVELS: usize = 40;
/// Measuring longer lines would make scrolling slow.
const MAX_LINE: usize = 2000;
/// Larger texts have no lines that stay in view.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Larger texts are drawn without ligatures.
const MAX_LIGATURES: usize = 48 * 1024;
const MAX_STUCK: usize = 5;

/// Those of the extension indent-rainbow.
const COLORS: [(u8, u8, u8); 4] = [
    (255, 255, 64),
    (127, 255, 127),
    (255, 127, 255),
    (79, 236, 236),
];

/// What was last read from a text. Finding a line without this goes through all of the text.
#[derive(Default)]
pub struct Outline {
    indents: RefCell<Option<(u64, Rc<Indents>)>>,
    /// Where the lines start.
    starts: RefCell<Option<(u64, Rc<[usize]>)>>,
}

fn known<T: ?Sized>(
    cache: &RefCell<Option<(u64, Rc<T>)>>,
    revision: u64,
    read: impl FnOnce() -> Rc<T>,
) -> Rc<T> {
    let mut cache = cache.borrow_mut();
    match &*cache {
        Some((old, known)) if *old == revision => Rc::clone(known),
        _ => {
            let new = read();
            *cache = Some((revision, Rc::clone(&new)));
            new
        }
    }
}

impl Doc {
    fn indents(&self) -> Rc<Indents> {
        known(&self.outline.indents, self.edit.content_revision(), || {
            Rc::new(Indents::new(&self.edit.text, TAB))
        })
    }

    fn starts(&self) -> Rc<[usize]> {
        known(&self.outline.starts, self.edit.content_revision(), || {
            let ends = self.edit.text.match_indices('\n');
            std::iter::once(0)
                .chain(ends.map(|(at, _)| at + 1))
                .collect()
        })
    }

    pub fn line_at(&self, byte: usize) -> usize {
        self.starts().partition_point(|&start| start <= byte) - 1
    }

    pub fn line_count(&self) -> usize {
        self.starts().len()
    }

    /// The bytes of a line, without the line break. An empty range at the end when there is no
    /// such line.
    pub fn line(&self, line: usize) -> Range<usize> {
        let starts = self.starts();
        let end = self.edit.text.len();
        let start = starts.get(line).copied().unwrap_or(end);
        start..starts.get(line + 1).map_or(end, |next| next - 1)
    }

    /// The character at a place in the window, and whether the place is on it rather than next to
    /// the line.
    pub fn byte_at(&self, [x, y]: [f32; 2], style: TextStyle) -> Option<(usize, bool)> {
        let [left, top, ..] = self.text_rect()?;
        let (x, row) = (x - left, (y - top) / style.line_height);
        let line = self.line((row.max(0.0) as usize).min(self.line_count() - 1));
        let text = self.edit.text[line.clone()].trim_end_matches('\r');
        let end = line.start + text.len();
        if text.len() > MAX_LINE {
            // Measuring it takes too long. Nearly all characters are as wide as this one.
            let column = (x / rune::text::advance("0", style)).max(0.0) as usize;
            let drawn = self.drawn(line.start..end);
            let found = self.edit.text[drawn.clone()].char_indices().nth(column);
            return Some(found.map_or((drawn.end, false), |(at, _)| (drawn.start + at, true)));
        }
        let starts = |byte: usize| self.position(byte, style).map(|[x, _]| x);
        if starts(end)? <= x {
            return Some((end, false));
        }
        let bytes: Vec<_> = text.char_indices().map(|(at, _)| line.start + at).collect();
        // The last character that starts before the place.
        let after = bytes.partition_point(|&at| starts(at).is_some_and(|start| start <= x));
        let byte = bytes.get(after.saturating_sub(1)).copied();
        Some((byte.unwrap_or(line.start), x >= 0.0 && row >= 0.0))
    }

    /// How to draw the text. All of it is laid out again after each change, which takes many times
    /// longer when characters can be drawn as one.
    pub fn style(&self, style: TextStyle) -> TextStyle {
        if self.edit.text.len() > MAX_LIGATURES {
            TextStyle {
                features: "",
                ..style
            }
        } else {
            style
        }
    }
}

/// The element with a key, somewhere in `of`.
pub fn find<'a>(of: &'a mut El, key: &str) -> Option<&'a mut El> {
    if of.key_ref() == Some(key) {
        return Some(of);
    }
    of.children.iter_mut().find_map(|child| find(child, key))
}

/// Puts the drawings behind the text. They are a part of what scrolls.
pub fn draw(editor: &mut El, app: &App, doc: &Doc, scroll: f32, height: f32, k: &Kit) {
    let settings = &app.config.settings;
    let line_height = app.config.style.line_height;
    let first = ((scroll / line_height) as usize).saturating_sub(AROUND);
    let shown = (height / line_height) as usize + 2 * AROUND;
    let lines = first..(first + shown).min(doc.line_count());

    let mut layer = el()
        .key("guides")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .inert()
        .a11y_hidden();
    if settings.indent_colors {
        layer = layer.children(indent_colors(app, doc, lines.clone(), k));
    }
    if settings.line_ends {
        layer = layer.children(line_ends(app, doc, lines.clone(), k));
    }
    if settings.line_author {
        layer = layer.children(author(app, doc, k));
    }
    let mut buttons = runs::buttons(app, doc, lines.clone(), k);
    buttons.extend(conflicts::buttons(app, doc, lines, k));
    if let Some(pane) = find(editor, "code-pane") {
        // The text is the last one.
        let at = pane.children.len().saturating_sub(1);
        pane.children.insert(at, layer);
        pane.children.extend(buttons);
    }
}

fn indent_colors(app: &App, doc: &Doc, lines: Range<usize>, k: &Kit) -> Vec<El> {
    let style = doc.style(app.config.style);
    let char_width = rune::text::advance("0", style);
    let indent = doc.indent();
    let unit = match indent.style {
        IndentStyle::Tab => TAB,
        IndentStyle::Space => usize::from(indent.width).max(1),
    };
    let widths = lines.clone().map(|line| {
        let line = &doc.edit.text[doc.line(line)];
        let rest = line.trim_start_matches([' ', '\t']);
        columns(&line[..line.len() - rest.len()], TAB)
    });
    let widths: Vec<_> = widths.collect();
    let deepest = widths.iter().max().map_or(0, |most| most.div_ceil(unit));
    let mut drawn = Vec::new();
    for level in 0..deepest.min(MAX_LEVELS) {
        let (red, green, blue) = COLORS[level % COLORS.len()];
        let color = if k.dark {
            Color::srgb_u8(red, green, blue).alpha(0.07)
        } else {
            Color::srgb_u8(red / 2, green / 2, blue / 2).alpha(0.1)
        };
        let width = |at: usize| widths[at].saturating_sub(level * unit).min(unit);
        let mut start = 0;
        // Lines with the same indentation share one rectangle.
        for at in 1..=widths.len() {
            if at < widths.len() && width(at) == width(start) {
                continue;
            }
            if width(start) > 0 {
                let left = PAD_X + (level * unit) as f32 * char_width;
                let top = PAD_Y + (lines.start + start) as f32 * style.line_height;
                drawn.push(
                    el().key(format!("indent-{level}-{}", lines.start + start))
                        .pin(Some(left), Some(top), None, None)
                        .w(width(start) as f32 * char_width)
                        .h((at - start) as f32 * style.line_height)
                        .fill(color),
                );
            }
            start = at;
        }
    }
    drawn
}

/// A text that starts where a line ends.
fn after(app: &App, doc: &Doc, line: usize, label: String, gap: f32, k: &Kit) -> Option<El> {
    let range = doc.line(line);
    let length = doc.edit.text[range.clone()]
        .trim_end_matches(['\n', '\r'])
        .len();
    if length > MAX_LINE {
        return None;
    }
    let [x, y] = doc.position(range.start + length, app.config.style)?;
    Some(
        text(label)
            .font(doc.style(app.config.style))
            .color(k.c.text_faint)
            .nowrap()
            .pin(Some(PAD_X + x + gap), Some(PAD_Y + y), None, None),
    )
}

fn line_ends(app: &App, doc: &Doc, lines: Range<usize>, k: &Kit) -> Vec<El> {
    let signs = lines.filter_map(|line| {
        let range = doc.line(line);
        // Only the last line has no end. The range may leave it out.
        let next = doc.edit.text[range.start..].find('\n')?;
        let end = &doc.edit.text[range.start..range.start + next];
        let sign = if doc.format.crlf || end.ends_with('\r') {
            "↵"
        } else {
            "↓"
        };
        let sign = after(app, doc, line, sign.into(), 0.0, k)?;
        Some(sign.key(format!("end-{line}")))
    });
    signs.collect()
}

fn author(app: &App, doc: &Doc, k: &Kit) -> Option<El> {
    let line = doc.edit.line_of_byte(doc.edit.focus);
    let author = doc.authors.of(line)?;
    let label = if author.commit.starts_with("00000000") {
        "Not committed".into()
    } else {
        format!("{}, {} · {}", author.name, author.date, author.title)
    };
    let runs = app.config.settings.run_buttons && doc.runs.is_at(line);
    let gap = if runs { runs::ROOM } else { 32.0 };
    Some(after(app, doc, line, label, gap, k)?.key("line-author"))
}

/// The lines that stay at the top while the text they start is in view.
pub fn stuck(
    app: &App,
    doc: &Doc,
    scroll: f32,
    height: f32,
    syntax: &SyntaxTheme,
    cx: &mut Cx<App>,
    k: &Kit,
) -> Option<(El, f32)> {
    let ready = app.config.settings.sticky_lines && doc.columns.is_none();
    if !ready || doc.edit.text.len() > MAX_BYTES {
        return None;
    }
    let style = doc.style(app.config.style);
    let top = ((scroll - PAD_Y) / style.line_height).max(0.0) as usize;
    let most = ((height / style.line_height / 3.0) as usize).min(MAX_STUCK);
    let lines = doc.indents().stuck(top, most);
    if lines.is_empty() {
        return None;
    }
    let editor = editor_key(doc.id);
    let left = cx.window_layout_in_with(&editor, "gutter", |rect| [rect[0], rect[2]]);
    let [left, gutter] = left?;
    let pane = cx.window_layout_in_with(&editor, "code-pane", |rect| rect[0].round())?;
    // How far the text is scrolled sideways.
    let shift = (pane - left - gutter).min(0.0);
    let id = doc.id;
    let language = doc.language.as_ref();
    let own_height = lines.len() as f32 * style.line_height + 1.0;
    let rows = lines.into_iter().map(|line| {
        let content = doc.edit.text[doc.line(line)].trim_end();
        let content = &content[..content.floor_char_boundary(MAX_LINE)];
        let spans = colors::spans(language, content, syntax);
        let code = text(content.to_owned())
            .font(style)
            .color(k.c.text_base)
            .nowrap()
            .spans(spans)
            .pin(Some(PAD_X + shift), Some(0.0), None, None);
        let number = text((line + 1).to_string())
            .font(style)
            .color(k.c.text_faint);
        row()
            .key(format!("stuck-{line}"))
            .role("button")
            .label(content.trim().to_owned())
            .w_full()
            .h(style.line_height)
            .hover(k.c.hover)
            .on_press(move |app: &mut App, tx: &mut Tx| {
                app.remember_place();
                app.go_to_line(line, 0, tx);
            })
            .child(
                row()
                    .w(gutter)
                    .h_full()
                    .pr(PAD_X)
                    .justify_end()
                    .child(number),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .clip_rounded(0.0)
                    .child(code),
            )
    });
    let bar = col()
        .key("stuck")
        .pin(Some(0.0), Some(0.0), Some(0.0), None)
        .fill(k.c.page)
        .children(rows)
        .child(el().w_full().h(1.0).fill(k.c.border_base))
        .on_wheel(move |_: &mut App, wheel, tx| {
            let zooms = wheel.mods.primary();
            if !zooms {
                tx.forward_wheel_to(scroll_key(id));
            }
            !zooms
        });
    Some((bar, own_height))
}
