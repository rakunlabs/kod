//! The tab that shows the settings. It keeps none of them: it reads the ones in use, and
//! writes changes to the settings file.

use std::collections::HashMap;

use kod_core::command::Command;
use kod_core::git::people::is_email;
use rune::{Color, El, Icon, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, NumberField, NumberFieldState, SegmentedControl,
    Switch, TextInput,
};
use toml::{Table, Value};

use super::{Settings, about, agents, languages, shortcuts};
use crate::app::{App, DocId};
use crate::online::COLORS;
use crate::viewer::Viewer;

/// The page is not wider than this.
const WIDTH: f32 = 760.0;
const MENU_WIDTH: f32 = 180.0;
const ABOUT: &str = "About";

pub static ICON: Icon = Icon {
    name: "kod-settings",
    view: 16.0,
    body: r#"<path d="M2 4.5H8.5M11.5 4.5H14M8.5 2.5H11.5V6.5H8.5ZM2 11.5H4.5M7.5 11.5H14M4.5 9.5H7.5V13.5H4.5Z" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};
/// What an empty font is called.
pub const SAME_FONT: &str = "Same as the text";
const QUERY_KEY: &str = "settings-query";

pub struct Entry {
    /// The name in the settings file.
    pub name: &'static str,
    group: &'static str,
    title: &'static str,
    help: &'static str,
    pub control: Control,
}

pub enum Control {
    Switch,
    /// The values in the file, and what they are called.
    Choice(&'static [(&'static str, &'static str)]),
    /// What to show while it is empty.
    Text(&'static str),
    Number {
        from: f64,
        to: f64,
        step: f64,
    },
    /// A command that lets the user choose from a long list.
    List(Command),
}

const PEOPLE: [(&str, &str); COLORS.len()] = {
    let mut names = [("", ""); COLORS.len()];
    let mut at = 0;
    while at < COLORS.len() {
        names[at] = (COLORS[at].0, COLORS[at].1);
        at += 1;
    }
    names
};

pub const ENTRIES: &[Entry] = &[
    Entry {
        name: "theme",
        group: "Appearance",
        title: "Theme",
        help: "The colors of the window and the text.",
        control: Control::List(Command::ChooseTheme),
    },
    Entry {
        name: "appearance",
        group: "Appearance",
        title: "Light or dark",
        help: "Every theme has a light and a dark version.",
        control: Control::Choice(&[("dark", "Dark"), ("light", "Light"), ("system", "System")]),
    },
    Entry {
        name: "minimap",
        group: "Appearance",
        title: "Minimap",
        help: "Show the small picture of the text at the right.",
        control: Control::Switch,
    },
    Entry {
        name: "breadcrumbs",
        group: "Appearance",
        title: "Path above the text",
        help: "Show the folders, the file, and the function or type the cursor is in.",
        control: Control::Switch,
    },
    Entry {
        name: "sticky_lines",
        group: "Appearance",
        title: "Sticky lines",
        help: "Keep the lines that start the function or block you are in at the top as you scroll.",
        control: Control::Switch,
    },
    Entry {
        name: "font",
        group: "Text",
        title: "Font",
        help: "The font of the text.",
        control: Control::List(Command::ChooseFont),
    },
    Entry {
        name: "font_size",
        group: "Text",
        title: "Font size",
        help: "In points, from 6 to 72.",
        control: Control::Number {
            from: 6.0,
            to: 72.0,
            step: 1.0,
        },
    },
    Entry {
        name: "line_height",
        group: "Text",
        title: "Line height",
        help: "As a multiple of the font size, from 1 to 3.",
        control: Control::Number {
            from: 1.0,
            to: 3.0,
            step: 0.1,
        },
    },
    Entry {
        name: "keys",
        group: "Text",
        title: "Keys",
        help: "Edit as in most editors, or with the modes of Vim or Helix.",
        control: Control::Choice(&[("standard", "Standard"), ("vim", "Vim"), ("helix", "Helix")]),
    },
    Entry {
        name: "wrap_lines",
        group: "Text",
        title: "Wrap lines",
        help: "Show the end of long lines under their start, in place of scrolling sideways.",
        control: Control::Switch,
    },
    Entry {
        name: "ligatures",
        group: "Text",
        title: "Ligatures",
        help: "Draw signs such as -> and != as one, if the font can.",
        control: Control::Switch,
    },
    Entry {
        name: "indent_colors",
        group: "Text",
        title: "Indentation colors",
        help: "Color each step of the indentation.",
        control: Control::Switch,
    },
    Entry {
        name: "line_ends",
        group: "Text",
        title: "Line ends",
        help: "Show a sign at line ends: ↓ for LF and ↵ for CRLF.",
        control: Control::Switch,
    },
    Entry {
        name: "line_author",
        group: "Text",
        title: "Line author",
        help: "Show who last changed the line of the cursor, from git.",
        control: Control::Switch,
    },
    Entry {
        name: "inlay_hints",
        group: "Text",
        title: "Inlay hints",
        help: "Show types and names of parameters in the text, but not while lines are wrapped.",
        control: Control::Switch,
    },
    Entry {
        name: "run_buttons",
        group: "Text",
        title: "Run buttons",
        help: "Show buttons that run and debug tests and programs next to them.",
        control: Control::Switch,
    },
    Entry {
        name: "merge_versions",
        group: "Text",
        title: "Versions of conflicts",
        help: "Show both versions side by side above a file with conflicts.",
        control: Control::Switch,
    },
    Entry {
        name: "terminal_font",
        group: "Terminal",
        title: "Terminal font",
        help: "Symbols that it doesn't have come from OpenMono Nerd, which is a part of kod.",
        control: Control::List(Command::ChooseTerminalFont),
    },
    Entry {
        name: "terminal_font_size",
        group: "Terminal",
        title: "Terminal font size",
        help: "In points, from 6 to 72.",
        control: Control::Number {
            from: 6.0,
            to: 72.0,
            step: 1.0,
        },
    },
    Entry {
        name: "terminal_colors",
        group: "Terminal",
        title: "Terminal colors",
        help: "Those most terminals have, or those of the theme.",
        control: Control::Choice(&[("standard", "Standard"), ("theme", "Theme")]),
    },
    Entry {
        name: "temporary_tabs",
        group: "Files",
        title: "Temporary tabs",
        help: "Replace the tab of a file you only looked at. Change the file or double click its tab to keep it.",
        control: Control::Switch,
    },
    Entry {
        name: "restore_tabs",
        group: "Files",
        title: "Restore tabs",
        help: "Open the tabs again that were open when you last closed the folder.",
        control: Control::Switch,
    },
    Entry {
        name: "auto_save",
        group: "Files",
        title: "Auto save",
        help: "Save a second after you stop typing, or when you go to another window.",
        control: Control::Choice(&[("off", "Off"), ("delay", "Delay"), ("focus", "Focus")]),
    },
    Entry {
        name: "format_on_save",
        group: "Files",
        title: "Format on save",
        help: "Format a file with its formatter or language server when you save it. Auto save doesn't format.",
        control: Control::Switch,
    },
    Entry {
        name: "lint",
        group: "Files",
        title: "Linters",
        help: "Check files with the linters of their language when you open and save them.",
        control: Control::Switch,
    },
    Entry {
        name: "agents",
        group: "Agents",
        title: "Let AI agents in",
        help: "Agents that you start can use the open files and the language servers, through \"kod mcp\".",
        control: Control::Switch,
    },
    Entry {
        name: "online",
        group: "Online",
        title: "Work with others",
        help: "Create rooms for a folder, or join those of others, with the Room menu.",
        control: Control::Switch,
    },
    Entry {
        name: "online_server",
        group: "Online",
        title: "Server",
        help: "It passes messages on for rooms that you create, and can't read them. Anyone can run one.",
        control: Control::Text("https://kod.cafe"),
    },
    Entry {
        name: "online_name",
        group: "Online",
        title: "Your name",
        help: "What others see at your cursor. An empty one is your name on this computer.",
        control: Control::Text("Name"),
    },
    Entry {
        name: "online_color",
        group: "Online",
        title: "Your color",
        help: "You get another one if somebody in the room has it already.",
        control: Control::Choice(&PEOPLE),
    },
    Entry {
        name: "commit_email",
        group: "Online",
        title: "Email for commits",
        help: "Commits of others name you with it if you have changed files in their room. Everybody who sees the commits can see it. Without one, they don't name you.",
        control: Control::Text("name@example.com"),
    },
    Entry {
        name: "room_agents",
        group: "Online",
        title: "Agents of guests",
        help: "What they may do in rooms that you create. You can change it while a room is open.",
        control: Control::Choice(&[
            ("write", "Can write"),
            ("read", "Only read"),
            ("off", "Stay out"),
        ]),
    },
    Entry {
        name: "room_copies",
        group: "Online",
        title: "Copies for guests",
        help: "Let guests save a copy of all files in rooms that you create. Without it, they can still copy what they read.",
        control: Control::Switch,
    },
    Entry {
        name: "room_servers",
        group: "Online",
        title: "Programs for guests",
        help: "Run language servers, linters and formatters here for the guests of your rooms, if you trust the folder. They can run code that guests write, such as build scripts.",
        control: Control::Switch,
    },
    Entry {
        name: "check_updates",
        group: ABOUT,
        title: "Look for updates",
        help: "Look for new versions on GitHub, and show a button in the title bar that installs them.",
        control: Control::Switch,
    },
];

pub struct SettingsPage {
    query: TextEdit,
    /// What is being typed in the number fields, by the setting's name.
    numbers: HashMap<&'static str, NumberFieldState>,
    /// The same for text. Those that are not here show what is in use.
    texts: HashMap<&'static str, TextEdit>,
    section: &'static str,
    /// The command that waits for its new shortcut.
    pub recording: Option<Command>,
    pub languages: languages::LanguagesPage,
}

impl Default for SettingsPage {
    fn default() -> Self {
        let is_number = |entry: &&Entry| matches!(entry.control, Control::Number { .. });
        let numbers = ENTRIES.iter().filter(is_number);
        Self {
            query: TextEdit::new(""),
            numbers: numbers
                .map(|entry| (entry.name, NumberFieldState::empty()))
                .collect(),
            texts: HashMap::new(),
            section: ENTRIES[0].group,
            recording: None,
            languages: languages::LanguagesPage::default(),
        }
    }
}

/// The names of the sections, in order.
fn sections() -> Vec<&'static str> {
    let groups = ENTRIES.iter().map(|entry| entry.group);
    let mut all: Vec<_> = groups.filter(|group| *group != ABOUT).collect();
    all.dedup();
    all.push(shortcuts::SECTION);
    all.push(languages::SECTION);
    all.push(ABOUT);
    all
}

impl App {
    pub fn open_settings(&mut self, tx: &mut Tx) {
        let open = self.docs.iter().find(|doc| doc.is_settings());
        let id = match open.map(|doc| doc.id) {
            Some(id) => id,
            None => {
                self.settings_page = SettingsPage::default();
                self.add_page(Viewer::Settings)
            }
        };
        self.select(id, tx);
    }

    /// Puts a text that was typed into the settings.
    fn take_text(&mut self, name: &'static str) {
        let Some(typed) = self.settings_page.texts.remove(name) else {
            return;
        };
        let new = typed.text.trim();
        let table = self.config.settings.table();
        if table.get(name).and_then(Value::as_str) == Some(new) {
            return;
        }
        if name == "online_server"
            && let Err(e) = kod_room::server_address(new)
        {
            self.notice = Some(e);
            return;
        }
        if name == "commit_email" && !new.is_empty() && !is_email(new) {
            self.notice = Some("This is not an email address".into());
            return;
        }
        self.change_setting(name, new);
    }

    pub fn open_about(&mut self, tx: &mut Tx) {
        self.open_settings(tx);
        self.show_section(ABOUT);
    }

    pub fn open_shortcuts(&mut self, tx: &mut Tx) {
        self.open_settings(tx);
        self.show_section(shortcuts::SECTION);
    }

    fn show_section(&mut self, section: &'static str) {
        self.settings_page.recording = None;
        self.settings_page.section = section;
        self.settings_page.query = TextEdit::new("");
    }

    pub fn focus_settings(&self, tx: &mut Tx) {
        tx.focus_when_shown(QUERY_KEY, false);
        if let Some(id) = self.active {
            self.show_tab(id, tx);
        }
    }
}

impl Entry {
    fn matches(&self, query: &str) -> bool {
        let text = [self.name, self.group, self.title, self.help].join(" ");
        let text = text.to_lowercase();
        query.split_whitespace().all(|word| text.contains(word))
    }
}

pub fn page(app: &App, id: DocId, height: f32, k: &Kit) -> El {
    let page = &app.settings_page;
    let query = page.query.text.trim().to_lowercase();
    let menu = sections().into_iter().map(|section| {
        let on = query.is_empty() && page.section == section;
        let ink = if on { k.c.text_base } else { k.c.text_muted };
        row()
            .key(format!("section-{section}"))
            .role("button")
            .label(section)
            .w_full()
            .h(28.0)
            .px(10.0)
            .center_y()
            .fill(if on { k.c.pressed } else { Color::TRANSPARENT })
            .hover(k.c.hover)
            .on_press(move |app: &mut App| app.show_section(section))
            .child(text(section).font(k.ty.small).color(ink))
    });
    let input = TextInput::new(&page.query)
        .label("Search settings")
        .placeholder("Search")
        .leading_icon(k.glyph.search)
        .width(None)
        .on_edit(|app: &mut App| &mut app.settings_page.query)
        .build(k)
        .key(QUERY_KEY);
    let file = Button::new("Open settings.toml")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::OpenSettingsFile, tx))
        .build(k)
        .key("settings-file");
    let menu = col()
        .key("settings-menu")
        .w(MENU_WIDTH)
        .h_full()
        .px(8.0)
        .py(12.0)
        .gap(2.0)
        .fill(k.c.bg_deep)
        .child(row().w_full().pb(8.0).child(input))
        .children(menu)
        .child(el().grow(1.0))
        .child(file);

    let used = app.config.settings.table();
    let defaults = Settings::default().table();
    let mut list = col().w_full().max_w(WIDTH).px(24.0).pb(24.0);
    let mut group = "";
    let shown = |entry: &&Entry| {
        if query.is_empty() {
            entry.group == page.section
        } else {
            entry.matches(&query)
        }
    };
    let on_about = query.is_empty() && page.section == ABOUT;
    if on_about {
        group = ABOUT;
        list = list.child(about::view(app, k));
    }
    for entry in ENTRIES.iter().filter(shown) {
        if entry.group != group {
            group = entry.group;
            let title = text(group).font(k.ty.body_medium).color(k.c.text_base);
            list = list.child(title.pt(18.0).pb(4.0).key(format!("group-{group}")));
        }
        list = list.child(setting(entry, page, &used, &defaults, k));
        if entry.name == "agents" && app.config.settings.agents {
            list = list.child(agents::view(app, k));
        }
    }
    if !query.is_empty() || page.section == languages::SECTION {
        let found = languages::view(app, &query, k);
        if !found.is_empty() {
            group = languages::SECTION;
            let title = text(group).font(k.ty.body_medium).color(k.c.text_base);
            list = list.child(title.pt(18.0).pb(4.0).key("group-languages"));
            list = list.children(found);
        }
    }
    if !query.is_empty() || page.section == shortcuts::SECTION {
        let found = shortcuts::view(app, &query, k);
        if !found.is_empty() {
            group = shortcuts::SECTION;
            let title = text(group).font(k.ty.body_medium).color(k.c.text_base);
            list = list.child(title.pt(18.0).pb(4.0).key("group-shortcuts"));
            list = list.children(found);
        }
    }
    if group.is_empty() {
        let none = text("No settings match").font(k.ty.small);
        list = list.child(none.color(k.c.text_faint).pt(18.0));
    }
    let list = col()
        .key("settings-list")
        .w_full()
        .h(height)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .chain_scroll_offset(app.scrolls.keep(id, "settings-list"))
        .child(list);
    row()
        .key("settings")
        .w_full()
        .h(height)
        .child(menu)
        .child(el().w(1.0).h_full().fill(k.c.border_base))
        .child(col().grow(1.0).min_w(0.0).child(k.scroll_bar(list)))
}

fn setting(
    entry: &'static Entry,
    page: &SettingsPage,
    used: &Table,
    defaults: &Table,
    k: &Kit,
) -> El {
    let name = entry.name;
    let changed = used.get(name) != defaults.get(name);
    let reset = Button::new("Reset")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press(move |app: &mut App, _: &mut Tx| app.reset_setting(name))
        .build(k)
        .key(format!("reset-{name}"));
    let about = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(entry.title).font(k.ty.small).color(k.c.text_base))
        .child(
            text(entry.help)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        );
    let line = el().pin(None, Some(0.0), Some(0.0), Some(0.0));
    row()
        .key(format!("row-{name}"))
        .w_full()
        .py(10.0)
        .gap(12.0)
        .center_y()
        .child(about)
        .children(changed.then_some(reset))
        .child(control(entry, page, used.get(name), k).key(format!("setting-{name}")))
        .child(line.h(1.0).w_full().fill(k.c.border_muted).key("line"))
}

fn control(entry: &'static Entry, page: &SettingsPage, value: Option<&Value>, k: &Kit) -> El {
    let name = entry.name;
    match &entry.control {
        Control::Switch => {
            let on = value.and_then(Value::as_bool).unwrap_or_default();
            let mut switch = Switch::new(on)
                .label(entry.title)
                .hide_label()
                .web()
                .flat()
                .on_toggle(move |app: &mut App| app.change_setting(name, !on))
                .build(k);
            square(&mut switch);
            switch
        }
        Control::Choice(choices) => {
            let current = value.and_then(Value::as_str);
            let at = choices.iter().position(|(id, _)| Some(*id) == current);
            let labels: Vec<_> = choices.iter().map(|(_, label)| *label).collect();
            let control = SegmentedControl::new(&labels, at);
            // Its own fill is the color of the page.
            let control = match at {
                Some(at) => control.segment_active_fill(at, k.c.layer_04),
                None => control,
            };
            control
                .label(entry.title)
                .fit()
                .flat()
                .on_pick(move |app: &mut App, index, _| app.change_setting(name, choices[index].0))
                .build(k)
        }
        &Control::Number { from, to, step } => {
            let number = value.and_then(Value::as_float).map(rounded);
            let Some(state) = page.numbers.get(name) else {
                return el();
            };
            NumberField::new(state)
                .label(entry.title)
                .range(from..=to)
                .step(step)
                .decimals(2)
                .alternate_decimal_separator(',')
                .allow_empty(false)
                .controlled_value(number)
                .stepper(true)
                .width(Some(120.0))
                .on_edit_opt(move |app: &mut App| app.settings_page.numbers.get_mut(name))
                .on_commit(move |app: &mut App, new| {
                    // Leaving the field also commits.
                    if let Some(new) = new.map(rounded).filter(|_| new != number) {
                        app.change_setting(name, number_value(new));
                    }
                })
                .build(k)
        }
        &Control::Text(placeholder) => {
            let used = value.and_then(Value::as_str).unwrap_or_default();
            let own = TextEdit::new(used);
            let edit = page.texts.get(name).unwrap_or(&own);
            let start = used.to_owned();
            TextInput::new(edit)
                .label(entry.title)
                .placeholder(placeholder)
                .width(Some(260.0))
                .on_edit(move |app: &mut App| {
                    let texts = &mut app.settings_page.texts;
                    texts
                        .entry(name)
                        .or_insert_with(|| TextEdit::new(start.clone()))
                })
                .on_submit(move |app: &mut App, _| app.take_text(name))
                .on_blur(move |app: &mut App, _| app.take_text(name))
                .build(k)
        }
        &Control::List(command) => {
            let value = value.and_then(Value::as_str).unwrap_or_default();
            Button::new(if value.is_empty() { SAME_FONT } else { value })
                .variant(ButtonVariant::Neutral)
                .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
                .build(k)
        }
    }
}

/// The settings have less precision than the file, so 1.6 would be 1.600000023841858.
fn rounded(number: f64) -> f64 {
    (number * 100.0).round() / 100.0
}

fn number_value(number: f64) -> Value {
    if number.fract() == 0.0 {
        Value::Integer(number as i64)
    } else {
        Value::Float(number)
    }
}

/// The kit has no setting for the corners of a switch.
fn square(of: &mut El) {
    *of = std::mem::replace(of, el()).radius(0.0);
    of.children.iter_mut().for_each(square);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_every_setting() {
        let defaults = Settings::default().table();
        let mut names: Vec<_> = ENTRIES.iter().map(|entry| entry.name).collect();
        names.sort_unstable();
        let mut known: Vec<_> = defaults.keys().map(String::as_str).collect();
        known.sort_unstable();
        assert_eq!(names, known);
        for entry in ENTRIES {
            let value = &defaults[entry.name];
            match &entry.control {
                Control::Switch => assert!(value.is_bool(), "{}", entry.name),
                Control::Number { .. } => assert!(value.is_float(), "{}", entry.name),
                Control::List(_) | Control::Text(_) => assert!(value.is_str(), "{}", entry.name),
                Control::Choice(choices) => {
                    for (id, _) in *choices {
                        let text = format!("{} = \"{id}\"", entry.name);
                        assert!(Settings::parse(&text).is_ok(), "{text}");
                    }
                }
            }
        }
    }

    #[test]
    fn writes_numbers_as_people_do() {
        assert_eq!(number_value(14.0).to_string(), "14");
        assert_eq!(number_value(rounded(1.6_f32.into())).to_string(), "1.6");
    }
}
