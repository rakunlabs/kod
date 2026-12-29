//! The terminals in the panel under the editor.

mod boxes;
mod images;
mod pty;
mod screen;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kod_core::command::Command;
use libghostty_vt::color::Rgb;
use libghostty_vt::mode::Mode;
use portable_pty::PtySize;
use rune::{
    Color, Cx, Drag, El, FontSmoothing, GridRow, Ime, Key, KeyEvent, Mods, Phase, Shape, Span,
    TextDecoration, TextStyle, Tx, WheelEvent, col, el, grid, row, text,
};
use rune_kit::syntax::{Syntax, SyntaxTheme};
use rune_kit::{IconButton, IconButtonVariant, Kit, glyphs};

use crate::app::{App, Message};
use crate::minimap::bytes;
use crate::settings::TerminalColors;
use crate::theme;

pub use self::pty::Event;
use self::pty::Pty;
use self::screen::{Caret, CaretShape, Cell as Glyph, Pointer, Screen, Scroll, Theme, report};

pub type TerminalId = u64;

const KEY: &str = "terminal";
const HEADER_HEIGHT: f32 = 28.0;
const PADDING: f32 = 8.0;
const MIN_HEIGHT: f32 = 80.0;
/// What the panel leaves for the editor.
const EDITOR_HEIGHT: f32 = 120.0;
/// Lines for each step of the wheel.
const WHEEL_LINES: f32 = 3.0;
/// How long a command gets before the files and git are looked at again.
const COMMAND_TIME: Duration = Duration::from_millis(700);
/// The longest time between two such looks while a command goes on printing.
const MAX_COMMAND_TIME: Duration = Duration::from_secs(10);

/// How long the window reads output before it draws again.
const READ_TIME: Duration = Duration::from_millis(6);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    columns: usize,
    lines: usize,
    cell: [f32; 2],
    /// The same in pixels.
    pixels: [u32; 2],
}

impl Size {
    fn window(self) -> PtySize {
        let (rows, cols) = (self.lines as u16, self.columns as u16);
        let [width, height] = self.pixels.map(|length| length as u16);
        PtySize {
            rows,
            cols,
            pixel_width: cols.saturating_mul(width),
            pixel_height: rows.saturating_mul(height),
        }
    }

    /// The pixels in a point.
    fn scale(self) -> f32 {
        self.pixels[1] as f32 / self.cell[1]
    }
}

/// The colors programs can choose from.
#[derive(Clone, Copy, PartialEq)]
struct Palette {
    ansi: [Color; 16],
    text: Color,
    page: Color,
    selection: Color,
}

/// The colors of Windows Terminal.
const DARK: [u32; 16] = [
    0x0c0c0c, 0xc50f1f, 0x13a10e, 0xc19c00, 0x0037da, 0x881798, 0x3a96dd, 0xcccccc, 0x767676,
    0xe74856, 0x16c60c, 0xf9f1a5, 0x3b78ff, 0xb4009e, 0x61d6d6, 0xf2f2f2,
];
/// Those of VS Code, as the others are hard to read on a light ground.
const LIGHT: [u32; 16] = [
    0x000000, 0xcd3131, 0x107c10, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555, 0x666666,
    0xcd3131, 0x14ce14, 0xb5ba00, 0x0451a5, 0xbc05bc, 0x0598bc, 0xa5a5a5,
];

impl Palette {
    fn new(colors: TerminalColors, k: &Kit, syntax: &SyntaxTheme) -> Self {
        let c = &k.c;
        if colors == TerminalColors::Standard {
            let ansi = if k.dark { DARK } else { LIGHT };
            let ansi = ansi.map(|rgb| {
                let [_, r, g, b] = rgb.to_be_bytes();
                Color::srgb_u8(r, g, b)
            });
            return Self {
                ansi,
                text: if k.dark { ansi[7] } else { c.text_base },
                page: c.page,
                selection: k.selection(),
            };
        }
        let base = [
            if k.dark { c.layer_03 } else { c.text_base },
            c.danger.fg,
            c.success.fg,
            c.warning.fg,
            c.info.fg,
            syntax.color(Syntax::Keyword),
            syntax.color(Syntax::Number),
            c.text_muted,
        ];
        let mut ansi = [c.text_base; 16];
        for (index, color) in base.into_iter().enumerate() {
            ansi[index] = color;
            ansi[index + 8] = color.mix(c.text_base, 0.25);
        }
        ansi[8] = c.text_faint;
        ansi[15] = c.text_base;
        Self {
            ansi,
            text: c.text_base,
            page: c.page,
            selection: k.selection(),
        }
    }

    /// The color with this number, as programs count them.
    fn index(&self, index: usize) -> Color {
        let level = |step: usize| if step == 0 { 0 } else { step as u8 * 40 + 55 };
        match index {
            0..=15 => self.ansi[index],
            16..=231 => {
                let cube = index - 16;
                Color::srgb_u8(level(cube / 36), level(cube / 6 % 6), level(cube % 6))
            }
            232..=255 => {
                let gray = (index - 232) as u8 * 10 + 8;
                Color::srgb_u8(gray, gray, gray)
            }
            _ => self.text,
        }
    }

    fn theme(&self, dark: bool) -> Theme {
        Theme {
            all: std::array::from_fn(|index| rgb(self.index(index))),
            text: rgb(self.text),
            page: rgb(self.page),
            dark,
        }
    }
}

fn rgb(color: Color) -> Rgb {
    let [r, g, b, _] = bytes(color, 1.0);
    Rgb { r, g, b }
}

fn color(Rgb { r, g, b }: Rgb) -> Color {
    Color::srgb_u8(r, g, b)
}

/// The caret can hide what is under it, which changes the row.
type DrawnRow = (Vec<Glyph>, bool, Option<usize>, Rc<GridRow>);

/// What was last drawn.
#[derive(Default)]
struct Picture {
    rows: Vec<DrawnRow>,
    images: Vec<images::Placed>,
    caret: Option<Caret>,
}

pub struct Terminal {
    id: TerminalId,
    title: String,
    screen: RefCell<Screen>,
    pty: Pty,
    size: Size,
    picture: RefCell<Picture>,
    /// When a look at the images that move is coming.
    frame_due: Option<Instant>,
    /// A command to type once the shell is there.
    first: Option<String>,
}

impl Terminal {
    /// Sends what the user typed.
    fn input(&self, bytes: impl Into<Vec<u8>>) {
        self.go_to_end();
        self.pty.write(bytes);
    }

    fn go_to_end(&self) {
        let mut screen = self.screen.borrow_mut();
        screen.scroll(Scroll::Bottom);
        screen.clear_selection();
    }

    fn paste(&self, text: &str) {
        self.go_to_end();
        self.screen.borrow_mut().paste(text);
    }

    /// Reads what programs printed. Returns whether there may be more.
    fn read(&mut self) -> bool {
        self.pty.listen();
        let start = Instant::now();
        let screen = self.screen.get_mut();
        while let Some(bytes) = self.pty.read() {
            screen.write(&bytes);
            if start.elapsed() > READ_TIME {
                return true;
            }
        }
        false
    }

    fn resize(&mut self, size: Size) {
        if self.size != size {
            self.size = size;
            report(self.screen.get_mut().resize(size));
            self.pty.resize(size.window());
        }
    }

    /// A position in the panel, in pixels of the text.
    fn place(&self, x: f32, y: f32) -> [f32; 2] {
        [x - PADDING, y].map(|at| at * self.size.scale())
    }

    fn dragged(&self, drag: &Drag, mods: Mods) {
        let pointer = match drag.phase {
            Phase::Down => Pointer::Down,
            Phase::Move => Pointer::Move,
            Phase::Up => Pointer::Up,
        };
        let at = self.place(drag.x, drag.y);
        let mut screen = self.screen.borrow_mut();
        if screen.uses_mouse() && !mods.shift {
            self.pty.write(screen.encode_mouse(pointer, at, mods));
        } else {
            report(screen.select(pointer, at, drag.clicks));
        }
    }

    fn scrolled(&self, lines: i32, wheel: &WheelEvent) {
        let count = lines.unsigned_abs() as usize;
        let mut screen = self.screen.borrow_mut();
        if screen.uses_mouse() {
            let pointer = if lines > 0 {
                Pointer::WheelUp
            } else {
                Pointer::WheelDown
            };
            let at = self.place(wheel.x, wheel.y);
            let bytes = screen.encode_mouse(pointer, at, wheel.mods);
            self.pty.write(bytes.repeat(count));
        } else if screen.wheel_is_keys() {
            let key = if lines > 0 { Key::Up } else { Key::Down };
            let event = KeyEvent {
                key,
                mods: Mods::NONE,
            };
            self.pty
                .write(screen.encode(&event, None, false).repeat(count));
        } else {
            screen.scroll(Scroll::Lines(-(lines as isize)));
        }
    }

    /// The text in it.
    #[cfg(all(test, unix))]
    pub fn screen(&self) -> String {
        self.screen.borrow().text()
    }
}

/// Every terminal, and the panel they are in.
#[derive(Default)]
pub struct Terminals {
    pub open: bool,
    pub focused: bool,
    all: Vec<Terminal>,
    active: TerminalId,
    next_id: TerminalId,
    /// The one that the buttons next to the code use.
    runs: Option<TerminalId>,
    /// `None` until it is first dragged.
    height: Option<f32>,
    /// The panel takes the space of the editor too.
    pub maximized: bool,
    /// Whether that was so when kod last looked.
    pub covered: bool,
    /// The space for the text, in points.
    area: Option<[f32; 2]>,
    /// The pixels in a point, with the zoom. `None` until the panel is first drawn.
    scale: Cell<Option<f32>>,
    wheel: f32,
    /// After which time to look at the files when a command prints more. `None` while the user
    /// types the next one.
    look_after: Option<Duration>,
    /// Whether a look at them is coming.
    look_due: bool,
    /// What an input method is composing.
    composing: String,
    palette: Cell<Option<Palette>>,
    /// Which characters are as wide as a cell, so that they can be drawn with the others.
    fitting: RefCell<HashMap<char, bool>>,
    style: Cell<Option<TextStyle>>,
}

impl Terminals {
    /// Whether the panel is shown in place of the editor.
    pub fn covers_editor(&self) -> bool {
        self.open && self.maximized && self.active().is_some()
    }

    fn size(&self, area: [f32; 2], style: TextStyle) -> Size {
        size(area, style, self.scale.get().unwrap_or(1.0))
    }

    pub fn active(&self) -> Option<&Terminal> {
        self.all.iter().find(|terminal| terminal.id == self.active)
    }
}

/// `scale` is the number of pixels in a point.
fn size(area: [f32; 2], style: TextStyle, scale: f32) -> Size {
    // Text is only sharp if every cell starts at a whole pixel.
    let lengths = [rune::text::advance("0", style), style.line_height];
    let pixels = lengths.map(|length| (length * scale).round().max(1.0));
    let cell = pixels.map(|length| length / scale);
    let fit = |space: f32, cell: f32| (space / cell).floor().clamp(1.0, 1000.0) as usize;
    Size {
        columns: fit(area[0] - 2.0 * PADDING, cell[0]).max(2),
        lines: fit(area[1], cell[1]),
        cell,
        pixels: pixels.map(|length| length as u32),
    }
}

impl Terminals {
    /// Hides the panel. What runs in it goes on.
    pub fn hide(&mut self) {
        self.open = false;
        self.focused = false;
    }
}

impl App {
    /// Shows the panel, goes to it, or hides it when it has the focus already.
    pub fn toggle_terminal(&mut self, tx: &mut Tx) {
        if self.terminals.open && self.terminals.focused {
            self.hide_terminals(tx);
        } else if self.terminals.all.is_empty() {
            self.new_terminal(tx);
        } else {
            self.show_terminal(self.terminals.active, tx);
        }
    }

    /// Gives the panel the space of the editor, or takes it back.
    pub fn maximize_terminal(&mut self, tx: &mut Tx) {
        if self.terminals.open {
            self.terminals.maximized = !self.terminals.maximized;
            tx.focus_when_shown(KEY, false);
        } else {
            self.toggle_terminal(tx);
            self.terminals.maximized = self.terminals.open;
        }
    }

    fn hide_terminals(&mut self, tx: &mut Tx) {
        self.terminals.hide();
        self.focus_editor(tx);
    }

    fn show_terminal(&mut self, id: TerminalId, tx: &mut Tx) {
        self.terminals.active = id;
        self.terminals.open = true;
        self.debug.open = false;
        tx.focus_when_shown(KEY, false);
    }

    pub fn new_terminal(&mut self, tx: &mut Tx) {
        // Shells run code from the folder too, such as git for the prompt.
        if self
            .root
            .as_deref()
            .is_some_and(|root| !self.is_trusted(root))
        {
            self.notice = Some("Trust the folder to use a terminal in it".into());
            self.ask_trust();
            return;
        }
        match self.start_terminal(self.root.clone(), None) {
            Ok(id) => self.show_terminal(id, tx),
            Err(e) => self.notice = Some(format!("Could not start a terminal: {e}")),
        }
    }

    /// Runs a command in a new terminal, in place of the one before it.
    pub fn run_in_terminal(&mut self, folder: PathBuf, line: String, tx: &mut Tx) {
        match self.start_terminal(Some(folder), Some(line)) {
            Ok(id) => {
                let old = self.terminals.runs.replace(id);
                self.terminals
                    .all
                    .retain(|terminal| Some(terminal.id) != old);
                self.show_terminal(id, tx);
            }
            Err(e) => self.notice = Some(format!("Could not start a terminal: {e}")),
        }
    }

    fn start_terminal(
        &mut self,
        folder: Option<PathBuf>,
        first: Option<String>,
    ) -> io::Result<TerminalId> {
        let id = self.terminals.next_id;
        let deliver = Arc::new(Mutex::new(self.deliver()));
        let tell = move |event| {
            let deliver = deliver.lock().unwrap_or_else(PoisonError::into_inner);
            deliver(Message::Terminal { id, event });
        };
        let area = self.terminals.area.unwrap_or([800.0, 240.0]);
        let size = self.terminals.size(area, self.config.terminal);
        let pty = Pty::start(folder, size.window(), tell)?;
        let screen =
            Screen::new(size, pty.sender()).map_err(|e| io::Error::other(e.to_string()))?;
        self.terminals.next_id += 1;
        self.terminals.all.push(Terminal {
            id,
            title: format!("Terminal {}", id + 1),
            screen: RefCell::new(screen),
            pty,
            size,
            picture: RefCell::default(),
            frame_due: None,
            first,
        });
        Ok(id)
    }

    /// Ends a terminal and what runs in it.
    fn close_terminal(&mut self, id: TerminalId, tx: &mut Tx) {
        let all = &mut self.terminals.all;
        let Some(at) = all.iter().position(|terminal| terminal.id == id) else {
            return;
        };
        all.remove(at);
        let next = all.get(at).or(all.last()).map(|terminal| terminal.id);
        match next {
            Some(next) if self.terminals.active == id => self.terminals.active = next,
            Some(_) => {}
            None => self.hide_terminals(tx),
        }
    }

    pub fn close_active_terminal(&mut self, tx: &mut Tx) {
        self.close_terminal(self.terminals.active, tx);
    }

    pub fn on_terminal(&mut self, id: TerminalId, event: Event, tx: &mut Tx) {
        let all = &mut self.terminals.all;
        let Some(terminal) = all.iter_mut().find(|terminal| terminal.id == id) else {
            return;
        };
        if matches!(event, Event::Ended) {
            terminal.pty.ended = true;
            return self.close_terminal(id, tx);
        }
        // The shell has printed something, so it reads what is typed.
        if let Some(line) = terminal.first.take() {
            terminal.pty.write(format!("{line}\r"));
        }
        let more = terminal.read();
        let screen = terminal.screen.get_mut();
        if let Some(title) = screen.new_title() {
            terminal.title = if title.is_empty() {
                format!("Terminal {}", id + 1)
            } else {
                title
            };
        }
        if let Some(text) = screen.copied() {
            tx.copy(text);
        }
        let waits = screen.waits();
        let now = Instant::now();
        let frame = if terminal.frame_due.is_none_or(|due| due <= now) {
            screen.move_images()
        } else {
            None
        };
        if let Some(wait) = frame {
            terminal.frame_due = Some(now + wait);
        }
        // Images that move are not something that a command prints.
        if frame.is_none() {
            self.look_at_files_soon();
        }
        if let Some(wait) = frame {
            let event = Event::Output;
            self.spawn_after(wait, move || Message::Terminal { id, event });
        }
        // The window draws in between.
        let again = if more {
            Some(Duration::from_millis(1))
        } else {
            waits.then_some(screen::HOLD)
        };
        if let Some(delay) = again {
            let event = Event::Output;
            self.spawn_after(delay, move || Message::Terminal { id, event });
        }
    }

    /// A command may have changed files. The last thing it prints is followed by a look at them,
    /// however long it runs.
    fn look_at_files_soon(&mut self) {
        let Some(delay) = self.terminals.look_after else {
            return;
        };
        if !std::mem::replace(&mut self.terminals.look_due, true) {
            self.terminals.look_after = Some((delay * 2).min(MAX_COMMAND_TIME));
            self.spawn_after(delay, || Message::CommandRan);
        }
    }

    pub fn command_ran(&mut self) {
        self.terminals.look_due = false;
        self.refresh_files();
    }

    /// Fits the terminals to the panel and the font.
    pub fn sync_terminals(&mut self) {
        if let Some(area) = self.terminals.area {
            let size = self.terminals.size(area, self.config.terminal);
            for terminal in &mut self.terminals.all {
                terminal.resize(size);
            }
        }
    }

    /// Handles a key while a terminal has the focus. `command` is what the key does elsewhere.
    pub fn terminal_key(
        &mut self,
        event: &KeyEvent,
        command: Option<Command>,
        tx: &mut Tx,
    ) -> bool {
        let Some(terminal) = self.terminals.active() else {
            return false;
        };
        let mods = event.mods;
        let mac = cfg!(target_os = "macos");
        // Programs in a terminal can't tell these from the ones without Shift.
        let own = if mac {
            mods.cmd
        } else {
            mods.ctrl && mods.shift && !mods.alt
        };
        if own && event.is_command('c') {
            if let Some(text) = terminal.screen.borrow().selected() {
                tx.copy(text);
            }
            return true;
        }
        if own && event.is_command('v') {
            tx.read_clipboard(|app: &mut App, content, _| {
                if let Some(terminal) = app.terminals.active() {
                    terminal.paste(content.text());
                }
            });
            return true;
        }
        if let Some(command) = command.filter(|command| !command.is_for_text()) {
            use Command::*;
            let always = matches!(
                command,
                ToggleTerminal | NewTerminal | NextTab | PreviousTab | ZoomIn | ZoomOut | ResetZoom
            );
            if own || always {
                self.run(command, tx);
                return true;
            }
        }
        if mods.shift && matches!(event.key, Key::PageUp | Key::PageDown) {
            let page = terminal.size.lines as isize;
            let lines = if event.key == Key::PageUp {
                -page
            } else {
                page
            };
            terminal.screen.borrow_mut().scroll(Scroll::Lines(lines));
            return true;
        }
        let (base, repeats) = (tx.key_base(), tx.key_repeat());
        let bytes = terminal.screen.borrow_mut().encode(event, base, repeats);
        if bytes.is_empty() {
            return false;
        }
        terminal.input(bytes);
        self.terminals.look_after = (event.key == Key::Enter).then_some(COMMAND_TIME);
        self.look_at_files_soon();
        true
    }

    pub fn on_ime(&mut self, event: &Ime) -> bool {
        if !self.terminals.focused {
            return false;
        }
        self.terminals.composing.clear();
        match event {
            Ime::Preedit(text, ..) => self.terminals.composing.push_str(text),
            Ime::Commit(text) => {
                if let Some(terminal) = self.terminals.active() {
                    terminal.input(text.as_bytes());
                }
            }
            _ => {}
        }
        true
    }

    fn terminal_focused(&mut self, focused: bool) {
        self.terminals.focused = focused;
        self.terminals.composing.clear();
        if let Some(terminal) = self.terminals.active()
            && terminal.screen.borrow().has(Mode::FOCUS_EVENT)
        {
            terminal
                .pty
                .write(if focused { "\x1b[I" } else { "\x1b[O" });
        }
        if !focused {
            self.refresh_files();
        }
    }

    fn terminal_wheel(&mut self, wheel: WheelEvent) -> bool {
        if wheel.mods.primary() {
            return false;
        }
        let Some(height) = self.terminals.active().map(|t| t.size.cell[1]) else {
            return false;
        };
        self.terminals.wheel += match wheel.ticks {
            Some(ticks) => ticks * WHEEL_LINES,
            None => wheel.dy / height,
        };
        let lines = self.terminals.wheel.trunc();
        self.terminals.wheel -= lines;
        if let Some(terminal) = self.terminals.active().filter(|_| lines != 0.0) {
            terminal.scrolled(lines as i32, &wheel);
        }
        true
    }
}

/// The panel. `room` is the height that it shares with the editor.
pub fn panel(app: &App, syntax: &SyntaxTheme, room: f32, cx: &mut Cx<App>, k: &Kit) -> Option<El> {
    let terminals = &app.terminals;
    let terminal = terminals.active().filter(|_| terminals.open)?;
    let most = (room - EDITOR_HEIGHT).max(MIN_HEIGHT);
    let height = terminals.height.unwrap_or(room * 0.35);
    let height = if terminals.maximized {
        room
    } else {
        height.clamp(MIN_HEIGHT, most)
    };

    let handle = el()
        .key("terminal-resize")
        .pin(Some(0.0), Some(-3.0), Some(0.0), None)
        .h(6.0)
        .cursor(rune::Cursor::ResizeRow)
        .on_drag(move |app: &mut App, drag: &mut Drag, _| match drag.phase {
            Phase::Down => drag.data = height,
            Phase::Move => {
                app.terminals.height = Some((drag.data - drag.dy).clamp(MIN_HEIGHT, most));
            }
            Phase::Up => {}
        });
    let screen = screen(app, terminal, syntax, cx, k);
    let panel = col()
        .key("terminal-panel")
        .w_full()
        .h(height)
        .fill(k.c.page)
        .child(el().w_full().h(1.0).fill(k.c.border_base))
        .child(header(terminals, k))
        .child(screen)
        .children((!terminals.maximized).then_some(handle));
    Some(panel)
}

fn header(terminals: &Terminals, k: &Kit) -> El {
    let tabs = terminals.all.iter().map(|terminal| {
        let id = terminal.id;
        let active = id == terminals.active;
        let ink = if active {
            k.c.text_base
        } else {
            k.c.text_faint
        };
        let close = IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(rune_kit::ControlSize::Mini)
            .help("Close Terminal")
            .on_press(move |app: &mut App, tx: &mut Tx| app.close_terminal(id, tx))
            .build(k);
        let title = text(terminal.title.clone())
            .font(k.ty.small)
            .color(ink)
            .truncate()
            .max_w(180.0);
        row()
            .key(format!("terminal-tab-{id}"))
            .role("button")
            .label(terminal.title.clone())
            .h_full()
            .px(8.0)
            .gap(6.0)
            .center_y()
            .fill(if active {
                k.c.pressed
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |app: &mut App, tx: &mut Tx| app.show_terminal(id, tx))
            .child(title)
            .child(close)
    });
    let button = |key, glyph, label, command| {
        IconButton::new(glyph)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(rune_kit::ControlSize::Small)
            .help(label)
            .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
            .build(k)
            .key(key)
    };
    let hide = IconButton::new(k.glyph.chevron_down)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(rune_kit::ControlSize::Small)
        .help("Hide Panel")
        .on_press(|app: &mut App, tx: &mut Tx| app.hide_terminals(tx))
        .build(k)
        .key("terminal-hide");
    row()
        .w_full()
        .h(HEADER_HEIGHT)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .fill(k.c.bg_deep)
        .children(tabs)
        .child(button(
            "terminal-new",
            &glyphs::PLUS,
            "New Terminal",
            Command::NewTerminal,
        ))
        .child(el().grow(1.0))
        .child(button(
            "terminal-maximize",
            if terminals.maximized {
                &theme::RESTORE
            } else {
                &theme::MAXIMIZE
            },
            if terminals.maximized {
                "Restore Panel"
            } else {
                "Maximize Panel"
            },
            Command::MaximizeTerminal,
        ))
        .child(hide)
}

fn screen(app: &App, terminal: &Terminal, syntax: &SyntaxTheme, cx: &mut Cx<App>, k: &Kit) -> El {
    let terminals = &app.terminals;
    terminals.scale.set(Some(cx.env().scale));
    let [width, height] = terminal.size.cell;
    let style = app.config.terminal;
    let style = style.tracking(width - rune::text::advance("0", style));
    let palette = Palette::new(app.config.settings.terminal_colors, k, syntax);
    if terminals.style.replace(Some(style)) != Some(style) {
        terminals.fitting.borrow_mut().clear();
        for terminal in &terminals.all {
            terminal.picture.borrow_mut().rows.clear();
        }
    }
    terminals.palette.set(Some(palette));
    let focused = terminals.focused && cx.window_focused();

    let mut picture = terminal.picture.borrow_mut();
    let mut own = terminal.screen.borrow_mut();
    report(own.set_theme(palette.theme(k.dark)));
    if (picture.rows.is_empty() || !own.waits())
        && let Some(drawn) = report(own.draw())
    {
        let block = drawn
            .caret
            .filter(|caret| focused && caret.shape == CaretShape::Block);
        picture.caret = drawn.caret;
        picture.images = drawn.images;
        picture.rows.truncate(drawn.rows.len());
        for (line, row) in drawn.rows.into_iter().enumerate() {
            let under = block.filter(|caret| caret.line == line);
            let under = under.map(|caret| caret.column);
            let old = picture.rows.get(line);
            if old.is_some_and(|(cells, wraps, at, _)| {
                (cells, *wraps, *at) == (&row.cells, row.wraps, under)
            }) {
                continue;
            }
            let mut cells = row.cells.clone();
            if let Some(cell) = under.and_then(|column| cells.get_mut(column)) {
                (cell.color, cell.ground) = (rgb(palette.page), Some(rgb(palette.text)));
            }
            let size = [width, height];
            let new = draw_row(&cells, row.wraps, style, size, &palette, terminals);
            let new = (row.cells, row.wraps, under, Rc::new(new));
            match picture.rows.get_mut(line) {
                Some(old) => *old = new,
                None => picture.rows.push(new),
            }
        }
    }
    drop(own);
    let rows: Vec<_> = picture.rows.iter().map(|row| Rc::clone(&row.3)).collect();
    let lines = rows.len();
    let place = picture.caret.filter(|caret| caret.line < lines);
    let scale = terminal.size.scale();
    let images = picture.images.iter().enumerate();
    let (over, under): (Vec<_>, Vec<_>) = images.partition(|(_, image)| image.over_text);
    let draw = |images: Vec<(usize, &images::Placed)>| {
        let images = images.into_iter();
        let images = images.map(|(index, image)| image.draw(index, scale, PADDING));
        images.collect::<Vec<_>>()
    };
    let (over, under) = (draw(over), draw(under));
    drop(picture);

    let columns = terminal.size.columns as u16;
    let mut body = grid(columns, width, height, rows).color(palette.text);
    if let Some(at) = place {
        body = body.grid_caret(at.column as u16, at.line as u16);
    }
    let caret = place.map(|at| {
        let (x, y) = (at.column as f32 * width, at.line as f32 * height);
        let caret = el().key("terminal-caret").absolute(PADDING + x, y);
        let ink = at.color.map_or(palette.text, color);
        let caret = match at.shape {
            CaretShape::Block if focused => caret.size(width, height),
            CaretShape::Bar if focused => caret.size(2.0, height).fill(ink),
            CaretShape::Underline if focused => {
                let caret = el().key("terminal-caret");
                let caret = caret.absolute(PADDING + x, y + height - 2.0);
                caret.size(width, 2.0).fill(ink)
            }
            _ => caret.size(width, height).border(1.0, ink),
        };
        if focused { caret.ime_cursor() } else { caret }
    });
    let composing = place.filter(|_| !terminals.composing.is_empty()).map(|at| {
        let (x, y) = (at.column as f32 * width, at.line as f32 * height);
        text(terminals.composing.clone())
            .key("terminal-composing")
            .font(style)
            .color(palette.text)
            .absolute(PADDING + x, y)
            .fill(k.c.layer_02)
    });
    let screen = if cfg!(target_os = "macos") {
        col()
    } else {
        // Sharper than the default, which puts letters between pixels.
        col().font_smoothing(FontSmoothing::Hinted)
    };
    screen
        .key(KEY)
        .label(terminal.title.clone())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pl(PADDING)
        .clip_rounded(0.0)
        .cursor(rune::Cursor::Text)
        .focusable(true)
        .focus_on_press()
        .no_focus_ring()
        .on_focus_change(|app: &mut App, focused, _| app.terminal_focused(focused))
        .on_layout_tx(|app: &mut App, [_, _, width, height], _| {
            app.terminals.area = Some([width, height]);
            app.sync_terminals();
        })
        .on_wheel(|app: &mut App, wheel, _| app.terminal_wheel(wheel))
        .on_drag(|app: &mut App, drag: &mut Drag, tx: &mut Tx| {
            if let Some(terminal) = app.terminals.active() {
                terminal.dragged(drag, tx.mods());
            }
        })
        .children(under)
        .child(body.key("terminal-text"))
        .children(over)
        .children(caret)
        .children(composing)
}

fn draw_row(
    cells: &[Glyph],
    wraps: bool,
    style: TextStyle,
    [width, height]: [f32; 2],
    palette: &Palette,
    terminals: &Terminals,
) -> GridRow {
    let mut fitting = terminals.fitting.borrow_mut();
    let mut fits = |char: char| {
        char.is_ascii()
            || *fitting.entry(char).or_insert_with(|| {
                let advance = rune::text::advance(&char.to_string(), style);
                (advance - width).abs() < 0.01
            })
    };
    let ink = |cell: &Glyph| {
        let color = color(cell.color);
        if cell.look.faint {
            color.alpha(color.a * 0.66)
        } else {
            color
        }
    };
    let look = |cell: &Glyph| (cell.color, cell.look);
    let mut line = String::with_capacity(cells.len());
    let mut spans: Vec<Span> = Vec::new();
    let mut last = None;
    let mut alone = Vec::new();
    let mut lines = Vec::new();
    let mut shape = Shape::new();
    for (column, cell) in cells.iter().enumerate() {
        let start = line.len();
        let wide = cell.wide;
        let single = !wide && cell.marks.is_empty();
        let at = column as f32 * width;
        let mut draws = || boxes::draw(&mut shape, cell.text, at, [width, height], ink(cell));
        if cell.tail || (single && draws().is_some()) {
            line.push(' ');
        } else if wide || !cell.marks.is_empty() || !fits(cell.text) {
            alone.push((column as u16, if wide { 2 } else { 1 }, cell));
            line.push(' ');
        } else {
            line.push(cell.text);
        }
        let end = line.len();
        match spans.last_mut().filter(|_| last == Some(look(cell))) {
            Some(span) => span.end = end as u32,
            None => {
                let mut span = Span::new(start, end);
                span.color = Some(ink(cell));
                if cell.look.bold {
                    span.weight = Some(700.0);
                }
                if cell.look.italic {
                    span = span.italic();
                }
                spans.push(span);
                last = Some(look(cell));
            }
        }
        if cell.look.underline {
            let under = TextDecoration::underline(start..end).color(ink(cell));
            lines.push(if cell.look.wavy { under.wavy() } else { under });
        }
        if cell.look.strike {
            lines.push(TextDecoration::strikethrough(start..end).color(ink(cell)));
        }
    }
    let mut row = GridRow::new(line, spans, style)
        .byte_order(true)
        .wraps(wraps)
        .text_decorations(lines)
        .shape(shape);
    for (column, count, cell) in alone {
        let text: String = std::iter::once(cell.text)
            .chain(cell.marks.iter().copied())
            .collect();
        // One that is wider than its place would cover the next one.
        let share = f32::from(count) * width / rune::text::advance(&text, style).max(1.0);
        let style = TextStyle {
            size: style.size * share.min(1.0),
            ..style
        };
        row = row.cell(column, count, text, style, ink(cell));
    }
    for run in cells
        .iter()
        .enumerate()
        .collect::<Vec<_>>()
        .chunk_by(|a, b| a.1.ground == b.1.ground)
    {
        if let Some(ground) = run[0].1.ground {
            row = row.fill(
                run[0].0 as u16,
                (run[0].0 + run.len()) as u16,
                color(ground),
            );
        }
    }
    for run in cells
        .iter()
        .enumerate()
        .collect::<Vec<_>>()
        .chunk_by(|a, b| a.1.selected == b.1.selected)
    {
        if run[0].1.selected {
            let (start, end) = (run[0].0 as u16, (run[0].0 + run.len()) as u16);
            row = row.fill(start, end, palette.selection);
        }
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_are_whole_pixels() {
        let style = TextStyle::new(13.0, 400.0).mono().lh(16.0);
        for scale in [1.0, 1.1, 1.25, 1.5, 2.0] {
            for length in size([800.0, 240.0], style, scale).cell {
                let pixels = length * scale;
                assert!((pixels - pixels.round()).abs() < 0.001, "{pixels}");
            }
        }
    }
}
