//! The user's settings, from `settings.toml` in kod's configuration folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rune::{Family, TextStyle, Tx};
use serde::Deserialize;

use crate::app::{App, Message};
use crate::theme;

/// The font of everything but code. It comes with Rune.
pub const SANS: &str = "Inter";
const DEFAULT_FONT: &str = "OpenMono";
const DEFAULT_FONT_FILE: &[u8] = include_bytes!("../../../assets/fonts/OpenMono-Regular.ttf");
/// What a new settings file contains.
const TEMPLATE: &str = include_str!("settings.toml");

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Dark,
    Light,
    System,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AutoSave {
    Off,
    /// A moment after the last change.
    Delay,
    /// When the window loses the focus.
    Focus,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub theme: String,
    pub appearance: Appearance,
    pub font: String,
    pub font_size: f32,
    pub line_height: f32,
    pub ligatures: bool,
    pub minimap: bool,
    pub auto_save: AutoSave,
    pub format_on_save: bool,
    pub lint: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: theme::DEFAULT.into(),
            appearance: Appearance::Dark,
            font: DEFAULT_FONT.into(),
            font_size: 13.0,
            line_height: 1.5,
            ligatures: true,
            minimap: true,
            auto_save: AutoSave::Off,
            format_on_save: false,
            lint: true,
        }
    }
}

impl Settings {
    fn parse(text: &str) -> Result<Self, String> {
        let settings: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        let ranges = [
            ("font_size", settings.font_size, 6.0..=72.0),
            ("line_height", settings.line_height, 1.0..=3.0),
        ];
        for (name, value, range) in ranges {
            if !range.contains(&value) {
                let (from, to) = range.into_inner();
                return Err(format!("{name} has to be from {from} to {to}"));
            }
        }
        if theme::find(&settings.theme).is_none() {
            return Err(format!("there is no theme called {}", settings.theme));
        }
        Ok(settings)
    }

    /// The fonts of the text. One that is missing falls back to the default one.
    fn families(&self) -> &'static str {
        let name = self.font.replace(['"', ','], "");
        match Family::try_intern(&format!("\"{name}\", \"{DEFAULT_FONT}\"")) {
            Some(Family::Named(families)) => families,
            _ => DEFAULT_FONT,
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
    /// What [`Family::Mono`] stands for.
    pub families: &'static str,
    /// What it stands for in the window.
    families_shown: &'static str,
    /// The index in [`theme::all`].
    pub theme: usize,
    pub appearance: Appearance,
    pub minimap: bool,
    pub auto_save: AutoSave,
    pub format_on_save: bool,
    pub lint: bool,
    dir: Option<PathBuf>,
    /// The fonts that don't have to be installed.
    fonts: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        let settings = Settings::default();
        Self {
            style: settings.style(),
            families: settings.families(),
            families_shown: "",
            theme: 0,
            appearance: settings.appearance,
            minimap: settings.minimap,
            auto_save: settings.auto_save,
            format_on_save: settings.format_on_save,
            lint: settings.lint,
            dir: None,
            fonts: rune::text::add_static_font(DEFAULT_FONT_FILE),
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

impl App {
    pub fn load_settings(&mut self, dir: PathBuf) {
        self.config.dir = Some(dir);
        self.reload_settings();
    }

    /// Reads the settings again. Settings with a mistake leave the ones in use alone.
    pub fn reload_settings(&mut self) {
        let (Some(dir), Some(file)) = (&self.config.dir, self.config.file()) else {
            return;
        };
        for font in font_files(&dir.join("fonts")) {
            match fs::read(&font) {
                Ok(bytes) => self.config.fonts.extend(rune::text::add_font(bytes)),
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
        self.config.families = settings.families();
        self.config.theme = theme::find(&settings.theme).unwrap_or_default();
        self.config.appearance = settings.appearance;
        self.config.minimap = settings.minimap;
        self.config.auto_save = settings.auto_save;
        self.config.format_on_save = settings.format_on_save;
        self.config.lint = settings.lint;
        let font = settings.font;
        let known = |name: &String| name.eq_ignore_ascii_case(&font);
        if !self.config.fonts.iter().any(known) {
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

    pub fn open_settings(&mut self, tx: &mut Tx) {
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
        let line = format!("{name} = {}", value.into());
        let changed = create(&file).and_then(|()| {
            let text = fs::read_to_string(&file)?;
            fs::write(&file, with_setting(&text, name, &line))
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

/// Puts `line` where the setting is, or where the template mentions it.
fn with_setting(text: &str, name: &str, line: &str) -> String {
    let names = |line: &str| {
        let rest = line.trim_start().strip_prefix(name);
        rest.is_some_and(|rest| rest.trim_start().starts_with('='))
    };
    let mut lines: Vec<_> = text.lines().collect();
    let commented = |line: &&str| line.strip_prefix('#').is_some_and(names);
    let at = lines.iter().position(|line| names(line));
    match at.or_else(|| lines.iter().position(commented)) {
        Some(at) => lines[at] = line,
        None => lines.push(line),
    }
    lines.join("\n") + "\n"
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
        assert_eq!(shown.len(), 10);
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
    fn refuses_mistakes() {
        for text in [
            "font_size = 0",
            "font_size = nan",
            "line_height = 9",
            "fnt = 1",
            "theme = 'x'",
        ] {
            assert!(Settings::parse(text).is_err(), "{text}");
        }
    }
}
