//! A panel under a line of the text that shows places in other files without going there.

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use rune::{El, Key, KeyEvent, Mods, Span, TextHighlight, Tx, col, el, row, text};
use rune_kit::syntax::SyntaxTheme;
use rune_kit::{CodeView, ControlSize, IconButton, IconButtonVariant, Kit, file_icon};

use crate::app::{App, Doc, DocId, scroll_key};
use crate::colors;
use crate::guides::PAD_Y;
use crate::lsp::{Reference, What};

const HEIGHT: f32 = 280.0;
const HEADER: f32 = 28.0;
const ROW: f32 = 24.0;
/// The code shows this many lines before and after the place.
const AROUND: usize = 200;
/// The list has no room for more. `Find All References` shows them all.
/// Longer lines are cut, as drawing them is slow.
const MAX_LINE: usize = 1000;
const MAX_ROWS: usize = 500;
const CODE_KEY: &str = "peek-code";

pub struct Peek {
    pub doc: DocId,
    /// The panel closes when the caret leaves this byte.
    caret: usize,
    what: What,
    places: Rc<[Reference]>,
    /// Where each of the places is in its line of the list.
    marks: Vec<Option<Range<usize>>>,
    pub active: usize,
}

/// The lines of a file that the panel shows.
struct Part<'a> {
    text: Cow<'a, str>,
    first: usize,
    /// The place, as bytes of `text`.
    place: std::ops::Range<usize>,
    /// Its line in `text`.
    line: usize,
}

impl App {
    pub fn open_peek(&mut self, what: What, places: Vec<Reference>, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let (id, view, caret) = (doc.id, doc.view, doc.edit.focus);
        // It starts at the place after the caret's own.
        let line = doc.edit.line_of_byte(caret);
        let own = places.iter().position(|place| {
            doc.path.as_ref() == Some(&place.path) && place.range.start.line as usize == line
        });
        let active = own.map_or(0, |own| (own + 1) % places.len());

        // Scrolls the line up when there is no room for the panel under it.
        let line_height = self.config.style.line_height;
        let rows = doc.rows(self.config.style);
        let under = rows.top(line) + rows.height(line);
        let bottom = under as f32 * line_height + PAD_Y + HEIGHT;
        let end = rows.count() as f32 * line_height + 2.0 * PAD_Y;
        let [x, y] = doc.layout.scroll_offset();
        let height = self.modes.height.get();
        if bottom - y > height && bottom <= end && height > HEIGHT + line_height {
            tx.scroll_to_instant(scroll_key(view), x, bottom - height);
        }
        self.peek = Some(Peek {
            doc: id,
            caret,
            what,
            marks: places.iter().take(MAX_ROWS).map(mark_in).collect(),
            places: places.into(),
            active,
        });
        self.show_peeked(active, tx);
    }

    pub fn show_peeked(&mut self, index: usize, tx: &mut Tx) {
        let Some(peek) = &mut self.peek else { return };
        peek.active = index;
        let line = part_of(&peek.places[index]).line as f32;
        let y = line * self.config.style.line_height - (HEIGHT - HEADER) / 3.0;
        let key = format!("{CODE_KEY}/scroll-scroll-area/scroll");
        tx.scroll_to_instant(key, 0.0, y.max(0.0));
        tx.scroll_into_view(format!("peek-{index}"));
    }

    fn open_peeked(&mut self, tx: &mut Tx) {
        if let Some(peek) = self.peek.take() {
            self.go_to_reference(peek.places[peek.active].clone(), tx);
        }
    }

    pub fn close_peek(&mut self, tx: &mut Tx) {
        self.peek = None;
        self.focus_editor(tx);
    }

    pub fn peek_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let shown = self.active;
        let Some(peek) = self.peek.as_ref().filter(|p| Some(p.doc) == shown) else {
            return false;
        };
        if event.mods != Mods::NONE
            || tx.focus_within(crate::find::PLACE)
            || tx.focus_within(crate::scm::MESSAGE_KEY)
        {
            return false;
        }
        let count = peek.places.len().min(MAX_ROWS);
        match event.key {
            Key::Escape => self.close_peek(tx),
            Key::Enter => self.open_peeked(tx),
            Key::Down => self.show_peeked((peek.active + 1) % count, tx),
            Key::Up => self.show_peeked((peek.active + count - 1) % count, tx),
            _ => return false,
        }
        true
    }

    /// Closes the panel when the user goes on with the text.
    pub fn sync_peek(&mut self) -> bool {
        let Some(peek) = &self.peek else { return false };
        let caret = self.doc(peek.doc).map(|doc| doc.edit.focus);
        let stale = caret != Some(peek.caret);
        if stale {
            self.peek = None;
        }
        stale
    }
}

fn part_of(place: &Reference) -> Part<'_> {
    let at = place.range.to_bytes(&place.text, place.encoding);
    let line = place.range.start.line as usize;
    let first = line.saturating_sub(AROUND);
    let mut ends = place.text.match_indices('\n').map(|(at, _)| at);
    let start = match first {
        0 => 0,
        _ => ends.nth(first - 1).map_or(place.text.len(), |at| at + 1),
    };
    let end = ends.nth(line - first + AROUND).unwrap_or(place.text.len());
    let within = |byte: usize| byte.clamp(start, end) - start;
    let (text, at) = (&place.text[start..end], within(at.start)..within(at.end));
    let (text, at) = if text.split('\n').any(|line| line.len() > MAX_LINE) {
        let (text, at) = cut(text, at);
        (Cow::Owned(text), at)
    } else {
        (Cow::Borrowed(text), at)
    };
    Part {
        text,
        first,
        place: at,
        line: line - first,
    }
}

/// Cuts long lines to what is around `place`, or to their start.
fn cut(text: &str, place: std::ops::Range<usize>) -> (String, std::ops::Range<usize>) {
    let (mut short, mut new, mut start) = (String::new(), 0..0, 0);
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches('\n');
        let end = start + content.len();
        let mut from = 0;
        if (start..=end).contains(&place.start) {
            if content.len() > MAX_LINE {
                from = content.floor_char_boundary((place.start - start).saturating_sub(200));
            }
            new.start = short.len() + place.start - start - from;
        }
        let to = content.floor_char_boundary((from + MAX_LINE).min(content.len()));
        short += &content[from..to];
        if (start..=end).contains(&place.start) {
            new.end = (new.start + place.len()).min(short.len());
        }
        short += &line[content.len()..];
        start += line.len();
    }
    (short, new)
}

/// Splits a path into its name and the folder to show next to it.
fn names(path: &Path, root: Option<&Path>) -> (String, String) {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let folder = path.parent().unwrap_or(path);
    let folder = root
        .and_then(|root| folder.strip_prefix(root).ok())
        .unwrap_or(folder);
    (name.into_owned(), folder.display().to_string())
}

/// `scroll` is how far the text is scrolled.
pub fn panel(
    app: &App,
    doc: &Doc,
    scroll: f32,
    height: f32,
    syntax: SyntaxTheme,
    k: &Kit,
) -> Option<El> {
    let peek = app.peek.as_ref().filter(|peek| peek.doc == doc.id)?;
    let place = &peek.places[peek.active];
    let style = app.config.style;
    let line = doc.edit.line_of_byte(peek.caret.min(doc.edit.text.len()));
    let rows = doc.rows(style);
    let own_top = rows.top(line) as f32 * style.line_height + PAD_Y - scroll;
    let under = own_top + rows.height(line) as f32 * style.line_height;
    let own_height = HEIGHT.min(height);
    let over = own_top - own_height;
    // At the end of the text there is no room under the line.
    let top = if under + own_height > height && over >= 0.0 {
        over
    } else {
        under.min(height - own_height).max(0.0)
    };
    let root = app.root.as_deref();

    let (name, folder) = names(&place.path, root);
    let small = |label: String| text(label).font(k.ty.small);
    let title = format!("{} ({})", peek.what.title(), peek.places.len());
    let close = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Close")
        .on_press(|app: &mut App, tx: &mut Tx| app.close_peek(tx))
        .build(k)
        .key("peek-close");
    let open = row()
        .key("peek-open")
        .role("button")
        .label("Open the file")
        .gap(8.0)
        .center_y()
        .on_press(|app: &mut App, tx: &mut Tx| app.open_peeked(tx))
        .child(rune::icon(file_icon(&name), 16.0))
        .child(small(name).color(k.c.text_base))
        .child(small(folder).color(k.c.text_faint));
    let header = row()
        .w_full()
        .h(HEADER)
        .pl(10.0)
        .pr(4.0)
        .gap(12.0)
        .center_y()
        .fill(k.c.bg_deep)
        .child(open)
        .child(small(title).color(k.c.text_muted))
        .child(el().grow(1.0))
        .child(close);

    let part = part_of(place);
    let language = app.languages.for_path(&place.path);
    let body_height = (own_height - HEADER - 2.0).max(1.0);
    let mut look = k.clone();
    look.c.layer_01 = k.c.page;
    let code = CodeView::new(&part.text)
        .key(CODE_KEY)
        .label("The place")
        .spans(colors::spans(language, &part.text, &syntax))
        .plain()
        .first_line(part.first + 1)
        .height(body_height)
        .scroll_bar(true)
        .active_line(Some(part.line))
        .text_highlight(TextHighlight::new(part.place, k.c.warning.icon.alpha(0.35)).radius(0.0))
        .build(&look);

    let rows = peek.places.iter().take(MAX_ROWS).enumerate();
    let rows = rows.map(|(index, place)| {
        let on = index == peek.active;
        let (name, _) = names(&place.path, root);
        let number = place.range.start.line + 1;
        let mut line = text(place.line.clone())
            .font(k.ty.small)
            .color(k.c.text_base)
            .truncate()
            .grow(1.0)
            .min_w(0.0);
        if let Some(mark) = &peek.marks[index] {
            let color = k.c.warning.icon.alpha(0.35);
            line = line
                .spans(vec![Span::new(mark.start, mark.end).bg(color, 0.0)])
                .span_radius(0.0);
        }
        let row = row()
            .key(format!("peek-{index}"))
            .role("option")
            .w_full()
            .h(ROW)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .hover(k.c.hover)
            .on_press(move |app: &mut App, tx: &mut Tx| app.show_peeked(index, tx))
            .on_double_press(|app: &mut App, tx: &mut Tx| app.open_peeked(tx))
            .child(line)
            .child(small(format!("{name}:{number}")).color(k.c.text_faint));
        if on { row.fill(k.c.pressed) } else { row }
    });
    let mut list = col().w_full().children(rows);
    if peek.places.len() > MAX_ROWS {
        let more = format!("and {} more", peek.places.len() - MAX_ROWS);
        list = list.child(
            row()
                .h(ROW)
                .px(8.0)
                .center_y()
                .child(small(more).color(k.c.text_faint)),
        );
    }
    let list = col()
        .key("peek-list")
        .w_full()
        .h(body_height)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(list);
    let edge = || el().w_full().h(1.0).fill(k.c.text_accent);
    let body = row()
        .w_full()
        .h(body_height)
        .child(col().grow(1.0).min_w(0.0).h_full().child(code))
        .child(el().w(1.0).h_full().fill(k.c.border_base))
        .child(col().w_frac(0.36).h_full().child(k.scroll_bar(list)));
    Some(
        col()
            .key("peek")
            .pin(Some(0.0), Some(top), Some(0.0), None)
            .h(own_height)
            .fill(k.c.page)
            .child(edge())
            .child(header)
            .child(body)
            .child(edge()),
    )
}

/// Where the place is in the line that the list shows.
fn mark_in(place: &Reference) -> Option<std::ops::Range<usize>> {
    let whole = place
        .text
        .split('\n')
        .nth(place.range.start.line as usize)?;
    let trimmed = whole.len() - whole.trim_start().len();
    let start = kod_lsp::Position {
        line: 0,
        ..place.range.start
    };
    let start = start.to_byte(whole, place.encoding).checked_sub(trimmed)?;
    let end = if place.range.end.line == place.range.start.line {
        let end = kod_lsp::Position {
            line: 0,
            ..place.range.end
        };
        end.to_byte(whole, place.encoding).checked_sub(trimmed)?
    } else {
        place.line.len()
    };
    let end = end.min(place.line.len());
    (start < end).then_some(start..end)
}

#[cfg(test)]
mod tests {
    use kod_lsp::{Encoding, Position, Range};

    use super::*;

    #[test]
    fn shows_the_lines_around_a_place() {
        let text: String = (0..1000).map(|n| format!("  line {n}\n")).collect();
        let place = |line| Reference {
            path: "a".into(),
            range: Range {
                start: Position { line, character: 2 },
                end: Position { line, character: 6 },
            },
            encoding: Encoding::Utf8,
            line: format!("line {line}"),
            text: text.as_str().into(),
        };
        for line in [0, 3, 500, 999] {
            let place = place(line);
            let part = part_of(&place);
            assert_eq!(part.first + part.line, line as usize);
            let shown = part.text.split('\n').nth(part.line);
            assert_eq!(shown, Some(&*format!("  line {line}")));
            assert_eq!(&part.text[part.place], "line");
            assert_eq!(mark_in(&place), Some(0..4));
        }
        let text = format!("a\n{}ğ needle{}\nb", "x".repeat(5000), "y".repeat(5000));
        let start = text.find("needle").unwrap();
        let (short, at) = cut(&text, start..start + 6);
        assert_eq!(&short[at], "needle");
        assert!(short.len() < 1100 && short.starts_with("a\n") && short.ends_with("\nb"));
    }
}
