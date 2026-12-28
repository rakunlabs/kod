//! The section of the settings for languages. Changes go to the user's own language packs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::{fs, io};

use kod_lang::{Registry, command_line, split_command, with_key, without_key};
use rune::{Color, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SegmentedControl, TextInput};
use toml::{Table, Value};

use crate::app::App;

pub const SECTION: &str = "Languages";

#[derive(Default)]
pub struct LanguagesPage {
    /// The pack whose settings are shown.
    open: Option<String>,
    /// What is typed in its fields.
    fields: HashMap<Field, TextEdit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Field {
    Extensions,
    FileNames,
    Comment,
    IndentWidth,
    /// One past the last adds another.
    Server(usize),
    Linter(usize),
    Debugger,
}

impl Field {
    /// The key in the language pack.
    fn key(self) -> &'static str {
        match self {
            Self::Extensions => "extensions",
            Self::FileNames => "filenames",
            Self::Comment => "comment",
            Self::IndentWidth => "indent",
            Self::Server(_) => "lsp",
            Self::Linter(_) => "linter",
            Self::Debugger => "debugger",
        }
    }

    fn id(self) -> String {
        match self {
            Self::Server(at) | Self::Linter(at) => format!("language-{}-{at}", self.key()),
            _ => format!("language-{}", self.key()),
        }
    }

    /// What the field shows.
    fn read(self, pack: &Table) -> String {
        let value = pack.get(self.key());
        match self {
            Self::Extensions | Self::FileNames => {
                let items = value.and_then(Value::as_array).into_iter().flatten();
                let items: Vec<_> = items.filter_map(Value::as_str).collect();
                items.join(", ")
            }
            Self::Comment => value.and_then(Value::as_str).unwrap_or_default().into(),
            Self::IndentWidth => indent(pack).1.to_string(),
            Self::Server(at) | Self::Linter(at) => value
                .and_then(|all| all.get(at))
                .map_or(String::new(), line_of),
            Self::Debugger => value.map_or(String::new(), line_of),
        }
    }

    /// The new value of the key, or `None` when it can't be that.
    fn write(self, pack: &Table, typed: &str) -> Option<Value> {
        let typed = typed.trim();
        let old = pack.get(self.key());
        match self {
            Self::Extensions | Self::FileNames => {
                let items = typed.split([',', ' ']).map(str::trim);
                let items = items
                    .filter(|item| !item.is_empty())
                    .map(|item| match self {
                        Self::Extensions => item.trim_start_matches(['*', '.']).to_owned(),
                        _ => item.to_owned(),
                    });
                Some(items.map(Value::String).collect::<Vec<_>>().into())
            }
            Self::Comment => Some(typed.into()),
            Self::IndentWidth => {
                let width = typed.parse::<i64>().ok().filter(|w| (1..=16).contains(w))?;
                Some(indent_value(&indent(pack).0, width))
            }
            Self::Server(at) | Self::Linter(at) => {
                let mut all = old.and_then(Value::as_array).cloned().unwrap_or_default();
                match with_line(all.get(at), typed) {
                    Some(new) if at < all.len() => all[at] = new,
                    Some(new) => all.push(new),
                    None if at < all.len() => drop(all.remove(at)),
                    None => return None,
                }
                Some(all.into())
            }
            Self::Debugger => with_line(old, typed),
        }
    }
}

fn indent(pack: &Table) -> (String, i64) {
    let indent = pack.get("indent");
    let style = indent.and_then(|indent| indent.get("style")?.as_str());
    let width = indent.and_then(|indent| indent.get("width")?.as_integer());
    (style.unwrap_or("space").into(), width.unwrap_or(4))
}

fn indent_value(style: &str, width: i64) -> Value {
    let mut table = Table::new();
    table.insert("style".into(), style.into());
    table.insert("width".into(), width.into());
    table.into()
}

/// The command of a program, as it would be typed.
fn line_of(program: &Value) -> String {
    let command = program.get("command").and_then(Value::as_str);
    let args = program.get("args").and_then(Value::as_array);
    let args = args.into_iter().flatten().filter_map(Value::as_str);
    command_line(command.into_iter().chain(args))
}

/// A program with another command. The rest of its settings stay.
fn with_line(program: Option<&Value>, line: &str) -> Option<Value> {
    let mut words = split_command(line).into_iter();
    let command = words.next()?;
    let mut table = program
        .and_then(Value::as_table)
        .cloned()
        .unwrap_or_default();
    table.insert("command".into(), command.into());
    let args: Vec<_> = words.map(Value::String).collect();
    table.insert("args".into(), args.into());
    Some(table.into())
}

fn fields_of(pack: &Table) -> Vec<Field> {
    let count = |key: &str| pack.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    let mut fields = vec![
        Field::Extensions,
        Field::FileNames,
        Field::Comment,
        Field::IndentWidth,
    ];
    fields.extend((0..=count("lsp")).map(Field::Server));
    // A linter also needs a pattern, so new ones are for the file.
    fields.extend((0..count("linter")).map(Field::Linter));
    if pack.contains_key("debugger") {
        fields.push(Field::Debugger);
    }
    fields
}

impl App {
    fn language_file(&self, id: &str) -> Option<PathBuf> {
        Some(self.language_dir.as_ref()?.join(format!("{id}.toml")))
    }

    /// Reads the language packs again, and gives the open documents what is new.
    pub fn reload_languages(&mut self) {
        let mut languages = Registry::builtin();
        let dir = self.language_dir.as_deref();
        let errors = dir.map(|dir| languages.load_dir(dir)).unwrap_or_default();
        if let Some(e) = errors.first() {
            self.notice = Some(format!("Could not load a language pack: {e}"));
        }
        self.languages = languages;
        for id in self.docs.iter().map(|doc| doc.id).collect::<Vec<_>>() {
            self.update_language(id);
        }
        self.sync_servers();
        self.stop_idle_servers();
        self.fill_language_fields();
    }

    fn fill_language_fields(&mut self) {
        let page = &mut self.settings_page.languages;
        let pack = page.open.as_ref().and_then(|id| self.languages.table(id));
        let fields = pack.into_iter().flat_map(|pack| {
            let fields = fields_of(pack).into_iter();
            fields.map(|field| (field, TextEdit::new(field.read(pack))))
        });
        page.fields = fields.collect();
    }

    fn toggle_language(&mut self, id: &str) {
        let page = &mut self.settings_page.languages;
        page.open = (page.open.as_deref() != Some(id)).then(|| id.to_owned());
        self.fill_language_fields();
    }

    fn commit_field(&mut self, field: Field) {
        let page = &self.settings_page.languages;
        let (Some(id), Some(edit)) = (page.open.clone(), page.fields.get(&field)) else {
            return;
        };
        let Some(pack) = self.languages.table(&id) else {
            return;
        };
        if edit.text.trim() == field.read(pack) {
            return;
        }
        match field.write(pack, &edit.text) {
            Some(value) => self.change_language(&id, field.key(), Some(value)),
            None => self.fill_language_fields(),
        }
    }

    /// Changes one key of a language in the user's own file, or goes back to the default.
    fn change_language(&mut self, id: &str, key: &str, value: Option<Value>) {
        let Some(file) = self.language_file(id) else {
            self.notice = Some("There is no home folder to keep the settings in".into());
            return;
        };
        let open = self
            .docs
            .iter()
            .find(|doc| doc.path.as_ref() == Some(&file));
        let open = open.map(|doc| (doc.id, doc.dirty));
        if let Some((_, true)) = open {
            self.notice = Some(format!("Save {id}.toml first"));
            return;
        }
        let old = match fs::read_to_string(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            read => read.map_err(|e| e.to_string()),
        };
        let changed = old.and_then(|old| {
            let new = match &value {
                Some(value) => with_key(&old, key, value)?,
                None => without_key(&old, key)?,
            };
            Registry::builtin().check(id, &new)?;
            fs::create_dir_all(file.parent().unwrap_or(&file)).map_err(|e| e.to_string())?;
            fs::write(&file, new).map_err(|e| e.to_string())
        });
        if let Err(e) = changed {
            self.notice = Some(format!("Could not change {}: {}", file.display(), e.trim()));
            self.fill_language_fields();
            return;
        }
        if let Some((id, _)) = open {
            self.reload(id);
        }
        self.reload_languages();
    }

    /// Opens the user's own file for a language, with what can be in it.
    fn open_language_file(&mut self, id: &str, tx: &mut Tx) {
        let Some(file) = self.language_file(id) else {
            return;
        };
        if !file.exists() {
            let builtin = Registry::source(id).unwrap_or_default();
            let mut text = String::from(
                "# What is set here replaces the same setting of the language that comes with kod:\n#\n",
            );
            for line in builtin.lines() {
                text += format!("# {line}").trim_end();
                text.push('\n');
            }
            let created = fs::create_dir_all(file.parent().unwrap_or(&file))
                .and_then(|()| fs::write(&file, text));
            if let Err(e) = created {
                self.notice = Some(format!("Could not create {}: {e}", file.display()));
                return;
            }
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

/// `query` is what is searched for in all settings.
pub fn view(app: &App, query: &str, k: &Kit) -> Vec<El> {
    let page = &app.settings_page.languages;
    let mut rows = Vec::new();
    for (id, language) in app.languages.all() {
        if !language.name.to_lowercase().contains(query) {
            continue;
        }
        let open = page.open.as_deref() == Some(id);
        let changed = app.languages.table(id) != app.languages.default_table(id);
        let glyph = if open {
            k.glyph.chevron_down
        } else {
            k.glyph.caret_right
        };
        let own = id.to_owned();
        let note = |label: &str| {
            text(label.to_owned())
                .font(k.ty.small)
                .color(k.c.text_faint)
        };
        let files: Vec<_> = language
            .extensions
            .iter()
            .map(|extension| format!(".{extension}"))
            .chain(language.filenames.iter().cloned())
            .collect();
        rows.push(
            row()
                .key(format!("language-{id}"))
                .role("button")
                .label(language.name.clone())
                .w_full()
                .h(32.0)
                .px(6.0)
                .gap(8.0)
                .center_y()
                .fill(if open {
                    k.c.pressed
                } else {
                    Color::TRANSPARENT
                })
                .hover(k.c.hover)
                .on_press(move |app: &mut App| app.toggle_language(&own))
                .child(rune::icon(glyph, 12.0).color(k.c.text_muted))
                .child(
                    text(language.name.clone())
                        .font(k.ty.small)
                        .color(k.c.text_base),
                )
                .child(note(&files.join(" ")).truncate().grow(1.0).min_w(0.0))
                .children(changed.then(|| note("Changed"))),
        );
        if open && let Some(pack) = app.languages.table(id) {
            rows.push(details(app, id, pack, k));
        }
    }
    rows
}

fn details(app: &App, id: &str, pack: &Table, k: &Kit) -> El {
    let page = &app.settings_page.languages;
    let default = app.languages.default_table(id);
    let input = |field: Field, title: &str, placeholder: &str| {
        let edit = page.fields.get(&field)?;
        Some(
            TextInput::new(edit)
                .label(title)
                .placeholder(placeholder)
                .width(None)
                .on_edit_opt(move |app: &mut App| {
                    app.settings_page.languages.fields.get_mut(&field)
                })
                .on_submit(move |app: &mut App, _: &mut Tx| app.commit_field(field))
                .on_blur(move |app: &mut App, _: &mut Tx| app.commit_field(field))
                .build(k)
                .key(field.id()),
        )
    };
    let setting = |title: &'static str, help: &'static str, key: &'static str, inputs: Vec<El>| {
        let changed = pack.get(key) != default.and_then(|default| default.get(key));
        let own = id.to_owned();
        let reset = Button::new("Reset")
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .on_press(move |app: &mut App, _: &mut Tx| app.change_language(&own, key, None))
            .build(k)
            .key(format!("language-reset-{key}"));
        let about = col()
            .w(240.0)
            .gap(2.0)
            .child(text(title).font(k.ty.small).color(k.c.text_base))
            .child(text(help).font(k.ty.small).color(k.c.text_faint).wrap());
        row()
            .key(format!("language-row-{key}"))
            .w_full()
            .py(8.0)
            .gap(12.0)
            .child(about)
            .child(col().grow(1.0).min_w(0.0).gap(6.0).children(inputs))
            .children((changed && default.is_some()).then_some(reset))
    };
    let several = |of: fn(usize) -> Field, title: &str, placeholder: &str| {
        (0..)
            .map_while(|at| input(of(at), title, placeholder))
            .collect::<Vec<_>>()
    };

    let (style, width) = indent(pack);
    let at = usize::from(style == "tab");
    let own = id.to_owned();
    let styles = SegmentedControl::new(&["Spaces", "Tabs"], Some(at))
        .segment_active_fill(at, k.c.layer_04)
        .label("Indentation")
        .fit()
        .flat()
        .on_pick(move |app: &mut App, index, _| {
            let style = ["space", "tab"][index];
            app.change_language(&own, "indent", Some(indent_value(style, width)));
        })
        .build(k)
        .key("language-indent-style");
    let width = input(Field::IndentWidth, "Width", "4");
    let indent = row()
        .gap(8.0)
        .center_y()
        .child(styles)
        .child(row().w(60.0).children(width));

    let own = id.to_owned();
    let file = Button::new(format!("Open {id}.toml"))
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(move |app: &mut App, tx: &mut Tx| app.open_language_file(&own, tx))
        .build(k)
        .key("language-file");
    let list = |field, title| input(field, title, "None").into_iter().collect::<Vec<_>>();
    let mut page = col()
        .key("language-details")
        .w_full()
        .pl(26.0)
        .pb(12.0)
        .child(setting(
            "File extensions",
            "Separated by commas.",
            "extensions",
            list(Field::Extensions, "File extensions"),
        ))
        .child(setting(
            "File names",
            "Whole names, such as Makefile.",
            "filenames",
            list(Field::FileNames, "File names"),
        ))
        .child(setting(
            "Comment",
            "What starts a comment in a line.",
            "comment",
            list(Field::Comment, "Comment"),
        ))
        .child(setting(
            "Indentation",
            "For new lines, and how wide a step is.",
            "indent",
            vec![indent],
        ))
        .child(setting(
            "Language servers",
            "The commands that start them. An empty one is removed.",
            "lsp",
            several(Field::Server, "Language server", "Add a command"),
        ));
    if pack.contains_key("linter") || default.is_some_and(|d| d.contains_key("linter")) {
        page = page.child(setting(
            "Linters",
            "The commands that check a file. An empty one is removed.",
            "linter",
            several(Field::Linter, "Linter", ""),
        ));
    }
    if pack.contains_key("debugger") {
        page = page.child(setting(
            "Debugger",
            "The command that starts it.",
            "debugger",
            list(Field::Debugger, "Debugger"),
        ));
    }
    let more = text("Everything else, such as the settings of the servers, is in the file.")
        .font(k.ty.small)
        .color(k.c.text_faint)
        .wrap();
    page.child(
        row()
            .w_full()
            .pt(8.0)
            .gap(12.0)
            .center_y()
            .child(col().grow(1.0).min_w(0.0).child(more))
            .child(file),
    )
    .child(el().w_full().h(1.0).fill(k.c.border_muted))
}
