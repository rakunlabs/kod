//! Shows files that are not text.

mod body;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use kod_room::{Answer, Copied, Digest, Question};
use rune::{
    Color, El, Image, ImageCache, ImageError, ImageLimits, Pixels, ScrollPos, ScrollSpec,
    SurfaceFit, Tx, col,
};
use rune_kit::Kit;
use rune_kit::syntax::SyntaxTheme;

use body::{Body, Parts};

use crate::app::{App, Doc, DocId, Message};
use crate::copies::{PIECE, TRIES, next_length};
use crate::graph;
use crate::history;
use crate::online::{is_remote, shown_path};
use crate::preview;
use crate::rebase;
use crate::settings;

/// Pictures in Markdown files are not larger than this. Rune also has this limit for them.
const MAX_PICTURE: u64 = 256 * 1024 * 1024;
/// Images with more pixels on a side are drawn smaller than they are.
const MAX_SIDE: f32 = 8192.0;
/// Others would need more memory than most computers have.
const MAX_PIXELS: u64 = 500_000_000;
/// Animations keep no more than this in memory.
const MAX_FRAMES: u64 = 128 * 1024 * 1024;
/// Files of a room that take longer say how far they are.
const PATIENCE: Duration = Duration::from_secs(1);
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
type OnFetched = Box<dyn FnOnce(&mut App, Result<Body, String>)>;

/// How what the user is told while a file of a room comes starts.
pub const LOADING: &str = "Loading ";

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
            let done = move |_: &mut App, body: Result<Body, String>| {
                drop(sender.send(body.map(Body::into_vec)));
            };
            self.fetch_from_room(&path, false, done);
        }
    }

    pub fn forget_room_pictures(&self) {
        if let Some(pictures) = &self.pictures {
            pictures.forget_room();
        }
    }

    /// Reads a file of the room. Without a connection, `done` never runs. With `show`, the user has
    /// asked for it, and is told how far it is.
    fn fetch_from_room(
        &mut self,
        path: &Path,
        show: bool,
        done: impl FnOnce(&mut App, Result<Body, String>) + 'static,
    ) {
        let Some(room) = &mut self.online.room else {
            return;
        };
        if show && !room.loading.insert(path.to_owned()) {
            return;
        }
        let fetch = Fetch {
            path: path.to_owned(),
            show,
            parts: Parts::new(),
            version: None,
            tries: 0,
            length: PIECE.0,
            started: Instant::now(),
            done: Box::new(done),
        };
        if room.pieces {
            fetch.ask(self);
        } else {
            self.ask_room(path, Question::Bytes, move |app, answer| {
                fetch.finish(app, bytes_of(answer).map(Body::Memory));
            });
        }
    }

    /// Closes the bar at the bottom. For a file that is on its way, that also stops it.
    pub fn close_notice(&mut self) {
        let notice = self.notice.take();
        if notice.is_some_and(|own| own.starts_with(LOADING))
            && let Some(room) = &mut self.online.room
        {
            room.loading.clear();
        }
    }

    /// Opens a file that is not text. It is read in the background.
    pub fn open_viewer(&mut self, path: PathBuf, kind: Kind) {
        let deliver = self.deliver();
        let id = self.take_id();
        if is_remote(&path) {
            let own = path.clone();
            self.fetch_from_room(&path, true, move |_, body| {
                thread::spawn(move || show(id, own, kind, || body, deliver));
            });
            return;
        }
        let own = path.clone();
        thread::spawn(move || {
            show(
                id,
                path,
                kind,
                || Body::read(&own).map_err(|e| e.to_string()),
                deliver,
            )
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

/// A file of a room that comes in pieces.
struct Fetch {
    path: PathBuf,
    show: bool,
    parts: Parts,
    /// That of the pieces in `parts`.
    version: Option<Digest>,
    tries: usize,
    /// How large a piece to ask for.
    length: u32,
    started: Instant,
    done: OnFetched,
}

impl Fetch {
    fn ask(self, app: &mut App) {
        let (path, asked) = (self.path.clone(), Instant::now());
        let (from, length) = (self.parts.len, self.length);
        let ask = |path| Question::Piece { path, from, length };
        app.ask_room(&path, ask, move |app, answer| {
            let copied = match answer {
                Answer::Copied(copied) => copied,
                Answer::Failed(e) => Err(e),
                _ => Err("the room has sent something else".into()),
            };
            self.take(app, copied, asked.elapsed());
        });
    }

    fn take(self, app: &mut App, copied: Result<Copied, String>, took: Duration) {
        let room = app.online.room.as_ref();
        if self.show && !room.is_some_and(|room| room.loading.contains(&self.path)) {
            // The user has stopped it.
            return;
        }
        match copied.map(|copied| (copied.size, copied)) {
            Err(e) => self.finish(app, Err(e)),
            Ok((size, _)) if !self.show && size > MAX_PICTURE => {
                let most = MAX_PICTURE / 1024 / 1024;
                self.finish(app, Err(format!("larger than {most} MB")));
            }
            Ok((size, copied)) => self.add(app, size, &copied, took),
        }
    }

    fn add(mut self, app: &mut App, size: u64, copied: &Copied, took: Duration) {
        let came = copied.bytes.len() as u64;
        let changed = self.version.is_some_and(|own| own != copied.version);
        let added = match changed {
            // What is there doesn't belong to the rest.
            true => self.parts.clear(),
            false => self.parts.push(&copied.bytes),
        };
        if let Err(e) = added {
            return self.finish(app, Err(e.to_string()));
        }
        if changed {
            (self.version, self.tries) = (None, self.tries + 1);
            return match self.tries < TRIES {
                true => self.ask(app),
                false => self.finish(app, Err("it changes all the time".into())),
            };
        }
        self.version = Some(copied.version);
        self.length = next_length(self.length, came, took);
        let have = self.parts.len;
        if have >= size {
            let parts = std::mem::replace(&mut self.parts, Parts::new());
            let body = parts.finish().map_err(|e| e.to_string());
            return self.finish(app, body);
        }
        if came == 0 {
            return self.finish(app, Err("the room has not sent all of it".into()));
        }
        if self.show && self.started.elapsed() >= PATIENCE {
            let megabytes = |bytes: u64| bytes as f64 / 1024.0 / 1024.0;
            let (have, size) = (megabytes(have), megabytes(size));
            app.notice = Some(format!("{}{have:.0} of {size:.0} MB", self.note()));
        }
        self.ask(app);
    }

    /// The start of what the user is told in the meantime.
    fn note(&self) -> String {
        format!("{LOADING}{}: ", shown_path(&self.path))
    }

    fn finish(self, app: &mut App, body: Result<Body, String>) {
        if self.show {
            if let Some(room) = &mut app.online.room {
                room.loading.remove(&self.path);
            }
            let note = self.note();
            app.notice.take_if(|own| own.starts_with(&note));
        }
        (self.done)(app, body);
    }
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
    read: impl FnOnce() -> Result<Body, String>,
    deliver: impl Fn(Message),
) {
    let opened = |result| Message::Viewed {
        id,
        path: path.clone(),
        result,
    };
    let body = match read() {
        Ok(body) => body,
        Err(e) => return deliver(opened(Err(e))),
    };
    if kind == Kind::Image {
        return deliver(opened(open_image(body)));
    }
    // A damaged file must not take the editor down.
    let work = AssertUnwindSafe(|| show_pdf(id, body, &deliver, &opened));
    let failed = match catch_unwind(work) {
        Ok(Ok(())) => return,
        Ok(Err(e)) => e,
        Err(_) => "the PDF is damaged".into(),
    };
    deliver(opened(Err(failed)));
}

fn open_image(body: Body) -> Result<Viewer, String> {
    let large = ImageLimits::new()
        .with_max_source_side(u32::MAX)
        .with_max_source_pixels(MAX_PIXELS)
        .with_max_source_alloc(MAX_PIXELS * 4)
        .with_stream_animations_over(MAX_FRAMES);
    if matches!(body, Body::Disk(..)) {
        // Something else with the name of an image doesn't have to go into memory.
        rune::probe_raster(body.as_ref(), large).map_err(|e| e.0)?;
    }
    let bytes: Arc<[u8]> = body.into_vec().into();
    let cache = ImageCache::new(Arc::new(|| {}));
    let mut image = cache.load(Arc::clone(&bytes));
    if image.wait().is_err() {
        // It may only be too large to be drawn as it is.
        let most = [MAX_SIDE; 2];
        image = cache.load_resized_with_limits(bytes, most, 1.0, SurfaceFit::Fit, large);
    }
    image.wait().map_err(|e| e.0.clone())?;
    let size = image.intrinsic_size().ok_or("the image is empty")?;
    Ok(Viewer::Image { image, size })
}

/// Draws the pages that are asked for until the tab closes.
fn show_pdf(
    id: DocId,
    body: Body,
    deliver: &impl Fn(Message),
    opened: &impl Fn(Result<Viewer, String>) -> Message,
) -> Result<(), String> {
    let pdf = Pdf::new(Arc::new(body)).map_err(|_| "it is damaged or needs a password")?;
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
    /// Whether the user has scrolled, and what is there now was drawn.
    #[cfg(test)]
    pub fn shows_later_page(&self) -> bool {
        self.current > PAGES_AROUND && self.drawn.contains_key(&self.current)
    }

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
