//! Which keys run which commands: the defaults, and the user's changes from `shortcuts.toml`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use kod_core::command::Command;
use kod_lang::{with_key, without_key};
use rune::{Chord, ChordKey, ChordMod, Key, KeyEvent, KeyPlatform, Tx};
use toml::{Table, Value};

use crate::app::App;

const TEMPLATE: &str = r#"# The user's own shortcuts. They apply as soon as you save this file.
# "Keyboard Shortcuts" in the settings lists all commands with their names, and can change them too.
#
# "mod" is Cmd on macOS and Ctrl elsewhere. The others are "ctrl", "alt", "shift" and "super".
# A command can have several shortcuts, or none.
#
# "view.toggle_wrap" = "alt+z"
# "file.save" = ["mod+s", "f12"]
# "app.quit" = []
"#;

thread_local! {
    /// What the menus and buttons show. They are drawn on one thread, in many places.
    static LABELS: RefCell<HashMap<Command, String>> = RefCell::default();
}

pub struct Shortcuts {
    /// The user's own come first, as one of them can also fit the keys of a default.
    keys: Vec<(Chord, Command)>,
    /// The commands that the user has changed.
    own: HashMap<Command, Vec<Chord>>,
}

fn parse(keys: &str) -> Chord {
    match Chord::parse(keys) {
        Ok(chord) => chord,
        Err(e) => panic!("{e}"),
    }
}

fn same(a: &Chord, b: &Chord) -> bool {
    a.same_keys(b, KeyPlatform::current())
}

/// Whether keys can be a shortcut. Others are needed to type and to move around.
fn is_usable(chord: &Chord) -> bool {
    use ChordMod::*;
    let held = [Primary, Ctrl, Alt, Super, Hyper];
    let types = matches!(
        chord.key(),
        ChordKey::Char(_)
            | ChordKey::Enter
            | ChordKey::Tab
            | ChordKey::Escape
            | ChordKey::Backspace
            | ChordKey::Delete
            | ChordKey::Home
            | ChordKey::End
            | ChordKey::PageUp
            | ChordKey::PageDown
            | ChordKey::Left
            | ChordKey::Right
            | ChordKey::Up
            | ChordKey::Down
    );
    !types || held.into_iter().any(|key| chord.has(key))
}

fn read_chords(value: &Value) -> Result<Vec<Chord>, String> {
    let one = |value: &Value| {
        let keys = value.as_str().ok_or("shortcuts have to be in quotes")?;
        let chord = Chord::parse(keys).map_err(|_| format!("\"{keys}\" is not a shortcut"))?;
        if is_usable(&chord) {
            Ok(chord)
        } else {
            Err(format!("\"{keys}\" needs a key such as mod or alt"))
        }
    };
    match value {
        Value::Array(all) => all.iter().map(one).collect(),
        // `file.save` without quotes is a table in a table.
        Value::Table(_) => Err("the name of the command has to be in quotes".into()),
        value => Ok(vec![one(value)?]),
    }
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self::new(HashMap::new())
    }
}

impl Shortcuts {
    fn new(own: HashMap<Command, Vec<Chord>>) -> Self {
        let mut keys = Vec::new();
        for &command in Command::ALL {
            let chords = own.get(&command).into_iter().flatten();
            keys.extend(chords.map(|&chord| (chord, command)));
        }
        let taken = keys.clone();
        let is_free = |chord: &Chord| !taken.iter().any(|(other, _)| same(other, chord));
        let mut labels = HashMap::new();
        for &command in Command::ALL {
            let shown = match own.get(&command) {
                Some(chords) => chords.first().copied(),
                None => {
                    let defaults = command.keys().iter().map(|keys| parse(keys));
                    let defaults: Vec<_> = defaults.filter(is_free).collect();
                    keys.extend(defaults.iter().map(|&chord| (chord, command)));
                    // Some are only shown, as text fields handle them.
                    let shown = command.shown_key().map(parse).filter(is_free);
                    shown.or(defaults.first().copied())
                }
            };
            if let Some(chord) = shown {
                labels.insert(command, chord.label());
            }
        }
        LABELS.set(labels);
        Self { keys, own }
    }

    /// Reads the user's file. What is wrong in it is left out, and the first mistake returned.
    fn read(text: &str) -> (Self, Option<String>) {
        let table: Table = match toml::from_str(text) {
            Ok(table) => table,
            Err(e) => return (Self::default(), Some(e.to_string().trim().to_owned())),
        };
        let mut own: HashMap<Command, Vec<Chord>> = HashMap::new();
        let mut mistake = None;
        for (id, value) in &table {
            let chords = match (Command::from_id(id), read_chords(value)) {
                (Some(command), Ok(chords)) => Ok((command, chords)),
                (None, Ok(_)) => Err(format!("there is no command \"{id}\"")),
                (_, Err(e)) => Err(format!("{id}: {e}")),
            };
            let twice = |chords: &[Chord]| {
                let mut others = own
                    .iter()
                    .flat_map(|(other, all)| all.iter().map(move |c| (c, other)));
                let found = others.find(|(chord, _)| chords.iter().any(|own| same(own, chord)));
                found.map(|(chord, other)| format!("{chord} is for {} and {id}", other.id()))
            };
            match chords {
                Ok((command, chords)) => {
                    mistake = mistake.or_else(|| twice(&chords));
                    own.insert(command, chords);
                }
                Err(e) => mistake = mistake.or(Some(e)),
            }
        }
        (Self::new(own), mistake)
    }

    pub fn find(&self, event: &KeyEvent, tx: &Tx) -> Option<Command> {
        let mut keys = self.keys.iter();
        let found = keys.find(|(chord, _)| chord.matches_tx(event, tx));
        found.map(|&(_, command)| command)
    }

    pub fn is_changed(&self, command: Command) -> bool {
        self.own.contains_key(&command)
    }

    /// How all shortcuts of a command are shown.
    pub fn labels(&self, command: Command) -> String {
        let own = self.keys.iter().filter(|(_, other)| *other == command);
        let labels: Vec<_> = own.map(|(chord, _)| chord.label()).collect();
        if labels.is_empty() {
            label(command)
        } else {
            labels.join(", ")
        }
    }

    fn user_of(&self, chord: &Chord) -> Option<Command> {
        let found = self.keys.iter().find(|(other, _)| same(other, chord));
        found.map(|&(_, command)| command)
    }
}

/// The shortcut to show for a command. Empty when it has none.
pub fn label(command: Command) -> String {
    LABELS.with_borrow(|labels| labels.get(&command).cloned().unwrap_or_default())
}

/// The title of a command, with its shortcut if it has one.
pub fn title(command: Command) -> String {
    match label(command) {
        keys if keys.is_empty() => command.title().to_owned(),
        keys => format!("{} ({keys})", command.title()),
    }
}

/// The keys that were pressed. `None` for those that can't be a shortcut.
fn pressed(event: &KeyEvent, tx: &Tx) -> Option<Chord> {
    let key = match &event.key {
        Key::Text(text) => {
            let typed = text.chars().next()?;
            ChordKey::Char(tx.key_base().unwrap_or(typed))
        }
        Key::Command(char) => ChordKey::Char(tx.key_base().filter(char::is_ascii).unwrap_or(*char)),
        Key::Enter => ChordKey::Enter,
        Key::Tab => ChordKey::Tab,
        Key::Escape => ChordKey::Escape,
        Key::Backspace => ChordKey::Backspace,
        Key::Delete => ChordKey::Delete,
        Key::Insert => ChordKey::Insert,
        Key::Home => ChordKey::Home,
        Key::End => ChordKey::End,
        Key::PageUp => ChordKey::PageUp,
        Key::PageDown => ChordKey::PageDown,
        Key::Left => ChordKey::Left,
        Key::Right => ChordKey::Right,
        Key::Up => ChordKey::Up,
        Key::Down => ChordKey::Down,
        Key::Function(number) => ChordKey::Function(*number),
        Key::Pause => ChordKey::Pause,
        _ => return None,
    };
    // How systems report the keys that are held differs, so the one that fits is looked for.
    use ChordMod::*;
    let mains: [&[ChordMod]; 6] = [
        &[],
        &[Primary],
        &[Ctrl],
        &[Super],
        &[Primary, Ctrl],
        &[Primary, Super],
    ];
    let others: [&[ChordMod]; 4] = [&[], &[Alt], &[Shift], &[Alt, Shift]];
    let all = mains
        .iter()
        .flat_map(|main| others.iter().map(move |other| [*main, *other]));
    let mut chords = all.map(|held| {
        let held = held.into_iter().flatten();
        held.fold(Chord::new(key), |chord, &key| chord.with(key))
    });
    let chord = chords.find(|chord| chord.matches_tx(event, tx));
    chord.filter(is_usable)
}

impl App {
    pub fn shortcuts_file(&self) -> Option<PathBuf> {
        Some(self.config.dir()?.join("shortcuts.toml"))
    }

    pub fn reload_shortcuts(&mut self) {
        let Some(file) = self.shortcuts_file() else {
            return;
        };
        let read = match fs::read_to_string(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            read => read.map_err(|e| e.to_string()),
        };
        let mistake = match read {
            Ok(text) => {
                let (shortcuts, mistake) = Shortcuts::read(&text);
                self.shortcuts = shortcuts;
                mistake
            }
            Err(e) => Some(e),
        };
        if let Some(e) = mistake {
            self.notice = Some(format!("There is a mistake in shortcuts.toml: {e}"));
        }
    }

    /// Takes the keys for the command that waits for new ones in the settings.
    pub fn record_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let shown = self.active_doc().is_some_and(|doc| doc.is_settings());
        let Some(command) = self.settings_page.recording.take().filter(|_| shown) else {
            return false;
        };
        if let Some(chord) = pressed(event, tx) {
            self.set_shortcut(command, Some(chord));
        } else {
            match event.key {
                Key::Escape => {}
                Key::Backspace | Key::Delete => self.set_shortcut(command, None),
                // It waits for keys that can be a shortcut.
                _ => self.settings_page.recording = Some(command),
            }
        }
        true
    }

    /// Gives a command one shortcut or none. The command that had it before loses it.
    fn set_shortcut(&mut self, command: Command, chord: Option<Chord>) {
        let list = |chords: &[Chord]| {
            let chords = chords.iter().map(|chord| Value::String(chord.to_string()));
            Value::Array(chords.collect())
        };
        let before = chord.and_then(|chord| self.shortcuts.user_of(&chord));
        let before = before.filter(|before| *before != command);
        let kept = before.zip(chord).and_then(|(before, chord)| {
            let mut chords = self.shortcuts.own.get(&before)?.clone();
            chords.retain(|other| !same(other, &chord));
            Some((before, list(&chords)))
        });
        let new = match chord {
            Some(chord) => Value::String(chord.to_string()),
            None => list(&[]),
        };
        let changed = self.change_shortcuts(|text| {
            let text = with_key(text, command.id(), &new)?;
            match &kept {
                Some((before, chords)) => with_key(&text, before.id(), chords),
                None => Ok(text),
            }
        });
        if let Some((before, chord)) = before.zip(chord).filter(|_| changed) {
            let (keys, title) = (chord.label(), before.title());
            self.notice = Some(format!("{keys} was the shortcut of {title} before"));
        }
    }

    pub fn reset_shortcut(&mut self, command: Command) {
        self.change_shortcuts(|text| without_key(text, command.id()));
    }

    /// Returns whether the file was changed.
    fn change_shortcuts(&mut self, change: impl FnOnce(&str) -> Result<String, String>) -> bool {
        let Some(file) = self.shortcuts_file() else {
            self.notice = Some("There is no home folder to keep the settings in".into());
            return false;
        };
        let mut docs = self.docs.iter();
        let open = docs.find(|doc| doc.path.as_ref() == Some(&file));
        let open = open.map(|doc| (doc.id, doc.dirty));
        if let Some((_, true)) = open {
            self.notice = Some("Save shortcuts.toml first".into());
            return false;
        }
        let changed = create(&file).and_then(|()| {
            let text = fs::read_to_string(&file).map_err(|e| e.to_string())?;
            fs::write(&file, change(&text)?).map_err(|e| e.to_string())
        });
        if let Err(e) = changed {
            let e = e.trim();
            self.notice = Some(format!("Could not change {}: {e}", file.display()));
            return false;
        }
        if let Some((id, _)) = open {
            self.reload(id);
        }
        self.reload_shortcuts();
        true
    }

    pub fn open_shortcuts_file(&mut self, tx: &mut Tx) {
        let Some(file) = self.shortcuts_file() else {
            return;
        };
        if let Err(e) = create(&file) {
            self.notice = Some(format!("Could not create {}: {e}", file.display()));
            return;
        }
        let mut docs = self.docs.iter();
        match docs.find(|doc| doc.path.as_ref() == Some(&file)) {
            Some(doc) => self.select(doc.id, tx),
            None => self.open_file(file, None),
        }
    }
}

fn create(file: &std::path::Path) -> Result<(), String> {
    let folder = file.parent().unwrap_or(file);
    let created = fs::create_dir_all(folder).and_then(|()| {
        let mut new = fs::File::create_new(file)?;
        io::Write::write_all(&mut new, TEMPLATE.as_bytes())
    });
    match created {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e.to_string()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_keys_come_before_the_defaults() {
        let text = r#"
            "view.toggle_wrap" = "Mod+S"
            "file.new" = ["f7", "alt+n"]
            "tab.close" = []
        "#;
        let (keys, mistake) = Shortcuts::read(text);
        assert_eq!(mistake, None);
        let of = |keys: &str| {
            Shortcuts::user_of(&Shortcuts::read(text).0, &parse(keys)).map(Command::id)
        };
        assert_eq!(of("mod+s"), Some("view.toggle_wrap"));
        assert_eq!(of("alt+n"), Some("file.new"));
        assert_eq!((of("mod+w"), of("mod+n"), of("alt+z")), (None, None, None));
        assert_eq!(of("mod+p"), Some("workspace.go_to_file"));
        assert_eq!(label(Command::NewFile), "F7");
        assert_eq!(title(Command::Save), "Save");
        assert_eq!(keys.labels(Command::CloseTab), "");
        assert!(keys.is_changed(Command::CloseTab) && !keys.is_changed(Command::Save));
    }

    #[test]
    fn says_what_is_wrong_and_uses_the_rest() {
        for (line, mistake) in [
            ("\"file.sav\" = \"f7\"", "no command"),
            ("\"file.save\" = \"mod+nokey\"", "not a shortcut"),
            ("\"file.save\" = \"a\"", "needs a key"),
            ("\"file.save\" = \"shift+enter\"", "needs a key"),
            ("\"file.save\" = 1", "in quotes"),
            ("file.save = \"f7\"", "name of the command"),
            (
                "\"file.save\" = \"mod+j\"\n\"file.new\" = \"mod+j\"",
                "is for",
            ),
        ] {
            let (keys, found) = Shortcuts::read(&format!("\"app.quit\" = \"f9\"\n{line}"));
            assert!(
                found.as_ref().is_some_and(|e| e.contains(mistake)),
                "{line}: {found:?}"
            );
            assert_eq!(keys.user_of(&parse("f9")), Some(Command::Quit));
        }
        assert!(Shortcuts::read("a = ").1.is_some());
        assert_eq!(Shortcuts::read(TEMPLATE).1, None);
        let shown: Vec<_> = TEMPLATE
            .lines()
            .filter(|line| line.contains(" = "))
            .collect();
        assert_eq!(Shortcuts::read(&shown.join("\n").replace("# ", "")).1, None);
    }
}
