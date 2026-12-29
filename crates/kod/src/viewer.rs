//! Shows files that are not text, and previews of Markdown and SVG next to their text.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use rune::{
    Color, El, Image, ImageCache, Pixels, ScrollPos, ScrollSpec, SurfaceFit, Tx, col, text,
};
use rune_kit::syntax::SyntaxTheme;
use rune_kit::{Kit, Markdown, TableState};

use crate::app::{App, Doc, DocId, Message};
use crate::columns;
use crate::graph;
use crate::history;
use crate::rebase;
use crate::settings;

const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Pages are drawn at this many pixels for each point.
const PDF_SCALE: f32 = 2.0;
const MAX_PAGE_PIXELS: f32 = 4096.0;
const PAGE_GAP: f32 = 16.0;
/// Pages this close to the visible ones are drawn too.
const PAGES_AROUND: usize = 2;
/// How large an SVG in a Markdown file is drawn, in points.
const SVG_SIZE: f32 = 1024.0;

/// A file that is not text.
pub enum Viewer {
    Image {
        image: Image,
        size: [f32; 2],
    },
    Pdf(Pages),
    /// Not a file at all.
    Settings,
    /// Two versions of a file. [`crate::history::Diffs`] has them.
    Changes {
        title: String,
        path: PathBuf,
    },
    /// The commits of the repository.
    Graph,
    /// The commits to change. [`crate::rebase::Rebase`] has them.
    Rebase,
}

pub struct Pages {
    sizes: Vec<[f32; 2]>,
    drawn: HashMap<usize, Pixels>,
    near: Range<usize>,
    /// The page at the top.
    current: usize,
    wanted: Sender<Vec<usize>>,
}

/// A page that was drawn: its width, height and pixels.
pub type Page = (u32, u32, Vec<u8>);

/// What is behind the preview of a text file.
#[derive(Default)]
pub struct Preview {
    pub open: bool,
    /// Of a file with columns.
    pub table: TableState,
    svg: RefCell<Option<(u64, Image)>>,
}

/// The pictures in Markdown files.
pub struct Pictures {
    cache: ImageCache,
    files: RefCell<HashMap<PathBuf, Image>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Image,
    Pdf,
}

fn extension(path: &Path) -> String {
    let extension = path.extension().unwrap_or_default();
    extension.to_string_lossy().to_ascii_lowercase()
}

/// `None` for text.
pub fn kind(path: &Path) -> Option<Kind> {
    match extension(path).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" => Some(Kind::Image),
        "pdf" => Some(Kind::Pdf),
        _ => None,
    }
}

fn is_svg(doc: &Doc) -> bool {
    doc.path
        .as_deref()
        .is_some_and(|path| extension(path) == "svg")
}

fn is_markdown(doc: &Doc) -> bool {
    let language = doc.language.as_ref();
    language.is_some_and(|language| language.highlight.as_deref() == Some("markdown"))
}

pub fn has_preview(doc: &Doc) -> bool {
    doc.viewer.is_none() && (is_markdown(doc) || is_svg(doc) || doc.columns.is_some())
}

impl Pictures {
    pub fn new(waker: rune::Waker) -> Self {
        Self {
            cache: ImageCache::new(waker),
            files: RefCell::default(),
        }
    }

    fn file(&self, path: PathBuf) -> Image {
        let mut files = self.files.borrow_mut();
        let load = |path: &PathBuf| self.cache.file(path, SVG_SIZE, 1.0);
        files.entry(path).or_insert_with_key(load).clone()
    }
}

impl App {
    /// Opens a file that is not text. It is read in the background.
    pub fn open_viewer(&mut self, path: PathBuf, kind: Kind) {
        let deliver = self.deliver();
        let id = self.take_id();
        thread::spawn(move || {
            let opened = |result| Message::Viewed {
                id,
                path: path.clone(),
                result,
            };
            let bytes = match read(&path) {
                Ok(bytes) => bytes,
                Err(e) => return deliver(opened(Err(e))),
            };
            if kind == Kind::Image {
                return deliver(opened(open_image(bytes)));
            }
            // A damaged file must not take the editor down.
            let work = AssertUnwindSafe(|| show_pdf(id, bytes, &deliver, &opened));
            let failed = match catch_unwind(work) {
                Ok(Ok(())) => return,
                Ok(Err(e)) => e,
                Err(_) => "the PDF is damaged".into(),
            };
            deliver(opened(Err(failed)));
        });
    }

    pub fn viewed(
        &mut self,
        id: DocId,
        path: PathBuf,
        result: Result<Viewer, String>,
        tx: &mut Tx,
    ) {
        let open = self
            .docs
            .iter()
            .find(|doc| doc.path.as_ref() == Some(&path));
        let place = self.sessions.awaited.remove(&path);
        let behind = place.as_ref().is_some_and(|own| !own.active) && self.active.is_some();
        match result {
            Err(e) => self.notice = Some(format!("Could not show {}: {e}", path.display())),
            Ok(viewer) => {
                let shown = open.map(|doc| doc.id);
                if shown.is_none() {
                    self.add_viewer(id, path, viewer);
                    if let Some(place) = place {
                        self.put_awaited(id, place);
                    }
                }
                if !behind {
                    self.select(shown.unwrap_or(id), tx);
                }
            }
        }
        // Its pane may have waited for it.
        self.settle_panes(0, tx);
    }

    pub fn page_drawn(&mut self, id: DocId, index: usize, (width, height, rgba): Page) {
        if let Some(pages) = self.pages(id)
            && pages.near.contains(&index)
        {
            let pixels = Pixels::from_rgba(width, height, rgba);
            pages.drawn.insert(index, pixels);
        }
    }

    fn pages(&mut self, id: DocId) -> Option<&mut Pages> {
        match self.doc_mut(id)?.viewer.as_mut()? {
            Viewer::Pdf(pages) => Some(pages),
            Viewer::Image { .. }
            | Viewer::Settings
            | Viewer::Changes { .. }
            | Viewer::Graph
            | Viewer::Rebase => None,
        }
    }

    pub fn toggle_preview(&mut self) {
        let doc = self.active.and_then(|id| self.doc_mut(id));
        match doc.filter(|doc| has_preview(doc)) {
            Some(doc) => doc.preview.open = !doc.preview.open,
            None => self.notice = Some("Only Markdown, SVG and CSV files have a preview".into()),
        }
    }

    pub fn open_link(&mut self, from: DocId, link: &str, tx: &mut Tx) {
        if link.contains("://") || link.starts_with("mailto:") {
            let web = ["https://", "http://", "mailto:"];
            if web.iter().any(|scheme| link.starts_with(scheme)) && tx.open_url(link).is_err() {
                self.notice = Some(format!("Could not open {link}"));
            }
            return;
        }
        let file = link.split(['#', '?']).next().unwrap_or_default();
        let path = self.doc(from).and_then(|doc| doc.path.as_deref());
        if let Some(path) = path.and_then(|path| beside(path, file)) {
            self.open_file(path, None);
        }
    }
}

/// The file that a link in `path` names.
fn beside(path: &Path, link: &str) -> Option<PathBuf> {
    if link.is_empty() {
        return None;
    }
    let link = link.replace("%20", " ");
    Some(clean(&path.parent()?.join(link)))
}

/// A path without `..`, so that a file that is open already is found.
pub fn clean(joined: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in joined.components() {
        match part {
            std::path::Component::ParentDir => {
                clean.pop();
            }
            std::path::Component::CurDir => {}
            part => clean.push(part),
        }
    }
    clean
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err(format!("larger than {} MB", MAX_BYTES / 1024 / 1024));
    }
    fs::read(path).map_err(|e| e.to_string())
}

fn open_image(bytes: Vec<u8>) -> Result<Viewer, String> {
    let image = ImageCache::new(Arc::new(|| {})).load(bytes);
    image.wait().map_err(|e| format!("{e:?}"))?;
    let size = image.intrinsic_size().ok_or("the image is empty")?;
    Ok(Viewer::Image { image, size })
}

/// Draws the pages that are asked for until the tab closes.
fn show_pdf(
    id: DocId,
    bytes: Vec<u8>,
    deliver: &impl Fn(Message),
    opened: &impl Fn(Result<Viewer, String>) -> Message,
) -> Result<(), String> {
    let pdf = Pdf::new(bytes).map_err(|_| "it is damaged or needs a password")?;
    let pages = pdf.pages();
    let sizes = pages.iter().map(|page| page.render_dimensions().into());
    let sizes: Vec<[f32; 2]> = sizes.collect();
    if sizes.is_empty() {
        return Err("it has no pages".into());
    }
    let (wanted, requests): (_, Receiver<Vec<usize>>) = channel();
    deliver(opened(Ok(Viewer::Pdf(Pages {
        sizes,
        drawn: HashMap::new(),
        near: 0..0,
        current: 0,
        wanted,
    }))));

    let cache = RenderCache::new();
    let settings = InterpreterSettings::default();
    let mut queue = Vec::new();
    loop {
        // Only the newest request counts, as the user has scrolled on since.
        if queue.is_empty() {
            match requests.recv() {
                Ok(next) => queue = next,
                Err(_) => return Ok(()),
            }
        }
        while let Ok(next) = requests.try_recv() {
            queue = next;
        }
        if queue.is_empty() {
            continue;
        }
        let index = queue.remove(0);
        let Some(page) = pages.get(index) else {
            continue;
        };
        let (width, height) = page.render_dimensions();
        let scale = PDF_SCALE.min(MAX_PAGE_PIXELS / width.max(height).max(1.0));
        let look = PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        };
        let drawn = hayro::render(page, &cache, &settings, &RenderSettings::default(), &look);
        let (width, height) = (drawn.width().into(), drawn.height().into());
        let page = (width, height, drawn.data_as_u8_slice().to_vec());
        deliver(Message::PageDrawn { id, index, page });
    }
}

impl Pages {
    /// The size of a page on screen: its real size, or less to fit the width.
    fn shown(&self, index: usize, room: f32) -> [f32; 2] {
        let [width, height] = self.sizes[index];
        // PDF points are 1/72 inch, and the screen's are 1/96.
        let scale = (4.0 / 3.0_f32).min((room - 2.0 * PAGE_GAP).max(1.0) / width.max(1.0));
        [width * scale, height * scale]
    }

    fn scrolled(&mut self, pos: &ScrollPos) -> bool {
        let [room, height] = pos.viewport;
        let (top, bottom) = (pos.offset[1], pos.offset[1] + height);
        let mut y = PAGE_GAP;
        let mut visible: Option<Range<usize>> = None;
        for index in 0..self.sizes.len() {
            let end = y + self.shown(index, room)[1];
            if end > top && y < bottom {
                let first = visible.map_or(index, |range| range.start);
                visible = Some(first..index + 1);
            }
            y = end + PAGE_GAP;
        }
        let Some(visible) = visible else { return false };
        let near = visible.start.saturating_sub(PAGES_AROUND)
            ..(visible.end + PAGES_AROUND).min(self.sizes.len());
        let current = visible.start;
        if (&near, current) == (&self.near, self.current) {
            return false;
        }
        self.current = current;
        self.drawn.retain(|index, _| near.contains(index));
        let missing = |index: &usize| !self.drawn.contains_key(index);
        let around = near.clone().filter(|index| !visible.contains(index));
        let wanted = visible.clone().chain(around).filter(missing).collect();
        self.near = near;
        // The thread is gone if the file turned out to be damaged.
        self.wanted.send(wanted).ok();
        true
    }
}

impl Viewer {
    /// For the status bar.
    pub fn details(&self) -> String {
        match self {
            Self::Image { size: [w, h], .. } => format!("{w} × {h}"),
            Self::Settings | Self::Changes { .. } | Self::Graph | Self::Rebase => String::new(),
            Self::Pdf(pages) => format!("Page {} of {}", pages.current + 1, pages.sizes.len()),
        }
    }
}

pub fn view(app: &App, doc: &Doc, viewer: &Viewer, [width, height]: [f32; 2], k: &Kit) -> El {
    let id = doc.id;
    match viewer {
        Viewer::Settings => settings::page(app, id, height, k),
        Viewer::Graph => graph::view(app, id, [width, height], k),
        Viewer::Rebase => rebase::view(app, id, height, k),
        Viewer::Changes { .. } => history::view(app, id, height, k),
        Viewer::Image { image, size } => {
            let room = [(width - 32.0).max(1.0), (height - 32.0).max(1.0)];
            let scale = (room[0] / size[0]).min(room[1] / size[1]).min(1.0);
            let picture = El::pixels(rune::el(), image.pixels())
                .key("image")
                .role("image")
                .label(doc.name())
                .size(size[0] * scale, size[1] * scale);
            col().w_full().h_full().center().child(picture)
        }
        Viewer::Pdf(pages) => {
            let mut list = col().w_full().items_center().gap(PAGE_GAP).py(PAGE_GAP);
            for index in 0..pages.sizes.len() {
                let [w, h] = pages.shown(index, width);
                let mut page = rune::el()
                    .key(format!("page-{index}"))
                    .label(format!("Page {}", index + 1))
                    .size(w, h)
                    .fill(Color::WHITE);
                if let Some(pixels) = pages.drawn.get(&index) {
                    page = page.pixels(pixels);
                }
                list = list.child(page);
            }
            let key = format!("pdf-{id}");
            let keep = app.scrolls.keep(id, key.clone());
            let viewport = scroll(key, height, list).chain_scroll_offset(keep);
            let viewport = viewport.on_scroll_offset_state(move |app: &mut App, pos, tx| {
                if !app.pages(id).is_some_and(|pages| pages.scrolled(&pos)) {
                    tx.live_only();
                }
            });
            k.scroll_bar(viewport)
        }
    }
}

fn scroll(key: String, height: f32, child: El) -> El {
    let spec = ScrollSpec {
        stick_bottom: false,
    };
    col().key(key).w_full().h(height).scroll(spec).child(child)
}

/// The preview of a Markdown or SVG file.
pub fn preview(app: &App, doc: &Doc, height: f32, theme: &SyntaxTheme, k: &Kit) -> El {
    let id = doc.id;
    if doc.columns.is_some() {
        let table = columns::table(app, doc, theme, k);
        return col().w_full().h(height).child(table);
    }
    if is_svg(doc) {
        let Some(pictures) = &app.pictures else {
            return col();
        };
        let revision = doc.edit.content_revision();
        let mut drawn = doc.preview.svg.borrow_mut();
        if drawn.as_ref().is_none_or(|(old, _)| *old != revision) {
            let bytes = doc.edit.text.clone().into_bytes();
            *drawn = Some((revision, pictures.cache.svg(bytes, SVG_SIZE, 1.0)));
        }
        let picture = drawn.as_ref().map(|(_, image)| {
            let picture = rune::el().key("svg").w_full().h_full();
            picture.pixels_fit(image.pixels(), SurfaceFit::Fit)
        });
        return col().w_full().h(height).padding(16.0).children(picture);
    }
    let mut markdown = Markdown::new(doc.edit.text.clone())
        .on_link_tx(move |app: &mut App, link, tx| app.open_link(id, link, tx));
    if let (Some(pictures), Some(path)) = (app.pictures.clone(), doc.path.clone()) {
        markdown = markdown.images(move |link| {
            let local = !link.contains("://") && !link.starts_with("data:");
            let file = beside(&path, link).filter(|_| local)?;
            Some(pictures.file(file))
        });
    }
    let body = if doc.edit.text.trim().is_empty() {
        text("Nothing to preview")
            .font(k.ty.body)
            .color(k.c.text_faint)
    } else {
        markdown.build(k)
    };
    let body = col().key("markdown").w_full().px(24.0).py(16.0).child(body);
    let key = format!("preview-{}", doc.view);
    let keep = app.scrolls.keep(id, key.clone());
    k.scroll_bar(scroll(key, height, body).chain_scroll_offset(keep))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_relative_to_the_file() {
        let of = |link| beside(Path::new("/a/docs/b.md"), link);
        assert_eq!(of("../c d.md"), Some("/a/c d.md".into()));
        assert_eq!(of("./x%20y.png"), Some("/a/docs/x y.png".into()));
        assert_eq!(of(""), None);
    }
}
