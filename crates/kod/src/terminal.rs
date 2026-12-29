//! The terminals in the panel under the editor.

mod boxes;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::env;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{self, ClipboardType, Term, TermMode, viewport_to_point};
use alacritty_terminal::tty::{self, Shell};
use alacritty_terminal::vte::ansi::{Color as AnsiColor, CursorShape, NamedColor, Rgb};
use kod_core::command::Command;
use kod_core::wsl;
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

struct Listener(Box<dyn Fn(Event) + Send>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        (self.0)(event);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    columns: usize,
    lines: usize,
    cell: [f32; 2],
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

impl Size {
    fn window(self) -> WindowSize {
        WindowSize {
            num_lines: self.lines as u16,
            num_cols: self.columns as u16,
            cell_width: self.cell[0].round() as u16,
            cell_height: self.cell[1].round() as u16,
        }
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
            _ if index == NamedColor::Background as usize => self.page,
            _ => self.text,
        }
    }

    fn color(&self, color: AnsiColor, changed: &term::color::Colors) -> Color {
        let index = match color {
            AnsiColor::Spec(Rgb { r, g, b }) => return Color::srgb_u8(r, g, b),
            AnsiColor::Indexed(index) => index.into(),
            AnsiColor::Named(name) => {
                let dim = NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize;
                let index = name as usize;
                if dim.contains(&index) {
                    index - dim.start()
                } else {
                    index
                }
            }
        };
        match changed[index] {
            Some(Rgb { r, g, b }) => Color::srgb_u8(r, g, b),
            None => self.index(index),
        }
    }
}

/// A cell as it is drawn.
#[derive(Clone, Debug, PartialEq)]
struct Glyph {
    text: char,
    marks: Vec<char>,
    color: Color,
    ground: Option<Color>,
    flags: Flags,
    selected: bool,
}

type DrawnRow = (Vec<Glyph>, Rc<GridRow>);

pub struct Terminal {
    id: TerminalId,
    title: String,
    term: Arc<FairMutex<Term<Listener>>>,
    sender: EventLoopSender,
    size: Size,
    rows: RefCell<Vec<DrawnRow>>,
    /// A command to type once the shell is there.
    first: Option<String>,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // The thread hangs up on the shell when it ends.
        self.sender.send(Msg::Shutdown).ok();
    }
}

impl Terminal {
    fn write(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            self.sender.send(Msg::Input(bytes.into())).ok();
        }
    }

    /// Sends what the user typed.
    fn input(&self, bytes: impl Into<Vec<u8>>) {
        let mut term = self.term.lock();
        term.scroll_display(Scroll::Bottom);
        term.selection = None;
        drop(term);
        self.write(bytes);
    }

    fn paste(&self, text: &str) {
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        self.input(pasted(text, bracketed));
    }

    fn resize(&mut self, size: Size) {
        if self.size != size {
            self.size = size;
            self.term.lock().resize(size);
            self.sender.send(Msg::Resize(size.window())).ok();
        }
    }

    /// The cell at a position in the terminal, and which half of it.
    fn cell_at(&self, x: f32, y: f32) -> (Point<usize>, Side) {
        let [width, height] = self.size.cell;
        let column = (x / width).max(0.0);
        let line = ((y / height).max(0.0) as usize).min(self.size.lines - 1);
        let side = if column.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        let column = (column as usize).min(self.size.columns - 1);
        (Point::new(line, Column(column)), side)
    }

    fn report_mouse(&self, button: u8, pressed: bool, at: Point<usize>, mode: TermMode) {
        let (x, y) = (at.column.0 + 1, at.line + 1);
        if mode.contains(TermMode::SGR_MOUSE) {
            let end = if pressed { 'M' } else { 'm' };
            self.write(format!("\x1b[<{button};{x};{y}{end}"));
        } else if x.max(y) <= 223 {
            let button = if pressed { button } else { 3 };
            let at = [x as u8 + 32, y as u8 + 32];
            self.write([b"\x1b[M".as_slice(), &[button + 32], &at].concat());
        }
    }

    fn dragged(&self, drag: &Drag, shift: bool) {
        let (at, side) = self.cell_at(drag.x - PADDING, drag.y);
        let mut term = self.term.lock();
        let mode = *term.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !shift {
            drop(term);
            let moves = TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION;
            match drag.phase {
                Phase::Down => self.report_mouse(0, true, at, mode),
                Phase::Move if mode.intersects(moves) => self.report_mouse(32, true, at, mode),
                Phase::Move => {}
                Phase::Up => self.report_mouse(0, false, at, mode),
            }
            return;
        }
        let at = viewport_to_point(term.grid().display_offset(), at);
        match drag.phase {
            Phase::Down => {
                let kind = match drag.clicks {
                    0 | 1 => SelectionType::Simple,
                    2 => SelectionType::Semantic,
                    _ => SelectionType::Lines,
                };
                term.selection = Some(Selection::new(kind, at, side));
            }
            Phase::Move => {
                if let Some(selection) = &mut term.selection {
                    selection.update(at, side);
                }
            }
            Phase::Up => {}
        }
    }

    fn scrolled(&self, lines: i32, x: f32, y: f32) {
        let mut term = self.term.lock();
        let mode = *term.mode();
        let count = lines.unsigned_abs() as usize;
        if mode.intersects(TermMode::MOUSE_MODE) {
            drop(term);
            let button = if lines > 0 { 64 } else { 65 };
            let (at, _) = self.cell_at(x - PADDING, y);
            for _ in 0..count {
                self.report_mouse(button, true, at, mode);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            drop(term);
            let key = if lines > 0 { Key::Up } else { Key::Down };
            let bytes = encode(&key, Mods::NONE, mode).unwrap_or_default();
            self.write(bytes.repeat(count));
        } else {
            term.scroll_display(Scroll::Delta(lines));
        }
    }

    /// The text on the screen.
    #[cfg(all(test, unix))]
    pub fn screen(&self) -> String {
        let term = self.term.lock();
        let (first, last) = (Line(0), Line(self.size.lines as i32 - 1));
        let end = Point::new(last, Column(self.size.columns - 1));
        term.bounds_to_string(Point::new(first, Column(0)), end)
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
    let whole = |length: f32| (length * scale).round().max(1.0) / scale;
    let cell = [
        whole(rune::text::advance("0", style)),
        whole(style.line_height),
    ];
    let fit = |space: f32, cell: f32| (space / cell).floor().clamp(1.0, 1000.0) as usize;
    Size {
        columns: fit(area[0] - 2.0 * PADDING, cell[0]).max(2),
        lines: fit(area[1], cell[1]),
        cell,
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
        let listener = || {
            let deliver = self.deliver();
            let send = move |event| deliver(Message::Terminal { id, event });
            Listener(Box::new(send))
        };
        let area = self.terminals.area.unwrap_or([800.0, 240.0]);
        let size = self.terminals.size(area, self.config.terminal);
        let term = Term::new(term::Config::default(), &size, listener());
        let term = Arc::new(FairMutex::new(term));
        let pty = tty::new(&options(folder), size.window(), 0)?;
        let events = EventLoop::new(Arc::clone(&term), listener(), pty, false, false)?;
        let sender = events.channel();
        events.spawn();
        self.terminals.next_id += 1;
        self.terminals.all.push(Terminal {
            id,
            title: format!("Terminal {}", id + 1),
            term,
            sender,
            size,
            rows: RefCell::default(),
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
        let palette = self.terminals.palette.get();
        let all = &mut self.terminals.all;
        let Some(terminal) = all.iter_mut().find(|terminal| terminal.id == id) else {
            return;
        };
        match event {
            // The shell has printed something, so it reads what is typed.
            Event::Wakeup => {
                if let Some(line) = terminal.first.take() {
                    terminal.write(format!("{line}\r"));
                }
            }
            Event::Exit => self.close_terminal(id, tx),
            Event::Title(title) if !title.trim().is_empty() => terminal.title = title,
            Event::Title(_) | Event::ResetTitle => {
                terminal.title = format!("Terminal {}", id + 1);
            }
            Event::PtyWrite(text) => terminal.write(text),
            Event::ClipboardStore(ClipboardType::Clipboard, text) => tx.copy(text),
            Event::TextAreaSizeRequest(answer) => terminal.write(answer(terminal.size.window())),
            Event::ColorRequest(index, answer) => {
                if let Some(palette) = palette {
                    let [r, g, b, _] = bytes(palette.index(index), 1.0);
                    terminal.write(answer(Rgb { r, g, b }));
                }
            }
            _ => {}
        }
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
            if let Some(text) = terminal.term.lock().selection_to_string() {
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
            let up = event.key == Key::PageUp;
            let scroll = if up { Scroll::PageUp } else { Scroll::PageDown };
            terminal.term.lock().scroll_display(scroll);
            return true;
        }
        let mode = *terminal.term.lock().mode();
        let Some(bytes) = encode(&event.key, mods, mode) else {
            return false;
        };
        terminal.input(bytes);
        if event.key == Key::Enter {
            self.spawn_after(COMMAND_TIME, || Message::CommandRan);
        }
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
        if let Some(terminal) = self.terminals.active() {
            let mode = *terminal.term.lock().mode();
            if mode.contains(TermMode::FOCUS_IN_OUT) {
                terminal.write(if focused { "\x1b[I" } else { "\x1b[O" });
            }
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
            terminal.scrolled(lines as i32, wheel.x, wheel.y);
        }
        true
    }
}

/// The shell to run, and where.
fn options(root: Option<PathBuf>) -> tty::Options {
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let mut env = HashMap::from(
        [
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("TERM_PROGRAM", "kod"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned())),
    );
    let inside = root.as_deref().and_then(wsl::linux_path);
    let shell = inside.map(|(distro, path)| {
        // Names the variables that go on into WSL.
        let passed = env::var("WSLENV").unwrap_or_default();
        env.insert("WSLENV".into(), format!("COLORTERM:TERM_PROGRAM:{passed}"));
        let args = ["--distribution", distro, "--cd", &path];
        Shell::new("wsl.exe".into(), args.map(str::to_owned).to_vec())
    });
    let folder = root.or_else(|| env::var_os(home).map(PathBuf::from));
    tty::Options {
        working_directory: folder.filter(|_| shell.is_none()),
        shell,
        drain_on_exit: false,
        env,
        #[cfg(windows)]
        escape_args: true,
    }
}

fn pasted(text: &str, bracketed: bool) -> String {
    // An escape could end the paste early and run the rest.
    let text = text.replace('\x1b', "").replace("\r\n", "\n");
    let text = text.replace('\n', "\r");
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text
    }
}

/// What a terminal sends for a key. `None` when the key means nothing to it.
fn encode(key: &Key, mods: Mods, mode: TermMode) -> Option<Vec<u8>> {
    let ctrl = mods.ctrl;
    let code = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(ctrl);
    let letter = |end: char| {
        if code > 1 {
            format!("\x1b[1;{code}{end}")
        } else if mode.contains(TermMode::APP_CURSOR) {
            format!("\x1bO{end}")
        } else {
            format!("\x1b[{end}")
        }
    };
    let number = |number: u8| {
        if code > 1 {
            format!("\x1b[{number};{code}~")
        } else {
            format!("\x1b[{number}~")
        }
    };
    let alt = |text: &str| {
        if mods.alt {
            format!("\x1b{text}")
        } else {
            text.to_owned()
        }
    };
    let text = match key {
        Key::Up => letter('A'),
        Key::Down => letter('B'),
        Key::Right => letter('C'),
        Key::Left => letter('D'),
        Key::End => letter('F'),
        Key::Home => letter('H'),
        Key::Insert => number(2),
        Key::Delete => number(3),
        Key::PageUp => number(5),
        Key::PageDown => number(6),
        Key::Function(n @ 1..=4) => {
            let end = char::from(b'O' + n);
            if code > 1 {
                format!("\x1b[1;{code}{end}")
            } else {
                format!("\x1bO{end}")
            }
        }
        Key::Function(n @ 5..=12) => number([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)]),
        Key::Enter => alt("\r"),
        Key::Escape => alt("\x1b"),
        Key::Tab if mods.shift => "\x1b[Z".into(),
        Key::Tab => alt("\t"),
        Key::Backspace if ctrl => alt("\x08"),
        Key::Backspace => alt("\x7f"),
        Key::Command(char) if ctrl => alt(&control(*char)?),
        // On Windows, AltGr is Ctrl and Alt.
        Key::Text(text) if ctrl && !mods.alt => alt(&control(text.chars().next()?)?),
        Key::Text(text) if ctrl => text.clone(),
        Key::Text(text) => alt(text),
        _ => return None,
    };
    Some(text.into_bytes())
}

/// The character that Ctrl makes of `char`.
fn control(char: char) -> Option<String> {
    let byte = match char.to_ascii_lowercase() {
        char @ 'a'..='z' => char as u8 - b'a' + 1,
        ' ' | '@' | '2' => 0,
        '[' | '3' => 27,
        '\\' | '4' => 28,
        ']' | '5' => 29,
        '^' | '6' => 30,
        '_' | '-' | '/' | '7' => 31,
        '?' | '8' => 127,
        _ => return None,
    };
    Some(char::from(byte).to_string())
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
            .label("Close Terminal")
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
            .label(label)
            .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
            .build(k)
            .key(key)
    };
    let hide = IconButton::new(k.glyph.chevron_down)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(rune_kit::ControlSize::Small)
        .label("Hide Panel")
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
            terminal.rows.borrow_mut().clear();
        }
    }
    terminals.palette.set(Some(palette));
    let focused = terminals.focused && cx.window_focused();

    let term = terminal.term.lock();
    let content = term.renderable_content();
    let (offset, colors, cursor) = (content.display_offset, content.colors, content.cursor);
    let place = term::point_to_viewport(offset, cursor.point)
        .filter(|at| at.line < terminal.size.lines && cursor.shape != CursorShape::Hidden);
    let block = place.filter(|_| focused && cursor.shape == CursorShape::Block);

    let mut drawn = terminal.rows.borrow_mut();
    drawn.truncate(terminal.size.lines);
    let mut rows = Vec::with_capacity(terminal.size.lines);
    for line in 0..terminal.size.lines.min(term.screen_lines()) {
        let grid_line = Line(line as i32 - offset as i32);
        let cells = (0..term.columns()).map(|column| {
            let at = Point::new(grid_line, Column(column));
            let cell = &term.grid()[at];
            let flags = cell.flags;
            // Terminals show bold text in the bright version of the first eight colors.
            let fg = match cell.fg {
                AnsiColor::Named(name) if flags.contains(Flags::BOLD) => {
                    AnsiColor::Named(name.to_bright())
                }
                AnsiColor::Indexed(index @ 0..=7) if flags.contains(Flags::BOLD) => {
                    AnsiColor::Indexed(index + 8)
                }
                fg => fg,
            };
            let mut color = palette.color(fg, colors);
            let mut ground = match cell.bg {
                AnsiColor::Named(NamedColor::Background) => None,
                bg => Some(palette.color(bg, colors)),
            };
            if flags.contains(Flags::INVERSE) {
                let old = std::mem::replace(&mut color, ground.unwrap_or(palette.page));
                ground = Some(old);
            }
            if flags.contains(Flags::DIM) {
                color = color.alpha(color.a * 0.66);
            }
            if block == Some(Point::new(line, Column(column))) {
                (color, ground) = (palette.page, Some(palette.text));
            }
            let selection = content.selection.as_ref();
            Glyph {
                text: if flags.contains(Flags::HIDDEN) || cell.c.is_control() {
                    ' '
                } else {
                    cell.c
                },
                marks: cell.zerowidth().unwrap_or_default().to_vec(),
                color,
                ground,
                flags: flags
                    & (Flags::BOLD_ITALIC
                        | Flags::ALL_UNDERLINES
                        | Flags::STRIKEOUT
                        | Flags::WIDE_CHAR
                        | Flags::WIDE_CHAR_SPACER
                        | Flags::WRAPLINE),
                selected: selection.is_some_and(|selection| selection.contains(at)),
            }
        });
        let cells: Vec<Glyph> = cells.collect();
        match drawn.get(line) {
            Some((old, row)) if *old == cells => rows.push(Rc::clone(row)),
            old => {
                let new = old.is_none();
                let row = Rc::new(draw_row(
                    &cells,
                    style,
                    [width, height],
                    &palette,
                    terminals,
                ));
                rows.push(Rc::clone(&row));
                if new {
                    drawn.push((cells, row));
                } else {
                    drawn[line] = (cells, row);
                }
            }
        }
    }
    drop(drawn);
    drop(term);

    let columns = terminal.size.columns as u16;
    let mut body = grid(columns, width, height, rows).color(palette.text);
    if let Some(at) = place {
        body = body.grid_caret(at.column.0 as u16, at.line as u16);
    }
    let caret = place.map(|at| {
        let (x, y) = (at.column.0 as f32 * width, at.line as f32 * height);
        let caret = el().key("terminal-caret").absolute(PADDING + x, y);
        let caret = match cursor.shape {
            CursorShape::Block if focused => caret.size(width, height),
            CursorShape::Beam if focused => caret.size(2.0, height).fill(palette.text),
            CursorShape::Underline if focused => {
                let caret = el().key("terminal-caret");
                let caret = caret.absolute(PADDING + x, y + height - 2.0);
                caret.size(width, 2.0).fill(palette.text)
            }
            _ => caret.size(width, height).border(1.0, palette.text),
        };
        if focused { caret.ime_cursor() } else { caret }
    });
    let composing = place.filter(|_| !terminals.composing.is_empty()).map(|at| {
        let (x, y) = (at.column.0 as f32 * width, at.line as f32 * height);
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
                terminal.dragged(drag, tx.mods().shift);
            }
        })
        .child(body)
        .children(caret)
        .children(composing)
}

fn draw_row(
    cells: &[Glyph],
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
    let look = |cell: &Glyph| (cell.color, cell.flags & Flags::BOLD_ITALIC);
    let mut line = String::with_capacity(cells.len());
    let mut spans: Vec<Span> = Vec::new();
    let mut last = None;
    let mut alone = Vec::new();
    let mut lines = Vec::new();
    let mut shape = Shape::new();
    for (column, cell) in cells.iter().enumerate() {
        let start = line.len();
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let single = !wide && cell.marks.is_empty();
        let at = column as f32 * width;
        let mut draws = || boxes::draw(&mut shape, cell.text, at, [width, height], cell.color);
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) || (single && draws().is_some()) {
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
                span.color = Some(cell.color);
                if cell.flags.contains(Flags::BOLD) {
                    span.weight = Some(700.0);
                }
                if cell.flags.contains(Flags::ITALIC) {
                    span = span.italic();
                }
                spans.push(span);
                last = Some(look(cell));
            }
        }
        if cell.flags.intersects(Flags::ALL_UNDERLINES) {
            let under = TextDecoration::underline(start..end).color(cell.color);
            lines.push(if cell.flags.contains(Flags::UNDERCURL) {
                under.wavy()
            } else {
                under
            });
        }
        if cell.flags.contains(Flags::STRIKEOUT) {
            lines.push(TextDecoration::strikethrough(start..end).color(cell.color));
        }
    }
    let wraps = cells
        .last()
        .is_some_and(|cell| cell.flags.contains(Flags::WRAPLINE));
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
        row = row.cell(column, count, text, style, cell.color);
    }
    for run in cells
        .iter()
        .enumerate()
        .collect::<Vec<_>>()
        .chunk_by(|a, b| a.1.ground == b.1.ground)
    {
        if let Some(color) = run[0].1.ground {
            row = row.fill(run[0].0 as u16, (run[0].0 + run.len()) as u16, color);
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
    fn encodes_keys() {
        let of = |key, mods| {
            let bytes = encode(&key, mods, TermMode::empty());
            bytes.map(|bytes| String::from_utf8(bytes).unwrap())
        };
        let text = |text: &str| Key::Text(text.into());
        let ctrl = Mods {
            ctrl: true,
            ..Mods::CMD
        };
        assert_eq!(of(text("ğ"), Mods::NONE).unwrap(), "ğ");
        assert_eq!(of(Key::Command('c'), ctrl).unwrap(), "\x03");
        assert_eq!(of(text(" "), ctrl).unwrap(), "\0");
        assert_eq!(of(text("f"), Mods::ALT).unwrap(), "\x1bf");
        let alt_gr = Mods { alt: true, ..ctrl };
        assert_eq!(of(text("@"), alt_gr).unwrap(), "@");
        assert_eq!(of(Key::Up, Mods::NONE).unwrap(), "\x1b[A");
        assert_eq!(of(Key::Right, ctrl).unwrap(), "\x1b[1;5C");
        assert_eq!(of(Key::Function(5), Mods::NONE).unwrap(), "\x1b[15~");
        assert_eq!(of(Key::Function(12), Mods::SHIFT).unwrap(), "\x1b[24;2~");
        assert_eq!(of(Key::CapsLock, Mods::NONE), None);
        let up = encode(&Key::Up, Mods::NONE, TermMode::APP_CURSOR);
        assert_eq!(up.unwrap(), b"\x1bOA");
    }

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

    #[test]
    fn a_paste_cannot_end_itself() {
        assert_eq!(pasted("a\r\nb\n", false), "a\rb\r");
        let sneaky = pasted("a\x1b[201~b", true);
        assert_eq!(sneaky, "\x1b[200~a[201~b\x1b[201~");
    }
}
