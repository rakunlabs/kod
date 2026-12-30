//! The choices in the status bar: indentation, line endings and zoom.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use kod_core::command::Command;
use kod_core::text::convert_indent;
use kod_lang::{Indent, IndentStyle};
use rune::{El, Tx, WheelEvent};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, MenuItem, MenuState, Placement};
use serde_json::{Map, Value};

use crate::app::{App, Doc};
use crate::debug::Breakpoints;
use crate::helpers::{self, Helpers};
use crate::view::shortcut;

/// How many folders to remember.
const RECENT: usize = 30;
const ZOOM_MIN: u16 = 50;
const ZOOM_MAX: u16 = 300;
const ZOOM_STEP: u16 = 10;
/// How far a trackpad moves for one step, in points.
const ZOOM_TRAVEL: f32 = 40.0;
const INDENT_WIDTHS: [u8; 3] = [2, 4, 8];

pub struct Zoom {
    pub percent: u16,
    /// Wheel movement that did not add up to a step yet.
    wheel: f32,
}

impl Default for Zoom {
    fn default() -> Self {
        Self {
            percent: 100,
            wheel: 0.0,
        }
    }
}

impl Zoom {
    pub fn factor(&self) -> f32 {
        f32::from(self.percent) / 100.0
    }
}

#[derive(Default)]
pub struct StatusMenus {
    indent: MenuState,
    ending: MenuState,
    zoom: MenuState,
}

impl StatusMenus {
    pub fn is_open(&self) -> bool {
        let menus = [&self.indent, &self.ending, &self.zoom];
        menus.into_iter().any(MenuState::is_open)
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }
}

pub fn read_state(file: &Path) -> io::Result<Map<String, Value>> {
    match fs::read(file) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(e),
    }
}

pub fn write_state(file: &Path, state: Map<String, Value>) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    // In one step, as another window may read it now.
    let new = file.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&new, Value::Object(state).to_string())?;
    fs::rename(new, file)
}

impl App {
    /// Reads what was kept from the last time, and keeps later changes in the same file.
    pub fn load_state(&mut self, file: PathBuf) {
        let state = read_state(&file).unwrap_or_default();
        if let Some(zoom) = state.get("zoom").and_then(Value::as_u64) {
            let zoom = u16::try_from(zoom).unwrap_or(ZOOM_MAX);
            self.zoom.percent = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        }
        if let Some(folders) = state.get("trusted").and_then(Value::as_array) {
            let folders = folders.iter().filter_map(Value::as_str);
            self.trust.folders = folders.map(PathBuf::from).collect();
        }
        if let Some(breakpoints) = state.get("breakpoints") {
            self.debug.breakpoints = Breakpoints::from_state(breakpoints);
        }
        if let Some(people) = state.get(helpers::STATE) {
            self.helpers = Helpers::from_state(people);
        }
        let size = |name: &str| state.get(name).and_then(Value::as_f64).map(|v| v as f32);
        self.graph.sizes.height = size("graph_height");
        self.graph.sizes.files = size("graph_files");
        self.state_file = Some(file);
    }

    /// Keeps one value for the next start.
    pub fn save_state(&mut self, name: &str, value: Value) {
        self.change_state(name, |old| *old = value);
    }

    /// Changes one of the kept values. Another window may have changed it, or the others.
    pub fn change_state(&mut self, name: &str, change: impl FnOnce(&mut Value)) {
        let Some(file) = &self.state_file else { return };
        let saved = read_state(file).and_then(|mut state| {
            change(state.entry(name).or_insert(Value::Null));
            write_state(file, state)
        });
        if let Err(e) = saved {
            self.notice = Some(format!("Could not write {}: {e}", file.display()));
        }
    }

    /// The folders that were opened. The last one comes first.
    pub fn recent_folders(&self) -> Vec<PathBuf> {
        let state = self.state_file.as_deref().map(read_state);
        let state = state.and_then(Result::ok).unwrap_or_default();
        let folders = state.get("folders").and_then(Value::as_array);
        let folders = folders.into_iter().flatten().filter_map(Value::as_str);
        folders.map(PathBuf::from).collect()
    }

    pub fn remember_folder(&mut self, folder: &Path) {
        // Another way to write it would lead elsewhere.
        let Some(folder) = folder.to_str() else {
            return;
        };
        let folder = Value::from(folder);
        self.change_state("folders", |known| {
            let mut folders = vec![folder.clone()];
            if let Some(known) = known.as_array_mut() {
                known.retain(|other| *other != folder);
                folders.append(known);
            }
            folders.truncate(RECENT);
            *known = folders.into();
        });
    }

    pub fn set_zoom(&mut self, percent: u16) {
        let percent = percent.clamp(ZOOM_MIN, ZOOM_MAX);
        if percent != self.zoom.percent {
            self.zoom.percent = percent;
            self.save_state("zoom", percent.into());
        }
    }

    pub fn step_zoom(&mut self, steps: i16) {
        let percent = self
            .zoom
            .percent
            .saturating_add_signed(steps.saturating_mul(ZOOM_STEP as i16));
        self.set_zoom(percent);
    }

    /// Zooms while Ctrl is held. Returns whether it took the wheel.
    pub fn zoom_wheel(&mut self, wheel: WheelEvent) -> bool {
        if !wheel.mods.primary() {
            self.zoom.wheel = 0.0;
            return false;
        }
        if !wheel.momentum {
            self.zoom.wheel += wheel.ticks.unwrap_or(wheel.dy / ZOOM_TRAVEL);
            let steps = self.zoom.wheel.trunc();
            self.zoom.wheel -= steps;
            self.step_zoom(steps as i16);
        }
        true
    }

    fn set_indent(&mut self, indent: Indent, tx: &mut Tx) {
        if let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) {
            doc.chosen_indent = Some(indent);
        }
        self.focus_editor(tx);
    }

    /// Rewrites the indentation the file already has.
    fn convert_indent(&mut self, style: IndentStyle, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let indent = Indent {
            style,
            ..doc.indent()
        };
        let width = indent.width.into();
        let text = convert_indent(&doc.edit.text, style == IndentStyle::Tab, width);
        self.set_indent(indent, tx);
        self.replace_text(&text, tx);
    }

    fn set_crlf(&mut self, crlf: bool, tx: &mut Tx) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        doc.format.crlf = crlf;
        doc.changed();
        let text = doc.edit.text.replace("\r\n", "\n");
        self.replace_text(&text, tx);
        self.focus_editor(tx);
    }

    /// Replaces the whole text in one undo step. The caret keeps its line, and its distance
    /// from the line's end.
    fn replace_text(&mut self, text: &str, tx: &mut Tx) {
        let Some(doc) = self.active_doc().filter(|doc| doc.edit.text != text) else {
            return;
        };
        let (before, after) = doc.edit.text.split_at(doc.edit.focus);
        let line = before.matches('\n').count();
        let rest = after.split('\n').next().unwrap_or_default();
        let rest = rest.trim_end_matches('\r').len();
        self.edit_active(tx, |edit| {
            edit.clear_extra_carets();
            edit.set_selection(0, edit.text.len());
            edit.insert(text);
            let start = edit.line_range(line).start;
            let end = text[start..].find('\n').map_or(text.len(), |at| start + at);
            let caret = end.saturating_sub(rest).max(start);
            edit.set_caret(text.floor_char_boundary(caret));
        });
    }
}

/// A label in the status bar that opens a menu.
fn status_menu(app: &App, key: &str, label: String, help: &str, k: &Kit) -> Menu {
    let trigger = Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .build(k)
        .key(format!("{key}-button"))
        .help(help);
    let menu = Menu::new(key)
        .label(help)
        .trigger(trigger)
        .placement(Placement::TopEnd);
    match app.active {
        Some(id) => menu.focus_return(app.editor_key(id)),
        None => menu,
    }
}

pub fn indent_menu(app: &App, doc: &Doc, k: &Kit, layer: &mut Vec<El>) -> El {
    let current = doc.indent();
    let mut menu = status_menu(app, "indent", indent_label(current), "Indentation", k)
        .open_state(&app.status_menus.indent, |app: &mut App| {
            &mut app.status_menus.indent
        });
    for style in [IndentStyle::Space, IndentStyle::Tab] {
        for width in INDENT_WIDTHS {
            let indent = Indent { style, width };
            menu = menu.item(
                MenuItem::new(indent_label(indent))
                    .key(format!("indent-{style:?}-{width}"))
                    .checked(indent == current)
                    .on_select_tx(move |app: &mut App, tx| app.set_indent(indent, tx)),
            );
        }
        menu = menu.separator();
    }
    for (style, name) in [(IndentStyle::Space, "Spaces"), (IndentStyle::Tab, "Tabs")] {
        menu = menu.item(
            MenuItem::new(format!("Convert File to {name}"))
                .key(format!("convert-{style:?}"))
                .on_select_tx(move |app: &mut App, tx| app.convert_indent(style, tx)),
        );
    }
    menu.build(k, layer)
}

fn indent_label(indent: Indent) -> String {
    match indent.style {
        IndentStyle::Space => format!("Spaces: {}", indent.width),
        IndentStyle::Tab => format!("Tabs: {}", indent.width),
    }
}

pub fn ending_menu(app: &App, doc: &Doc, k: &Kit, layer: &mut Vec<El>) -> El {
    let label = match doc.format.crlf {
        _ if doc.mixed_endings => "Mixed",
        true => "CRLF",
        false => "LF",
    };
    let mut menu = status_menu(app, "ending", label.into(), "Line endings", k)
        .open_state(&app.status_menus.ending, |app: &mut App| {
            &mut app.status_menus.ending
        });
    for (crlf, name) in [(false, "LF"), (true, "CRLF")] {
        menu = menu.item(
            MenuItem::new(name)
                .key(format!("ending-{name}"))
                .checked(!doc.mixed_endings && doc.format.crlf == crlf)
                .on_select_tx(move |app: &mut App, tx| app.set_crlf(crlf, tx)),
        );
    }
    menu.build(k, layer)
}

pub fn zoom_menu(app: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let label = format!("{}%", app.zoom.percent);
    let mut menu = status_menu(app, "zoom", label, "Zoom", k)
        .open_state(&app.status_menus.zoom, |app: &mut App| {
            &mut app.status_menus.zoom
        });
    for command in [Command::ZoomIn, Command::ZoomOut, Command::ResetZoom] {
        menu = menu.item(
            MenuItem::new(command.title())
                .key(command.id())
                .shortcut(shortcut(command))
                .on_select_tx(move |app: &mut App, tx| app.run(command, tx)),
        );
    }
    menu = menu.separator();
    for percent in [75, 100, 125, 150, 200] {
        menu = menu.item(
            MenuItem::new(format!("{percent}%"))
                .key(format!("zoom-{percent}"))
                .checked(app.zoom.percent == percent)
                .on_select_tx(move |app: &mut App, _| app.set_zoom(percent)),
        );
    }
    menu.build(k, layer)
}
