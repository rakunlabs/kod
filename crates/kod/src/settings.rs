//! The user's settings, from `settings.toml` in kod's configuration folder.

mod about;
mod agents;
mod languages;
mod shortcuts;
mod window;

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use kod_core::modal::Style;
use kod_room::Access;
use rune::{Family, TextStyle, Tx};
use serde::{Deserialize, Serialize};

use crate::app::{App, Message};
use crate::lsp::Origin;
use crate::theme;

use kod_core::git::people::is_email;
use window::{Control, ENTRIES};
pub use window::{ICON, SAME_FONT, SettingsPage, page};

/// The font of everything but code. It comes with Rune.
pub const SANS: &str = "Inter";
const TERMINAL_LINE_HEIGHT: f32 = 1.25;
const DEFAULT_FONT: &str = "OpenMono";
/// The same font with the symbols that prompts use.
const SYMBOL_FONT: &str = "OpenMono Nerd";
const FONT_FILES: [&[u8]; 5] = [
    include_bytes!("../../../assets/fonts/OpenMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/OpenMono-Bold.ttf"),
    include_bytes!("../../../assets/fonts/OpenMono-Italic.ttf"),
    include_bytes!("../../../assets/fonts/OpenMono-BoldItalic.ttf"),
    include_bytes!("../../../assets/fonts/OpenMonoNerd-Regular.ttf"),
];
/// What a new settings file contains.
const TEMPLATE: &str = include_str!("settings.toml");

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Dark,
    Light,
    System,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AutoSave {
    Off,
    /// A moment after the last change.
    Delay,
    /// When the window loses the focus.
    Focus,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Keys {
    Standard,
    Vim,
    Helix,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TerminalColors {
    /// Those most terminals have.
    Standard,
    Theme,
}

/// In the order of [`crate::online::COLORS`].
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PersonColor {
    Blue,
    Orange,
    Green,
    Pink,
    Purple,
    Teal,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub theme: String,
    pub appearance: Appearance,
    pub font: String,
    pub font_size: f32,
    pub line_height: f32,
    pub keys: Keys,
    pub ligatures: bool,
    /// Empty for the font of the text.
    pub terminal_font: String,
    pub terminal_font_size: f32,
    pub terminal_colors: TerminalColors,
    pub wrap_lines: bool,
    pub minimap: bool,
    pub breadcrumbs: bool,
    pub sticky_lines: bool,
    pub indent_colors: bool,
    pub line_ends: bool,
    pub line_author: bool,
    pub inlay_hints: bool,
    pub run_buttons: bool,
    pub merge_versions: bool,
    pub temporary_tabs: bool,
    pub restore_tabs: bool,
    pub auto_save: AutoSave,
    pub format_on_save: bool,
    pub lint: bool,
    pub check_updates: bool,
    /// Whether AI agents can use the window.
    pub agents: bool,
    /// Whether the window can be in rooms with others.
    pub online: bool,
    pub online_server: String,
    /// Empty for the name of the user on this computer.
    pub online_name: String,
    pub online_color: PersonColor,
    /// Where commits of others can name the user. Empty for nowhere.
    pub commit_email: String,
    /// What agents of guests may do in new rooms.
    pub room_agents: Access,
    /// Whether guests of new rooms may save a copy.
    pub room_copies: bool,
    /// Whether language servers run for guests.
    pub room_servers: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: theme::DEFAULT.into(),
            appearance: Appearance::Dark,
            font: DEFAULT_FONT.into(),
            font_size: 13.0,
            line_height: 1.5,
            keys: Keys::Standard,
            ligatures: true,
            terminal_font: String::new(),
            terminal_font_size: 13.0,
            terminal_colors: TerminalColors::Standard,
            wrap_lines: false,
            minimap: true,
            breadcrumbs: true,
            sticky_lines: true,
            indent_colors: true,
            line_ends: true,
            line_author: false,
            inlay_hints: true,
            run_buttons: true,
            merge_versions: true,
            temporary_tabs: true,
            restore_tabs: true,
            auto_save: AutoSave::Off,
            format_on_save: false,
            lint: true,
            check_updates: true,
            agents: false,
            online: false,
            online_server: "https://kod.cafe".into(),
            online_name: String::new(),
            online_color: PersonColor::Blue,
            commit_email: String::new(),
            room_agents: Access::Write,
            room_copies: true,
            room_servers: true,
        }
    }
}

impl Settings {
    fn parse(text: &str) -> Result<Self, String> {
        let settings: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        let table = settings.table();
        for entry in ENTRIES {
            let Control::Number { from, to, .. } = entry.control else {
                continue;
            };
            let name = entry.name;
            let value = table.get(name).and_then(toml::Value::as_float);
            if !value.is_some_and(|value| (from..=to).contains(&value)) {
                return Err(format!("{name} has to be from {from} to {to}"));
            }
        }
        kod_room::server_address(&settings.online_server)?;
        if !settings.commit_email.is_empty() && !is_email(&settings.commit_email) {
            return Err("commit_email is not an email address".into());
        }
        if theme::find(&settings.theme).is_none() {
            return Err(format!("there is no theme called {}", settings.theme));
        }
        Ok(settings)
    }

    /// The settings by their names in the file.
    fn table(&self) -> toml::Table {
        match toml::Table::try_from(self) {
            Ok(table) => table,
            Err(e) => panic!("settings: {e}"),
        }
    }

    /// The fonts of the text. One that is missing falls back to the default one.
    fn families(&self) -> &'static str {
        let name = self.font.replace(['"', ','], "");
        match Family::try_intern(&format!("\"{name}\", \"{DEFAULT_FONT}\"")) {
            Some(Family::Named(families)) => families,
            _ => DEFAULT_FONT,
        }
    }

    /// How the text in the terminal is drawn.
    fn terminal(&self) -> TextStyle {
        // The one with the symbols comes last, as it has no bold letters.
        let own = [self.terminal_font.as_str(), &self.font];
        let own = own.into_iter().filter(|font| *font != SYMBOL_FONT);
        let fonts = own.chain([DEFAULT_FONT, SYMBOL_FONT]);
        let fonts = fonts.map(|font| font.replace(['"', ','], ""));
        let fonts = fonts.filter(|font| !font.trim().is_empty());
        let fonts: Vec<_> = fonts.map(|font| format!("\"{font}\"")).collect();
        let size = self.terminal_font_size;
        TextStyle {
            family: Family::try_intern(&fonts.join(", ")).unwrap_or(Family::Mono),
            features: "'calt' 0, 'liga' 0",
            ..TextStyle::new(size, 400.0).lh((size * TERMINAL_LINE_HEIGHT).round())
        }
    }

    /// How the text in the editor is drawn.
    fn style(&self) -> TextStyle {
        TextStyle {
            // Rune only draws tabs at their width in this family.
            family: Family::Mono,
            features: if self.ligatures {
                "'calt' 1, 'liga' 1"
            } else {
                "'calt' 0, 'liga' 0"
            },
            ..TextStyle::new(self.font_size, 400.0).lh((self.font_size * self.line_height).round())
        }
    }
}

/// The settings in use, and where they come from.
pub struct Config {
    pub style: TextStyle,
    pub terminal: TextStyle,
    /// What [`Family::Mono`] stands for.
    pub families: &'static str,
    /// What it stands for in the window.
    families_shown: &'static str,
    /// The index in [`theme::all`].
    pub theme: usize,
    pub settings: Settings,
    dir: Option<PathBuf>,
    /// The fonts that don't have to be installed.
    fonts: Vec<String>,
    /// The files that some of them came from.
    font_files: HashSet<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        let settings = Settings::default();
        Self {
            style: settings.style(),
            terminal: settings.terminal(),
            families: settings.families(),
            families_shown: "",
            theme: 0,
            settings,
            dir: None,
            fonts: FONT_FILES
                .into_iter()
                .flat_map(rune::text::add_static_font)
                .collect(),
            font_files: HashSet::new(),
        }
    }
}

impl Config {
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn file(&self) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join("settings.toml"))
    }
}

/// Reads the settings without a window.
pub fn read(dir: &Path) -> Result<Settings, String> {
    match fs::read_to_string(dir.join("settings.toml")) {
        Ok(text) => Settings::parse(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e.to_string()),
    }
}

impl App {
    pub fn load_settings(&mut self, dir: PathBuf) {
        self.config.dir = Some(dir);
        self.reload_settings();
        self.reload_shortcuts();
        self.load_accounts();
        self.watch_invitations();
    }

    /// Reads the settings again. Settings with a mistake leave the ones in use alone.
    pub fn reload_settings(&mut self) {
        let (Some(dir), Some(file)) = (&self.config.dir, self.config.file()) else {
            return;
        };
        for font in font_files(&dir.join("fonts")) {
            if self.config.font_files.contains(&font) {
                continue;
            }
            match fs::read(&font) {
                Ok(bytes) => {
                    self.config.fonts.extend(rune::text::add_font(bytes));
                    self.config.font_files.insert(font);
                }
                Err(e) => {
                    self.notice = Some(format!("Could not read the font {}: {e}", font.display()));
                }
            }
        }
        let read = match fs::read_to_string(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            read => read.map_err(|e| e.to_string()),
        };
        let settings = match read.and_then(|text| Settings::parse(&text)) {
            Ok(settings) => settings,
            Err(e) => {
                self.notice = Some(format!("Could not use the settings: {}", e.trim()));
                return;
            }
        };
        self.config.style = settings.style();
        self.config.terminal = settings.terminal();
        self.config.families = settings.families();
        self.config.theme = theme::find(&settings.theme).unwrap_or_default();
        let font = settings.font.clone();
        let old = std::mem::replace(&mut self.config.settings, settings);
        self.modes.set_style(match self.config.settings.keys {
            Keys::Standard => Style::Standard,
            Keys::Vim => Style::Vim,
            Keys::Helix => Style::Helix,
        });
        if !old.online {
            self.watch_invitations();
        }
        if old.lint != self.config.settings.lint {
            self.restart_linters();
            for doc in &mut self.docs {
                doc.marks
                    .retain(|mark| !matches!(mark.origin, Origin::Linter(_)));
            }
        }
        let terminal_font = self.config.settings.terminal_font.clone();
        for font in [font, terminal_font] {
            let known = |name: &String| name.eq_ignore_ascii_case(&font);
            if font.is_empty() || self.config.fonts.iter().any(known) {
                continue;
            }
            self.spawn(move || Message::FontChecked {
                installed: rune::text::installed_families()
                    .iter()
                    .any(|family| family.name().eq_ignore_ascii_case(&font)),
                font,
            });
        }
    }

    pub fn sync_font(&mut self, tx: &mut Tx) {
        let config = &mut self.config;
        if config.families_shown != config.families {
            config.families_shown = config.families;
            tx.set_font_families(SANS, config.families);
        }
    }

    /// Lists the fonts that suit code. The first time, this takes a while.
    pub fn list_fonts(&self) -> impl FnOnce() -> Message + Send + 'static {
        let mut names = self.config.fonts.clone();
        move || {
            let installed = rune::text::installed_families().iter();
            let installed = installed.filter(|family| family.monospace());
            names.extend(installed.map(|family| family.name().to_owned()));
            names.retain(|name| name != SYMBOL_FONT);
            names.sort_by_key(|name| name.to_lowercase());
            names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            Message::FontsListed(names)
        }
    }

    pub fn open_settings_file(&mut self, tx: &mut Tx) {
        let Some(file) = self.config.file() else {
            self.notice = Some("There is no home folder to keep the settings in".into());
            return;
        };
        if let Err(e) = create(&file) {
            self.notice = Some(format!("Could not create {}: {e}", file.display()));
            return;
        }
        match self
            .docs
            .iter()
            .find(|doc| doc.path.as_ref() == Some(&file))
        {
            Some(doc) => self.select(doc.id, tx),
            None => self.open_file(file, None),
        }
    }
}

impl App {
    /// Changes one setting in the file, and leaves the rest of the file as it is.
    pub fn change_setting(&mut self, name: &str, value: impl Into<toml::Value>) {
        let line = format!("{name} = {}", value.into());
        self.change_file(|text| with_setting(text, name, &line));
    }

    /// Goes back to the default of a setting.
    pub fn reset_setting(&mut self, name: &str) {
        self.change_file(|text| without_setting(text, name));
    }

    fn change_file(&mut self, change: impl FnOnce(&str) -> String) {
        let Some(file) = self.config.file() else {
            self.notice = Some("There is no home folder to keep the settings in".into());
            return;
        };
        let open = self
            .docs
            .iter()
            .find(|doc| doc.path.as_ref() == Some(&file));
        let open = open.map(|doc| (doc.id, doc.dirty));
        if let Some((_, true)) = open {
            self.notice = Some("Save the settings file first".into());
            return;
        }
        let changed = create(&file).and_then(|()| {
            let text = fs::read_to_string(&file)?;
            fs::write(&file, change(&text))
        });
        if let Err(e) = changed {
            self.notice = Some(format!("Could not change {}: {e}", file.display()));
            return;
        }
        if let Some((id, _)) = open {
            self.reload(id);
        }
        self.reload_settings();
    }
}

fn names(line: &str, name: &str) -> bool {
    let rest = line.trim_start().strip_prefix(name);
    rest.is_some_and(|rest| rest.trim_start().starts_with('='))
}

/// Puts `line` where the setting is, or where the template mentions it.
fn with_setting(text: &str, name: &str, line: &str) -> String {
    let mut lines: Vec<_> = text.lines().collect();
    let commented = |line: &&str| line.strip_prefix('#').is_some_and(|line| names(line, name));
    let at = lines.iter().position(|line| names(line, name));
    match at.or_else(|| lines.iter().position(commented)) {
        Some(at) => lines[at] = line,
        None => lines.push(line),
    }
    lines.join("\n") + "\n"
}

/// Puts back the line of the template that shows the default.
fn without_setting(text: &str, name: &str) -> String {
    let is_shown = |line: &&str| {
        let line = line.strip_prefix('#');
        line.is_some_and(|line| names(line, name))
    };
    let shown = text.lines().any(|line| is_shown(&line));
    let default = TEMPLATE.lines().find(is_shown).filter(|_| !shown);
    let lines = text.lines().filter_map(|line| {
        if names(line, name) {
            default
        } else {
            Some(line)
        }
    });
    lines.collect::<Vec<_>>().join("\n") + "\n"
}

fn create(file: &Path) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir.join("fonts"))?;
    }
    match fs::File::create_new(file) {
        Ok(mut new) => io::Write::write_all(&mut new, TEMPLATE.as_bytes()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

fn font_files(dir: &Path) -> Vec<PathBuf> {
    let is_font = |path: &PathBuf| {
        path.extension().is_some_and(|extension| {
            ["ttf", "otf", "ttc"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
    };
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<_> = entries.map(|entry| entry.path()).filter(is_font).collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_file_shows_the_defaults() {
        assert_eq!(Settings::parse(TEMPLATE).unwrap(), Settings::default());
        let is_setting = |line: &&str| line.starts_with("# ") && line.contains(" = ");
        let shown: Vec<_> = TEMPLATE
            .lines()
            .filter(is_setting)
            .map(|line| &line[2..])
            .collect();
        assert_eq!(shown.len(), 35);
        assert_eq!(
            Settings::parse(&shown.join("\n")).unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn changes_one_setting_in_place() {
        let of = |text, name| with_setting(text, name, "X");
        assert_eq!(of("# a\n# font = 1\nb = 2\n", "font"), "# a\nX\nb = 2\n");
        assert_eq!(of("# font = 1\nfont = 2\n", "font"), "# font = 1\nX\n");
        assert_eq!(of("font_size = 2", "font"), "font_size = 2\nX\n");
        assert_eq!(of("", "font"), "X\n");
    }

    #[test]
    fn puts_the_default_back() {
        let changed = with_setting(TEMPLATE, "font", "font = \"X\"");
        assert_ne!(changed, TEMPLATE);
        assert_eq!(without_setting(&changed, "font"), TEMPLATE);
        let both = "# font = 1\nfont = 2\nfont_size = 3\n";
        assert_eq!(without_setting(both, "font"), "# font = 1\nfont_size = 3\n");
    }

    #[test]
    fn refuses_mistakes() {
        for text in [
            "font_size = 0",
            "font_size = nan",
            "line_height = 9",
            "fnt = 1",
            "theme = 'x'",
            "online_server = 'a b'",
            "commit_email = 'a b'",
        ] {
            assert!(Settings::parse(text).is_err(), "{text}");
        }
    }
}
