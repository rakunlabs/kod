//! The user's settings, from `settings.toml` in kod's configuration folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rune::{Family, TextStyle, Tx};
use serde::Deserialize;

use crate::app::{App, Message};

const DEFAULT_FONT: &str = "OpenMono";
const DEFAULT_FONT_FILE: &[u8] = include_bytes!("../../../assets/fonts/OpenMono-Regular.ttf");
/// What a new settings file contains.
const TEMPLATE: &str = include_str!("settings.toml");

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub font: String,
    pub font_size: f32,
    pub line_height: f32,
    pub ligatures: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font: DEFAULT_FONT.into(),
            font_size: 13.0,
            line_height: 1.5,
            ligatures: true,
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
        Ok(settings)
    }

    /// How the text in the editor is drawn.
    fn style(&self) -> TextStyle {
        let name = self.font.replace(['"', ','], "");
        // A font that is missing falls back to the default one.
        let families = format!("\"{name}\", \"{DEFAULT_FONT}\"");
        TextStyle {
            family: Family::try_intern(&families).unwrap_or(Family::Named(DEFAULT_FONT)),
            features: if self.ligatures {
                ""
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
    dir: Option<PathBuf>,
    /// The fonts that don't have to be installed.
    fonts: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            style: Settings::default().style(),
            dir: None,
            fonts: rune::text::add_static_font(DEFAULT_FONT_FILE),
        }
    }
}

impl Config {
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
        assert_eq!(shown.len(), 4);
        assert_eq!(
            Settings::parse(&shown.join("\n")).unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn refuses_mistakes() {
        for text in [
            "font_size = 0",
            "font_size = nan",
            "line_height = 9",
            "fnt = 1",
        ] {
            assert!(Settings::parse(text).is_err(), "{text}");
        }
    }
}
