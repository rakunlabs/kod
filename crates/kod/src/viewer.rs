//! Shows files that are not text.

use std::cell::{Cell, RefCell};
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
use kod_room::{Answer, Question};
use rune::{Color, El, Image, ImageCache, ImageError, Pixels, ScrollPos, ScrollSpec, Tx, col};
use rune_kit::Kit;
use rune_kit::syntax::SyntaxTheme;

use crate::app::{App, Doc, DocId, Message};
use crate::graph;
use crate::history;
use crate::online::{is_remote, shown_path};
use crate::preview;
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
const SVG_FONT: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");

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
    /// What the text of another tab looks like.
    Preview {
        of: DocId,
        title: String,
    },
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

/// The pictures in Markdown files.
pub struct Pictures {
    cache: ImageCache,
    files: RefCell<HashMap<PathBuf, Image>>,
    /// By their addresses.
    web: RefCell<HashMap<String, Image>>,
    downloads: Cell<u64>,
    /// Those of a room that were not asked for yet.
    wanted: RefCell<Vec<(PathBuf, Sender<Fetched>)>>,
    waker: rune::Waker,
}

type Fetched = Result<Vec<u8>, String>;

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

pub fn is_svg(doc: &Doc) -> bool {
    doc.path
        .as_deref()
        .is_some_and(|path| extension(path) == "svg")
}

pub fn is_markdown(doc: &Doc) -> bool {
    let language = doc.language.as_ref();
    language.is_some_and(|language| language.highlight.as_deref() == Some("markdown"))
}

impl Pictures {
    pub fn new(waker: rune::Waker) -> Self {
        // SVG files, such as badges, have no text without a font.
        ImageCache::seed_default_svg_fonts_if_unset(&[SVG_FONT], settings::SANS);
        Self {
            cache: ImageCache::new(waker.clone()),
            files: RefCell::default(),
            web: RefCell::default(),
            downloads: Cell::default(),
            wanted: RefCell::default(),
            waker,
        }
    }

    pub fn svg(&self, bytes: Vec<u8>) -> Image {
        self.cache.svg(bytes, SVG_SIZE, 1.0)
    }

    /// The image that a link in the file `from` names.
    pub fn get(&self, from: Option<&Path>, link: &str) -> Option<Image> {
        if link.starts_with("https://") {
            return Some(self.download(link.to_owned()));
        }
        if let Some(link) = link.strip_prefix("//") {
            return Some(self.download(format!("https://{link}")));
        }
        if link.contains("://") || link.starts_with("data:") {
            return None;
        }
        let link = link.split(['#', '?']).next().unwrap_or_default();
        beside(from?, link).map(|path| self.file(path))
    }

    /// Lets images that could not be shown be tried again.
    pub fn forget_failed(&self) {
        let works = |image: &Image| image.error().is_none();
        self.files.borrow_mut().retain(|_, image| works(image));
        self.web.borrow_mut().retain(|_, image| works(image));
    }

    /// Forgets the files of a room.
    fn forget_room(&self) {
        self.files.borrow_mut().retain(|path, _| !is_remote(path));
        self.wanted.borrow_mut().clear();
    }

    /// Loads an image in the background. The images are found again by their names, so this has a
    /// new key each time.
    fn fetch(&self, load: impl FnOnce() -> Fetched + Send + 'static) -> Image {
        let number = self.downloads.get();
        self.downloads.set(number + 1);
        let mut key = [0; 32];
        key[..8].copy_from_slice(&number.to_le_bytes());
        self.cache
            .fetch_keyed(key, move |_| load().map(Arc::from).map_err(ImageError))
    }

    /// Asks for an image of a room, once the window is not being drawn any more.
    fn ask(&self, path: &Path) -> Image {
        let (sender, came) = channel();
        self.wanted.borrow_mut().push((path.to_owned(), sender));
        (self.waker)();
        self.fetch(move || {
            let gone = |_| "there is no connection to the room".to_owned();
            came.recv().map_err(gone)?
        })
    }

    fn download(&self, url: String) -> Image {
        let mut web = self.web.borrow_mut();
        let load = |url: &String| {
            let url = url.clone();
            self.fetch(move || kod_core::web::get(&url))
        };
        web.entry(url).or_insert_with_key(load).clone()
    }

    fn file(&self, path: PathBuf) -> Image {
        let mut files = self.files.borrow_mut();
        let load = |path: &PathBuf| match is_remote(path) {
            true => self.ask(path),
            false => self.cache.file(path, SVG_SIZE, 1.0),
        };
        files.entry(path).or_insert_with_key(load).clone()
    }
}

impl App {
    /// Asks the room for the images that Markdown files in it show.
    pub fn sync_pictures(&mut self) {
        let Some(pictures) = &self.pictures else {
            return;
        };
        let wanted = std::mem::take(&mut *pictures.wanted.borrow_mut());
        for (path, sender) in wanted {
            self.ask_room(&path, Question::Bytes, move |answer| {
                sender.send(bytes_of(answer)).ok();
            });
        }
    }

    pub fn forget_room_pictures(&self) {
        if let Some(pictures) = &self.pictures {
            pictures.forget_room();
        }
    }

    /// Opens a file that is not text. It is read in the background.
    pub fn open_viewer(&mut self, path: PathBuf, kind: Kind) {
        let deliver = self.deliver();
        let id = self.take_id();
        if is_remote(&path) {
            let own = path.clone();
            self.ask_room(&path, Question::Bytes, move |answer| {
                let bytes = bytes_of(answer);
                thread::spawn(move || show(id, own, kind, || bytes, deliver));
            });
            return;
        }
        let own = path.clone();
        thread::spawn(move || show(id, path, kind, || read(&own), deliver));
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
            Err(e) => self.notice = Some(format!("Could not show {}: {e}", shown_path(&path))),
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
            | Viewer::Rebase
            | Viewer::Preview { .. } => None,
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
pub fn beside(path: &Path, link: &str) -> Option<PathBuf> {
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

/// The bytes that the owner's side of a room has sent.
fn bytes_of(answer: Answer) -> Result<Vec<u8>, String> {
    match answer {
        Answer::Bytes(bytes) => Ok(bytes),
        Answer::Failed(e) => Err(e),
        _ => Err("the room has sent something else".into()),
    }
}

/// Makes a file ready that is not text. Returns when nobody needs its pages any more.
fn show(
    id: DocId,
    path: PathBuf,
    kind: Kind,
    read: impl FnOnce() -> Result<Vec<u8>, String>,
    deliver: impl Fn(Message),
) {
    let opened = |result| Message::Viewed {
        id,
        path: path.clone(),
        result,
    };
    let bytes = match read() {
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
            Self::Settings
            | Self::Changes { .. }
            | Self::Graph
            | Self::Rebase
            | Self::Preview { .. } => String::new(),
            Self::Pdf(pages) => format!("Page {} of {}", pages.current + 1, pages.sizes.len()),
        }
    }
}

pub fn view(
    app: &App,
    doc: &Doc,
    viewer: &Viewer,
    [width, height]: [f32; 2],
    theme: &SyntaxTheme,
    k: &Kit,
) -> El {
    let id = doc.id;
    match viewer {
        Viewer::Preview { of, .. } => preview::view(app, doc, *of, [width, height], theme, k),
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

pub fn scroll(key: String, height: f32, child: El) -> El {
    let spec = ScrollSpec {
        stick_bottom: false,
    };
    col().key(key).w_full().h(height).scroll(spec).child(child)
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
