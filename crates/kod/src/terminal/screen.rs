//! What is on the screen of a terminal. Ghostty keeps it, and knows what programs ask of it.

use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use libghostty_vt::color::{Palette as Colors, PaletteIndex, Rgb};
use libghostty_vt::effect::{self, ClipboardLocation, ClipboardMime, ClipboardWrite, Replied};
use libghostty_vt::fmt::Formatter;
use libghostty_vt::mode::Mode;
use libghostty_vt::point::{Coordinate, Point};
use libghostty_vt::render::{CellIterator, RenderState, RowIterator};
use libghostty_vt::report::{ColorScheme, SizeReportSize};
use libghostty_vt::screen::{CellWide, Screen as Which};
use libghostty_vt::selection::gesture::{
    Behavior, Behaviors, DragEvent, Geometry, Gesture, PressEvent, ReleaseEvent,
};
use libghostty_vt::style::{StyleColor, Underline};
use libghostty_vt::terminal::{CursorStyle, ScrollViewport};
use libghostty_vt::{Error, Terminal, key, mouse, paste};
use rune::{Key, KeyEvent, Mods};

use super::Size;
use super::images::{self, Images, Placed};

/// How far one can scroll back.
const HISTORY: usize = 10_000;
/// Programs can ask to not show a screen that is half drawn, but not for longer than this.
pub const HOLD: Duration = Duration::from_millis(150);

/// In milliseconds.
const SHORTEST_FRAME: u64 = 16;
/// Stands for a part of an image that a program placed with text.
const PLACEHOLDER: char = '\u{10EEEE}';

type Result<T> = libghostty_vt::error::Result<T>;

/// What programs ask for while their output is read.
struct Asked {
    input: Sender<Vec<u8>>,
    size: Size,
    dark: bool,
    title: bool,
    copied: Option<String>,
    held: bool,
}

impl effect::OnPtyWrite for Asked {
    fn on_pty_write(&mut self, _: &Terminal<'_>, data: &[u8]) {
        self.input.send(data.to_vec()).ok();
    }
}

impl effect::OnTitleChanged for Asked {
    fn on_title_changed(&mut self, _: &Terminal<'_>) {
        self.title = true;
    }
}

impl effect::OnRenderHold for Asked {
    fn on_render_hold(&mut self, _: &Terminal<'_>, held: bool) {
        self.held = held;
    }
}

impl effect::OnClipboardWrite for Asked {
    fn on_clipboard_write<'t>(
        &mut self,
        _: &'t Terminal<'_>,
        write: ClipboardWrite<'t>,
    ) -> Replied {
        if write.location() == ClipboardLocation::Standard {
            let mut contents = write.contents();
            let text = contents.find(|content| content.mime.starts_with(b"text/plain"));
            self.copied = text.map(|text| String::from_utf8_lossy(text.data).into_owned());
        }
        write.reply(Ok(())).finish()
    }
}

impl effect::OnSize for Asked {
    fn on_size(&mut self, _: &Terminal<'_>) -> Option<SizeReportSize> {
        let [cell_width, cell_height] = self.size.pixels;
        Some(SizeReportSize {
            rows: self.size.lines as u16,
            columns: self.size.columns as u16,
            cell_width,
            cell_height,
        })
    }
}

impl effect::OnColorScheme for Asked {
    fn on_color_scheme(&mut self, _: &Terminal<'_>) -> Option<ColorScheme> {
        Some(if self.dark {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        })
    }
}

impl effect::OnXtversion for Asked {
    fn on_xtversion<'t>(&mut self, _: &'t Terminal<'_>) -> Option<&'t [u8]> {
        Some(concat!("kod ", env!("CARGO_PKG_VERSION")).as_bytes())
    }
}

impl effect::OnDeviceAttributes for Asked {
    fn on_device_attributes(&mut self, _: &Terminal<'_>) -> Option<effect::DeviceAttributes> {
        Some(effect::DeviceAttributes {
            primary: effect::PrimaryDeviceAttributes::new(
                effect::ConformanceLevel::VT220,
                &[effect::DeviceAttributeFeature::ANSI_COLOR],
            ),
            secondary: effect::SecondaryDeviceAttributes {
                device_type: effect::DeviceType::VT220,
                firmware_version: 1,
                rom_cartridge: 0,
            },
            tertiary: effect::TertiaryDeviceAttributes::default(),
        })
    }
}

/// The colors that programs choose from.
#[derive(Clone, PartialEq)]
pub struct Theme {
    pub all: [Rgb; 256],
    pub text: Rgb,
    pub page: Rgb,
    pub dark: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub underline: bool,
    pub wavy: bool,
    pub strike: bool,
}

/// What is in a cell.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub text: char,
    /// What belongs to the character, such as accents and the other parts of an emoji.
    pub marks: Vec<char>,
    pub color: Rgb,
    pub ground: Option<Rgb>,
    pub look: Look,
    pub wide: bool,
    /// The second half of a wide one.
    pub tail: bool,
    pub selected: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum CaretShape {
    Block,
    Bar,
    Underline,
    Hollow,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Caret {
    pub column: usize,
    pub line: usize,
    pub shape: CaretShape,
    pub color: Option<Rgb>,
}

pub struct Row {
    pub cells: Vec<Cell>,
    /// Whether the text goes on in the next one.
    pub wraps: bool,
}

pub struct Drawn {
    pub rows: Vec<Row>,
    pub images: Vec<Placed>,
    pub caret: Option<Caret>,
}

#[derive(Clone, Copy)]
pub enum Pointer {
    Down,
    Move,
    Up,
    WheelUp,
    WheelDown,
}

pub enum Scroll {
    Bottom,
    Lines(isize),
}

pub struct Screen {
    terminal: Terminal<'static>,
    state: RenderState<'static>,
    rows: RowIterator<'static>,
    cells: CellIterator<'static>,
    keys: key::Encoder<'static>,
    mouse: mouse::Encoder<'static>,
    gesture: Gesture<'static>,
    images: Images,
    /// The clock of the images that move.
    start: Instant,
    theme: Option<Theme>,
    size: Size,
    /// Since when something is not shown because the program asked for that.
    waits: Option<Instant>,
}

impl Screen {
    pub fn new(size: Size, input: Sender<Vec<u8>>) -> Result<Self> {
        images::decode_pngs();
        let mut terminal = Terminal::new(size.columns as u16, size.lines as u16)?;
        // The limit in bytes is much lower by default.
        terminal
            .set_scrollback_max_bytes(usize::MAX)?
            .set_scrollback_max_lines(HISTORY)?;
        terminal.set_kitty_image_storage_limit(Some(images::MOST))?;
        // An emoji of several parts is one character.
        terminal.set_default_mode(Mode::GRAPHEME_CLUSTER, true)?;
        terminal.set_mode(Mode::GRAPHEME_CLUSTER, true)?;
        terminal
            .register_effects(Asked {
                input,
                size,
                dark: true,
                title: false,
                copied: None,
                held: false,
            })?
            .with_on_pty_write()?
            .with_on_title_changed()?
            .with_on_render_hold()?
            .with_on_clipboard_write()?
            .with_on_size()?
            .with_on_color_scheme()?
            .with_on_xtversion()?
            .with_on_device_attributes()?;
        let mut screen = Self {
            terminal,
            state: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            keys: key::Encoder::new()?,
            mouse: mouse::Encoder::new()?,
            gesture: Gesture::new()?,
            images: Images::new()?,
            start: Instant::now(),
            theme: None,
            size,
            waits: None,
        };
        screen.mouse.set_track_last_cell(true);
        screen.resize(size)?;
        Ok(screen)
    }

    /// Takes what programs print.
    pub fn write(&mut self, bytes: &[u8]) {
        self.terminal.vt_write(bytes);
        self.waits = if self.asked().is_some_and(|asked| asked.held) {
            self.waits.or_else(|| Some(Instant::now()))
        } else {
            None
        };
    }

    /// Moves images on that have several frames. Returns when the next one is due.
    pub fn move_images(&mut self) -> Option<Duration> {
        let now = self.start.elapsed().as_millis() as u64;
        let next = self.terminal.kitty_graphics().ok()?.tick_animation(now);
        let wait = next.ok()??.saturating_sub(now);
        Some(Duration::from_millis(wait.max(SHORTEST_FRAME)))
    }

    fn asked(&mut self) -> Option<&mut Asked> {
        self.terminal.effect_handler_mut().ok()
    }

    /// Whether the screen is not to be shown yet.
    pub fn waits(&self) -> bool {
        self.waits.is_some_and(|since| since.elapsed() < HOLD)
    }

    /// The title, if it is new. It is empty if there is none anymore.
    pub fn new_title(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.asked()?.title) {
            return None;
        }
        let title = self.terminal.title().ok()?;
        Some(String::from_utf8_lossy(title).trim().to_owned())
    }

    /// What a program put in the clipboard.
    pub fn copied(&mut self) -> Option<String> {
        self.asked()?.copied.take()
    }

    pub fn resize(&mut self, size: Size) -> Result<()> {
        self.size = size;
        if let Some(asked) = self.asked() {
            asked.size = size;
        }
        let [width, height] = size.pixels;
        self.mouse.set_size(mouse::EncoderSize {
            screen_width: size.columns as u32 * width,
            screen_height: size.lines as u32 * height,
            cell_width: width,
            cell_height: height,
            ..mouse::EncoderSize::default()
        })?;
        let (columns, lines) = (size.columns as u16, size.lines as u16);
        self.terminal.resize(columns, lines, width, height)
    }

    pub fn set_theme(&mut self, theme: Theme) -> Result<()> {
        if self.theme.as_ref() == Some(&theme) {
            return Ok(());
        }
        self.terminal
            .set_default_color_palette(Colors(theme.all))?
            .set_default_fg_color(theme.text)?
            .set_default_bg_color(theme.page)?;
        if let Some(asked) = self.asked() {
            asked.dark = theme.dark;
        }
        self.theme = Some(theme);
        Ok(())
    }

    pub fn has(&self, mode: Mode) -> bool {
        self.terminal.mode(mode).unwrap_or_default()
    }

    pub fn uses_mouse(&self) -> bool {
        self.terminal.is_mouse_tracking().unwrap_or_default()
    }

    /// Whether the wheel moves the caret of a program that has the whole screen.
    pub fn wheel_is_keys(&self) -> bool {
        matches!(self.terminal.active_screen(), Ok(Which::Alternate)) && self.has(Mode::ALT_SCROLL)
    }

    pub fn scroll(&mut self, to: Scroll) {
        let to = match to {
            Scroll::Bottom => ScrollViewport::Bottom,
            Scroll::Lines(lines) => ScrollViewport::Delta(lines),
        };
        self.terminal.scroll_viewport(to).ok();
    }

    pub fn paste(&mut self, text: &str) {
        // An escape could end the paste early and run the rest.
        let text = text.replace('\x1b', "").replace("\r\n", "\n");
        let options = paste::Options::new().with_allow_unsafe(true);
        let kinds = [ClipboardMime::new(b"text/plain")];
        let pasted = self
            .terminal
            .paste(options, &kinds, |_, to| to.write_all(text.as_bytes()));
        if let Err(e) = pasted {
            eprintln!("kod: could not paste: {e}");
        }
    }

    /// What a program gets for a key. Empty when the key means nothing to it. `base` is what the
    /// key types alone.
    pub fn encode(&mut self, event: &KeyEvent, base: Option<char>, repeats: bool) -> Vec<u8> {
        self.try_encode(event, base, repeats).unwrap_or_default()
    }

    fn try_encode(
        &mut self,
        event: &KeyEvent,
        base: Option<char>,
        repeats: bool,
    ) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let Some((key, typed)) = known(&event.key) else {
            return Ok(bytes);
        };
        let mut mods = event.mods;
        if matches!(event.key, Key::Text(_)) {
            // On Windows, AltGr is Ctrl and Alt. On macOS, Option types other letters.
            if mods.ctrl && mods.alt {
                (mods.ctrl, mods.alt) = (false, false);
            } else if cfg!(target_os = "macos") {
                mods.alt = false;
            }
        }
        let mut own = key::Event::new()?;
        own.set_action(if repeats {
            key::Action::Repeat
        } else {
            key::Action::Press
        })
        .set_key(key)
        .set_mods(own_mods(mods));
        if let Some(typed) = typed {
            let first = typed.chars().next();
            let alone = base.or(first.map(|char| char.to_ascii_lowercase()));
            if let Some(alone) = alone {
                own.set_unshifted_codepoint(alone);
            }
            if mods.shift {
                own.set_consumed_mods(key::Mods::SHIFT);
            }
            own.set_utf8(Some(typed));
        }
        self.keys.set_options_from_terminal(&self.terminal);
        self.keys.encode_to_vec(&own, &mut bytes)?;
        Ok(bytes)
    }

    /// What a program gets for the mouse. The place is in pixels.
    pub fn encode_mouse(&mut self, pointer: Pointer, [x, y]: [f32; 2], mods: Mods) -> Vec<u8> {
        let (action, button) = match pointer {
            Pointer::Down => (mouse::Action::Press, mouse::Button::Left),
            Pointer::Move => (mouse::Action::Motion, mouse::Button::Left),
            Pointer::Up => (mouse::Action::Release, mouse::Button::Left),
            Pointer::WheelUp => (mouse::Action::Press, mouse::Button::Four),
            Pointer::WheelDown => (mouse::Action::Press, mouse::Button::Five),
        };
        let mut bytes = Vec::new();
        let encoded = mouse::Event::new().and_then(|mut event| {
            event
                .set_action(action)
                .set_button(Some(button))
                .set_mods(own_mods(mods))
                .set_position(mouse::Position { x, y });
            let held = matches!(pointer, Pointer::Down | Pointer::Move);
            self.mouse
                .set_options_from_terminal(&self.terminal)
                .set_any_button_pressed(held)
                .encode_to_vec(&event, &mut bytes)
        });
        encoded.map_or_else(|_| Vec::new(), |()| bytes)
    }

    /// Selects with the mouse: letters, words or lines, by how often it was clicked. The place is
    /// in pixels.
    pub fn select(&mut self, pointer: Pointer, at: [f32; 2], clicks: u32) -> Result<()> {
        let [x, y] = at.map(|at| at.max(0.0));
        let [width, height] = self.size.pixels;
        let cell = Coordinate {
            x: ((x as u32 / width) as u16).min(self.size.columns as u16 - 1),
            y: (y as u32 / height).min(self.size.lines as u32 - 1),
        };
        let cell = self.terminal.grid_ref(Point::Viewport(cell))?;
        let (x, y) = (f64::from(x), f64::from(y));
        let selection = match pointer {
            Pointer::Down => {
                let behavior = match clicks {
                    0 | 1 => Behavior::Cell,
                    2 => Behavior::Word,
                    _ => Behavior::Line,
                };
                // Without a time, each press is a first one.
                let behaviors = Behaviors::new().with_single_click_behavior(behavior);
                let mut press = PressEvent::new()?;
                press.set_position(x, y)?.set_behaviors(&behaviors)?;
                press.apply(&mut self.gesture, &self.terminal, cell)?
            }
            Pointer::Move => {
                let geometry = Geometry {
                    columns: self.size.columns as u32,
                    cell_width: width,
                    padding_left: 0,
                    screen_height: self.size.lines as u32 * height,
                };
                let mut drag = DragEvent::new()?;
                drag.set_position(x, y)?;
                drag.apply(&mut self.gesture, &self.terminal, cell, geometry)?
            }
            _ => {
                let mut release = ReleaseEvent::new()?;
                return release.apply(&mut self.gesture, &self.terminal, Some(cell));
            }
        };
        self.terminal.set_selection(selection)?;
        Ok(())
    }

    pub fn clear_selection(&mut self) {
        self.terminal.set_selection(None).ok();
    }

    pub fn selected(&self) -> Option<String> {
        let selection = self.terminal.selection().ok()??;
        let mut formatter = Formatter::new(&self.terminal).ok()?;
        formatter.set_selection(Some(selection)).ok()?;
        formatter.set_unwrap(true).ok()?.set_trim(true).ok()?;
        let text = formatter.format_alloc(None).ok()?;
        Some(String::from_utf8_lossy(&text).into_owned())
    }

    /// All text, also what was scrolled away.
    #[cfg(test)]
    pub fn text(&self) -> String {
        let mut formatter = Formatter::new(&self.terminal).unwrap();
        String::from_utf8_lossy(&formatter.format_alloc(None).unwrap()).into_owned()
    }

    pub fn draw(&mut self) -> Result<Drawn> {
        self.waits = None;
        let snapshot = self.state.update(&self.terminal)?;
        let colors = snapshot.colors()?;
        let cursor = snapshot.cursor()?;
        let caret = cursor.viewport.filter(|_| cursor.visible).map(|at| Caret {
            column: at.x.into(),
            line: at.y.into(),
            shape: match cursor.visual_style {
                CursorStyle::Bar => CaretShape::Bar,
                CursorStyle::Underline => CaretShape::Underline,
                CursorStyle::BlockHollow => CaretShape::Hollow,
                _ => CaretShape::Block,
            },
            color: colors.cursor,
        });
        let mut drawn = Vec::with_capacity(self.size.lines);
        let mut rows = self.rows.update(&snapshot)?;
        while let Some(row) = rows.next() {
            let wraps = row.raw_row()?.is_wrapped()?;
            let mut line = Vec::with_capacity(self.size.columns);
            let mut cells = self.cells.update(row)?;
            while let Some(cell) = cells.next() {
                let raw = cell.raw_cell()?;
                let styled = cell.has_styling()?;
                let mut own = Cell {
                    text: ' ',
                    marks: Vec::new(),
                    color: colors.foreground,
                    ground: cell.bg_color()?,
                    look: Look::default(),
                    wide: false,
                    tail: false,
                    selected: cell.is_selected()?,
                };
                match raw.wide()? {
                    CellWide::Wide => own.wide = true,
                    CellWide::SpacerTail => own.tail = true,
                    CellWide::Narrow | CellWide::SpacerHead => {}
                }
                match cell.graphemes_len()? {
                    0 => {}
                    1 => own.text = raw.codepoint()?,
                    _ => {
                        let mut parts = cell.graphemes()?.into_iter();
                        own.text = parts.next().unwrap_or(' ');
                        own.marks = parts.collect();
                    }
                }
                if styled {
                    let style = cell.style()?;
                    own.color = match style.fg_color {
                        // Terminals show bold text in the bright version of the first eight.
                        StyleColor::Palette(PaletteIndex(index @ 0..=7)) if style.bold => {
                            colors.palette[usize::from(index) + 8]
                        }
                        _ => cell.fg_color()?.unwrap_or(colors.foreground),
                    };
                    if style.inverse {
                        let ground = own.ground.unwrap_or(colors.background);
                        own.ground = Some(std::mem::replace(&mut own.color, ground));
                    }
                    if style.invisible {
                        own.text = ' ';
                        own.marks.clear();
                    }
                    own.look = Look {
                        bold: style.bold,
                        italic: style.italic,
                        faint: style.faint,
                        underline: style.underline != Underline::None,
                        wavy: style.underline == Underline::Curly,
                        strike: style.strikethrough,
                    };
                }
                if own.text.is_control() || own.text == PLACEHOLDER {
                    own.text = ' ';
                    own.marks.clear();
                }
                line.push(own);
            }
            drawn.push(Row { cells: line, wraps });
        }
        let graphics = self.terminal.kitty_graphics()?;
        let images = self.images.placed(&snapshot, &graphics, self.size.pixels)?;
        snapshot.clean()?;
        Ok(Drawn {
            rows: drawn,
            images,
            caret,
        })
    }
}

fn own_mods(mods: Mods) -> key::Mods {
    let mut own = key::Mods::empty();
    own.set(key::Mods::SHIFT, mods.shift);
    own.set(key::Mods::ALT, mods.alt);
    own.set(key::Mods::CTRL, mods.ctrl);
    own
}

/// The key as Ghostty knows it, and what it types.
fn known(key: &Key) -> Option<(key::Key, Option<String>)> {
    use key::Key as To;
    let named = match key {
        Key::Text(text) if text == " " => return Some((To::Space, Some(text.clone()))),
        Key::Text(text) => return Some((To::Unidentified, Some(text.clone()))),
        Key::Command(char) => return Some((To::Unidentified, Some(char.to_string()))),
        Key::Enter => To::Enter,
        Key::Backspace => To::Backspace,
        Key::Tab => To::Tab,
        Key::Escape => To::Escape,
        Key::Delete => To::Delete,
        Key::Insert => To::Insert,
        Key::Up => To::ArrowUp,
        Key::Down => To::ArrowDown,
        Key::Left => To::ArrowLeft,
        Key::Right => To::ArrowRight,
        Key::Home => To::Home,
        Key::End => To::End,
        Key::PageUp => To::PageUp,
        Key::PageDown => To::PageDown,
        Key::Function(number @ 1..=25) => {
            To::try_from(To::F1 as i32 + i32::from(*number) - 1).ok()?
        }
        _ => return None,
    };
    Some((named, None))
}

/// Whether nothing went wrong. Only a lack of memory and the like can.
pub fn report<T>(result: std::result::Result<T, Error>) -> Option<T> {
    result.inspect_err(|e| eprintln!("kod: terminal: {e}")).ok()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver};

    use super::*;

    fn screen() -> (Screen, Receiver<Vec<u8>>) {
        let (sender, input) = mpsc::channel();
        let size = Size {
            columns: 20,
            lines: 4,
            cell: [8.0, 16.0],
            pixels: [8, 16],
        };
        (Screen::new(size, sender).unwrap(), input)
    }

    fn sent(input: &Receiver<Vec<u8>>) -> String {
        String::from_utf8(input.try_iter().flatten().collect()).unwrap()
    }

    #[test]
    fn encodes_keys() {
        let (mut screen, _input) = screen();
        let mut of = |key, mods| {
            let bytes = screen.encode(&KeyEvent { key, mods }, None, false);
            String::from_utf8(bytes).unwrap()
        };
        let text = |text: &str| Key::Text(text.into());
        let ctrl = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        assert_eq!(of(text("ğ"), Mods::NONE), "ğ");
        assert_eq!(of(text("A"), Mods::SHIFT), "A");
        assert_eq!(of(Key::Command('c'), ctrl), "\x03");
        assert_eq!(of(text(" "), ctrl), "\0");
        if !cfg!(target_os = "macos") {
            assert_eq!(of(text("f"), Mods::ALT), "\x1bf");
        }
        let alt_gr = Mods { alt: true, ..ctrl };
        assert_eq!(of(text("@"), alt_gr), "@");
        assert_eq!(of(Key::Enter, Mods::NONE), "\r");
        assert_eq!(of(Key::Tab, Mods::SHIFT), "\x1b[Z");
        assert_eq!(of(Key::Backspace, Mods::NONE), "\x7f");
        assert_eq!(of(Key::Backspace, ctrl), "\x08");
        assert_eq!(of(Key::Escape, Mods::NONE), "\x1b");
        assert_eq!(of(Key::Up, Mods::NONE), "\x1b[A");
        assert_eq!(of(Key::Right, ctrl), "\x1b[1;5C");
        assert_eq!(of(Key::Function(5), Mods::NONE), "\x1b[15~");
        assert_eq!(of(Key::Function(12), Mods::SHIFT), "\x1b[24;2~");
        assert_eq!(of(Key::CapsLock, Mods::NONE), "");

        screen.write(b"\x1b[?1h");
        let up = KeyEvent {
            key: Key::Up,
            mods: Mods::NONE,
        };
        assert_eq!(screen.encode(&up, None, false), b"\x1bOA");
        // With the newer protocol, programs can tell more keys apart.
        screen.write(b"\x1b[>1u");
        let mut of = |key, mods| {
            let bytes = screen.encode(&KeyEvent { key, mods }, None, false);
            String::from_utf8(bytes).unwrap()
        };
        assert_eq!(of(Key::Enter, Mods::SHIFT), "\x1b[13;2u");
        assert_eq!(of(Key::Command('i'), ctrl), "\x1b[105;5u");
        assert_eq!(of(text("ğ"), Mods::NONE), "ğ");
    }

    #[test]
    fn answers_programs() {
        let (mut screen, input) = screen();
        let theme = Theme {
            all: [Rgb { r: 1, g: 2, b: 3 }; 256],
            text: Rgb { r: 255, g: 0, b: 0 },
            page: Rgb { r: 0, g: 0, b: 255 },
            dark: false,
        };
        screen.set_theme(theme).unwrap();
        screen.write(b"\x1b[6n");
        assert_eq!(sent(&input), "\x1b[1;1R");
        screen.write(b"\x1b]11;?\x07");
        assert_eq!(sent(&input), "\x1b]11;rgb:0000/0000/ffff\x07");
        screen.write(b"\x1b[c\x1b[14t\x1b[?996n");
        assert_eq!(sent(&input), "\x1b[?62;22c\x1b[4;64;160t\x1b[?997;2n");
        screen.write(b"\x1b]2;top\x07\x1b]52;c;aGk=\x07");
        assert_eq!(screen.new_title().as_deref(), Some("top"));
        assert_eq!(screen.new_title(), None);
        assert_eq!(screen.copied().as_deref(), Some("hi"));
        // Reading the clipboard is not for programs.
        screen.write(b"\x1b]52;c;?\x07");
        assert!(!sent(&input).contains("aGk="));
    }

    #[test]
    fn a_paste_cannot_end_itself() {
        let (mut screen, input) = screen();
        screen.paste("a\r\nb\n");
        assert_eq!(sent(&input), "a\rb\r");
        screen.write(b"\x1b[?2004h");
        screen.paste("a\x1b[201~b");
        assert_eq!(sent(&input), "\x1b[200~a[201~b\x1b[201~");
    }

    #[test]
    fn draws_characters_and_their_looks() {
        let (mut screen, _input) = screen();
        screen.write("e\u{301}👩‍💻x\x1b[1;4:3;31mr\x1b[7mi".as_bytes());
        let drawn = screen.draw().unwrap();
        assert_eq!((drawn.rows.len(), drawn.rows[0].cells.len()), (4, 20));
        let cells = &drawn.rows[0].cells;
        assert_eq!(
            (cells[0].text, &cells[0].marks[..]),
            ('e', &['\u{301}'][..])
        );
        assert!(cells[1].wide && cells[2].tail);
        assert_eq!(cells[1].marks, ['\u{200d}', '💻']);
        assert_eq!(cells[3].text, 'x');
        assert!(cells[4].look.bold && cells[4].look.wavy);
        assert_eq!(cells[5].ground, Some(cells[4].color));
        let caret = drawn.caret.unwrap();
        assert_eq!((caret.column, caret.line), (6, 0));
        screen.write(b"\x1b[?25l");
        assert!(screen.draw().unwrap().caret.is_none());
    }

    #[test]
    fn shows_images() {
        let (mut screen, input) = screen();
        // Programs find out this way whether they can show some.
        screen.write(b"\x1b_Gi=9,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
        assert_eq!(sent(&input), "\x1b_Gi=9;OK\x1b\\");
        screen.write(b"\x1b[2;3H\x1b_Ga=T,f=32,s=1,v=1,i=1,c=4,r=2,q=2;/wAA/w==\x1b\\");
        let images = screen.draw().unwrap().images;
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].rect(), [16.0, 16.0, 32.0, 32.0]);
        assert!(images[0].over_text);
        // A red PNG of one pixel, under the text.
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";
        screen.write(format!("\x1b[H\x1b_Ga=T,f=100,i=2,z=-1;{png}\x1b\\").as_bytes());
        assert_eq!(sent(&input), "\x1b_Gi=2;OK\x1b\\");
        let images = screen.draw().unwrap().images;
        assert_eq!(images.len(), 2);
        assert!(!images[0].over_text && images[1].over_text);
        screen.write(b"\x1b_Ga=d\x1b\\");
        assert!(screen.draw().unwrap().images.is_empty());
        assert_eq!(screen.move_images(), None);
    }

    #[test]
    fn selects_letters_words_and_lines() {
        let (mut screen, _input) = screen();
        screen.write(b"one two three\r\nfour");
        let middle =
            |column: usize, line: usize| [column as f32 * 8.0 + 1.0, line as f32 * 16.0 + 8.0];
        screen.select(Pointer::Down, middle(4, 0), 1).unwrap();
        assert_eq!(screen.selected(), None);
        screen.select(Pointer::Move, middle(7, 0), 1).unwrap();
        screen.select(Pointer::Up, middle(7, 0), 1).unwrap();
        assert_eq!(screen.selected().as_deref(), Some("two"));
        assert!(screen.draw().unwrap().rows[0].cells[4].selected);
        screen.select(Pointer::Down, middle(9, 0), 2).unwrap();
        assert_eq!(screen.selected().as_deref(), Some("three"));
        screen.select(Pointer::Down, middle(1, 1), 3).unwrap();
        assert_eq!(screen.selected().as_deref(), Some("four"));
        screen.clear_selection();
        assert_eq!(screen.selected(), None);
    }

    #[test]
    fn programs_can_use_the_mouse() {
        let (mut screen, _input) = screen();
        assert!(!screen.uses_mouse());
        screen.write(b"\x1b[?1002h\x1b[?1006h");
        assert!(screen.uses_mouse());
        let mut of = |pointer, at| {
            let bytes = screen.encode_mouse(pointer, at, Mods::NONE);
            String::from_utf8(bytes).unwrap()
        };
        assert_eq!(of(Pointer::Down, [17.0, 17.0]), "\x1b[<0;3;2M");
        assert_eq!(of(Pointer::Move, [18.0, 17.0]), "");
        assert_eq!(of(Pointer::Move, [25.0, 17.0]), "\x1b[<32;4;2M");
        assert_eq!(of(Pointer::Up, [25.0, 17.0]), "\x1b[<0;4;2m");
        assert_eq!(of(Pointer::WheelUp, [1.0, 1.0]), "\x1b[<64;1;1M");
        screen.write(b"\x1b[?1049h");
        assert!(screen.wheel_is_keys());
    }

    #[test]
    fn half_a_screen_is_not_shown() {
        let (mut screen, _input) = screen();
        screen.write(b"\x1b[?2026hhalf");
        assert!(screen.waits());
        screen.write(b"\x1b[?2026l");
        assert!(!screen.waits());
    }

    #[test]
    fn keeps_what_was_scrolled_away() {
        let (mut screen, _input) = screen();
        let lines: String = (0..9_000).map(|line| format!("{line}\r\n")).collect();
        screen.write(lines.as_bytes());
        assert!(screen.text().starts_with("0\n1\n"));
        let first = |screen: &mut Screen| {
            screen.draw().unwrap().rows[0].cells[..4]
                .iter()
                .map(|c| c.text)
                .collect::<String>()
        };
        assert_eq!(first(&mut screen), "8997");
        screen.scroll(Scroll::Lines(-3));
        assert_eq!(first(&mut screen), "8994");
        screen.scroll(Scroll::Bottom);
        assert_eq!(first(&mut screen), "8997");
    }
}
