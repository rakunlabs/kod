//! Previews of Markdown, SVG and CSV files. Each is a tab of its own that follows the text.

mod html;
mod images;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::{
    Color, El, Icon, Image, ScrollAlign, ScrollGlide, SurfaceFit, TextStyle, Tx, col, el, text,
};
use rune_kit::markdown::{Dialect, Highlight, ListMarker};
use rune_kit::syntax::SyntaxTheme;
use rune_kit::{Kit, Markdown, MarkdownStyle, ScrollBarStyle, TableState};

use crate::app::{App, Doc, DocId};
use crate::columns;
use crate::viewer::{Viewer, is_markdown, is_svg, scroll};

/// As wide as a file on GitHub gets.
const WIDTH: f32 = 980.0;
const PADDING: f32 = 32.0;
/// How far lists are indented.
const LIST: f32 = 32.0;

pub static ICON: Icon = Icon {
    name: "kod-preview",
    view: 16.0,
    body: r#"<path d="M2.5 2.5H13.5V13.5H2.5ZM7.5 2.5V13.5M9.5 5.5H11.5M9.5 7.5H11.5M9.5 9.5H11.5" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};

/// What is behind a preview.
#[derive(Default)]
pub struct Preview {
    /// Of a file with columns.
    pub table: TableState,
    svg: RefCell<Option<(u64, Image)>>,
    page: RefCell<Option<Page>>,
    /// The `details` that were opened or closed.
    details: HashMap<usize, bool>,
}

/// The Markdown to draw, for a version of the text and the colors.
struct Page {
    of: (u64, bool),
    text: String,
    headings: Vec<Heading>,
    pictures: Rc<Vec<images::Picture>>,
}

struct Heading {
    /// Where it is in the text.
    start: usize,
    end: usize,
    /// What links to it have after `#`.
    name: String,
}

pub fn has_preview(doc: &Doc) -> bool {
    doc.viewer.is_none() && (is_markdown(doc) || is_svg(doc) || doc.columns.is_some())
}

/// The document that a tab shows a preview of.
pub fn source(doc: &Doc) -> Option<DocId> {
    match doc.viewer {
        Some(Viewer::Preview { of, .. }) => Some(of),
        _ => None,
    }
}

fn title(doc: &Doc) -> String {
    format!("Preview {}", doc.name())
}

impl App {
    pub fn preview_of(&self, id: DocId) -> Option<&Doc> {
        self.docs.iter().find(|doc| source(doc) == Some(id))
    }

    pub fn toggle_preview(&mut self, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let id = doc.id;
        if let Some(of) = source(doc) {
            self.remove(id, tx);
            self.select(of, tx);
        } else if !has_preview(doc) {
            self.notice = Some("Only Markdown, SVG and CSV files have a preview".into());
        } else if let Some(preview) = self.preview_of(id).map(|doc| doc.id) {
            if self.all_shown().any(|doc| doc.id == preview) {
                self.remove(preview, tx);
            } else {
                self.show_beside(preview, tx);
            }
        } else {
            // Another file in its place would close the preview.
            self.keep_tab(id);
            let pane = self.pane_beside();
            let preview = self.add_preview(id, pane);
            self.show_beside(preview, tx);
        }
    }

    pub fn add_preview(&mut self, of: DocId, pane: usize) -> DocId {
        let title = self.doc(of).map(title).unwrap_or_default();
        if let Some(pictures) = &self.pictures {
            pictures.forget_failed();
        }
        let id = self.add_page(Viewer::Preview { of, title });
        if let Some(doc) = self.doc_mut(id) {
            doc.pane = pane;
        }
        id
    }

    /// Closes the previews of files that are closed, and names the others after their files.
    pub fn sync_previews(&mut self, tx: &mut Tx) -> bool {
        let previews = self.docs.iter().filter_map(|doc| {
            let of = source(doc)?;
            Some((doc.id, self.doc(of).map(title)))
        });
        let previews: Vec<_> = previews.collect();
        let mut changed = false;
        for (id, name) in previews {
            let Some(name) = name else {
                self.remove(id, tx);
                changed = true;
                continue;
            };
            if let Some(Viewer::Preview { title, .. }) =
                self.doc_mut(id).and_then(|doc| doc.viewer.as_mut())
                && *title != name
            {
                *title = name;
                changed = true;
            }
        }
        changed
    }

    fn follow_link(&mut self, view: DocId, of: DocId, link: &str, tx: &mut Tx) {
        match link.strip_prefix('#') {
            Some(name) => tx.scroll_key_glide(
                heading_key(view, &name.to_lowercase()),
                ScrollAlign::Start(16.0),
                ScrollGlide::new(),
            ),
            None => self.open_link(of, link, tx),
        }
    }
}

fn heading_key(view: DocId, name: &str) -> String {
    format!("heading-{view}-{name}")
}

/// The headings with `#` in Markdown.
fn headings(text: &str) -> Vec<Heading> {
    let mut found: Vec<Heading> = Vec::new();
    let mut used: HashMap<String, usize> = HashMap::new();
    let (mut start, mut fence) = (0, None);
    for line in text.split_inclusive('\n') {
        let at = start;
        start += line.len();
        let bare = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|m| bare.starts_with(m));
        match (fence, mark) {
            (None, Some(_)) => fence = mark,
            (Some(own), Some(mark)) if own == mark => fence = None,
            _ => {}
        }
        let level = bare.bytes().take_while(|b| *b == b'#').count();
        let after = &bare[level..];
        if fence.is_some() || !(1..=6).contains(&level) || !after.starts_with(' ') {
            continue;
        }
        let title = after.trim();
        if title.is_empty() {
            continue;
        }
        let start = at + line.len() - bare.len() + level + after.len() - after.trim_start().len();
        let name = link_name(title);
        let count = used.entry(name.clone()).or_default();
        let unique = match *count {
            0 => name,
            count => format!("{name}-{count}"),
        };
        *count += 1;
        found.push(Heading {
            start,
            end: start + title.len(),
            name: unique,
        });
    }
    found
}

/// What GitHub makes of a heading for links to it.
fn link_name(title: &str) -> String {
    let mut shown = String::new();
    let mut rest = title;
    while let Some(at) = rest.find("](") {
        shown.push_str(&rest[..at]);
        if images::index(rest[at + 2..].split(')').next().unwrap_or_default()).is_some() {
            let name = shown.rfind('[').unwrap_or(0);
            shown.truncate(name);
        }
        let end = rest[at..].find(')').map_or(rest.len(), |end| at + end + 1);
        rest = &rest[end..];
    }
    shown.push_str(rest);
    let kept = shown.trim().chars().filter_map(|c| match c {
        ' ' => Some('-'),
        '-' | '_' => Some(c),
        c => c.is_alphanumeric().then_some(c),
    });
    kept.collect::<String>().to_lowercase()
}

/// Sizes and spaces are those of GitHub, and the colors those of the theme.
fn style(width: f32, theme: &SyntaxTheme, k: &Kit) -> MarkdownStyle {
    let font = |size: f32, line_height: f32, from: TextStyle| TextStyle {
        size,
        line_height,
        ..from
    };
    let heading = |size: f32| TextStyle {
        weight: 600.0,
        ..font(size, size * 1.25, k.ty.body)
    };
    let mut style = MarkdownStyle::from_kit(k)
        .body_font(font(16.0, 24.0, k.ty.body))
        .code_block_font(font(13.6, 19.72, k.ty.mono))
        .inline_code_font(0.85, 400.0)
        .inline_code_pad(5.0)
        .strong_weight(600.0)
        .heading_color(k.c.text_base)
        .paragraph_margin(0.0, 16.0)
        .code_margin(0.0, 16.0)
        .table_margin(0.0, 16.0)
        .code_block(k.c.layer_01, Color::TRANSPARENT)
        .code_block_padding(16.0, 16.0)
        .code_block_radius(6.0)
        .code_scroll_bar(ScrollBarStyle::from_kit(k))
        .quote(k.c.border_strong, 4.0, 16.0, k.c.text_muted)
        .list(LIST, 4.0)
        .list_markers_outside(true)
        .list_marker_shapes([ListMarker::Disc, ListMarker::Circle, ListMarker::Square])
        .list_bullet_color(k.c.text_base)
        .list_number_color(k.c.text_base)
        .table_font(font(16.0, 24.0, k.ty.body))
        .table_cell_padding(13.0, 6.0)
        .table_outline(Some(k.c.border_base))
        .table_rules(k.c.border_base)
        .table_column_rules(Some(k.c.border_base))
        .table_header_fill(Color::TRANSPARENT)
        .table_header_weight(600.0)
        .table_tabular_figures(false)
        .table_min_column(0.0)
        .table_radius(0.0)
        .diagram_max_width(width)
        .text_width(width)
        .syntax_theme(*theme);
    for (level, size) in (1..).zip([32.0, 24.0, 20.0, 16.0, 14.0, 13.6]) {
        style = style
            .heading_font(level, heading(size))
            .heading_margin(level, 24.0, 16.0);
    }
    style
        .heading_rule(1, k.c.border_muted, 9.6)
        .heading_rule(2, k.c.border_muted, 7.2)
        .heading_level_color(6, k.c.text_muted)
}

pub fn view(
    app: &App,
    doc: &Doc,
    of: DocId,
    [width, height]: [f32; 2],
    theme: &SyntaxTheme,
    k: &Kit,
) -> El {
    let Some(from) = app.doc(of) else {
        return col();
    };
    if from.columns.is_some() {
        let table = columns::table(app, doc, from, theme, k);
        return col().w_full().h(height).child(table);
    }
    if is_svg(from) {
        return svg(app, doc, from, height);
    }
    let key = format!("preview-{}", doc.view);
    let keep = app.scrolls.keep(doc.id, key.clone());
    let inner = (width - 2.0 * PADDING).clamp(1.0, WIDTH);
    let page = col()
        .key("markdown")
        .w(inner)
        .child(markdown(app, doc, from, inner, theme, k));
    let page = col().w_full().items_center().py(PADDING).child(page);
    k.scroll_bar(scroll(key, height, page).chain_scroll_offset(keep))
}

fn svg(app: &App, doc: &Doc, from: &Doc, height: f32) -> El {
    let Some(pictures) = &app.pictures else {
        return col();
    };
    let revision = from.edit.content_revision();
    let mut drawn = doc.preview.svg.borrow_mut();
    if drawn.as_ref().is_none_or(|(old, _)| *old != revision) {
        let bytes = from.edit.text.clone().into_bytes();
        *drawn = Some((revision, pictures.svg(bytes)));
    }
    let picture = drawn.as_ref().map(|(_, image)| {
        let picture = el().key("svg").w_full().h_full();
        picture.pixels_fit(image.pixels(), SurfaceFit::Fit)
    });
    col().w_full().h(height).padding(16.0).children(picture)
}

fn markdown(app: &App, doc: &Doc, from: &Doc, width: f32, theme: &SyntaxTheme, k: &Kit) -> El {
    if from.edit.text.trim().is_empty() {
        return text("Nothing to preview")
            .font(k.ty.body)
            .color(k.c.text_faint);
    }
    let (view, of) = (doc.view, from.id);
    let version = (from.edit.content_revision(), k.dark);
    let mut page = doc.preview.page.borrow_mut();
    if page.as_ref().is_none_or(|page| page.of != version) {
        let text = html::to_markdown(&from.edit.text, k.dark);
        let (text, pictures) = images::take(&text);
        *page = Some(Page {
            of: version,
            headings: headings(&text),
            pictures: Rc::new(pictures),
            text,
        });
    }
    let Some(page) = page.as_ref() else {
        return col();
    };
    // They are only there so that links find the headings.
    let marks = page.headings.iter().map(|heading| {
        let mark = Highlight::new().bg(Color::TRANSPARENT);
        let mark = mark.key(heading_key(view, &heading.name));
        (heading.start..heading.end, mark)
    });
    let dialect = Dialect::new()
        .alerts(true)
        .footnotes(true)
        .html_breaks(true);
    let details = doc.preview.details.clone();
    let mut markdown = Markdown::new(page.text.clone())
        .style(style(width, theme, k))
        .dialect(dialect)
        .details(
            move |index, open| details.get(&index).copied().unwrap_or(open),
            move |app: &mut App, index, open, _| {
                if let Some(doc) = app.by_view_mut(view) {
                    doc.preview.details.insert(index, open);
                }
            },
        )
        .highlights(marks)
        .selectable(true)
        .scroll_wide(true)
        .tasks_read_only()
        .on_link_tx(move |app: &mut App, link, tx| {
            // The name of an image that is not there.
            if images::index(link).is_none() {
                app.follow_link(view, of, link, tx);
            }
        });
    if let Some(files) = app.pictures.clone() {
        let (pictures, path) = (page.pictures.clone(), from.path.clone());
        markdown = markdown.on_inline_text(move |ctx, text| {
            let quote = if ctx.in_quote() { 20.0 } else { 0.0 };
            let room = (width - LIST * ctx.list_depth() as f32 - quote).max(1.0);
            let load = |link: &str| files.get(path.as_deref(), link);
            images::draw(ctx, text, &pictures, room, load, move |app, link, tx| {
                app.follow_link(view, of, link, tx);
            })
        });
    }
    markdown.build(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_have_the_names_of_github() {
        let text = "# A b\n```\n# no\n```\n## A b\n### `x_y`: [Z!](q) é\n#no\n# \n";
        let found = headings(text);
        let names: Vec<_> = found.iter().map(|own| own.name.as_str()).collect();
        assert_eq!(names, ["a-b", "a-b-1", "x_y-z-é"]);
        assert_eq!(&text[found[0].start..found[0].end], "A b");
    }
}
