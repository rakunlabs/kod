//! The section of the settings for keyboard shortcuts.

use kod_core::command::Command;
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::App;

pub const SECTION: &str = "Shortcuts";

/// `query` is what is searched for in all settings.
pub fn view(app: &App, query: &str, k: &Kit) -> Vec<El> {
    let mut rows = Vec::new();
    if query.is_empty() {
        let help = "Click a shortcut, then press the new keys. Backspace removes it, and Esc leaves it as it is.";
        let help = text(help).font(k.ty.small).color(k.c.text_faint).wrap();
        let file = Button::new("Open shortcuts.toml")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|app: &mut App, tx: &mut Tx| app.open_shortcuts_file(tx))
            .build(k)
            .key("shortcuts-file");
        let help = col().grow(1.0).min_w(0.0).child(help);
        let about = row().w_full().py(6.0).gap(12.0).center_y();
        rows.push(about.child(help).child(file));
    }
    let mut commands: Vec<_> = Command::ALL.to_vec();
    commands.sort_by_key(|command| command.title());
    for command in commands {
        let keys = app.shortcuts.labels(command);
        let words = [command.title(), command.id(), "shortcut", &keys].join(" ");
        let words = words.to_lowercase();
        if query.split_whitespace().all(|word| words.contains(word)) {
            rows.push(shortcut(app, command, keys, k));
        }
    }
    rows
}

fn shortcut(app: &App, command: Command, keys: String, k: &Kit) -> El {
    let id = command.id();
    let recording = app.settings_page.recording == Some(command);
    let (label, variant) = match (recording, keys.is_empty()) {
        (true, _) => ("Press keys…".to_owned(), ButtonVariant::Neutral),
        (_, true) => ("None".to_owned(), ButtonVariant::GhostMuted),
        _ => (keys, ButtonVariant::Neutral),
    };
    let button = Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Small)
        .on_press(move |app: &mut App, _: &mut Tx| {
            let recording = &mut app.settings_page.recording;
            *recording = (*recording != Some(command)).then_some(command);
        })
        .build(k)
        .key(format!("shortcut-{id}"));
    let reset = Button::new("Reset")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press(move |app: &mut App, _: &mut Tx| app.reset_shortcut(command))
        .build(k)
        .key(format!("reset-shortcut-{id}"));
    let line = el().pin(None, Some(0.0), Some(0.0), Some(0.0));
    let small = |label| text(label).font(k.ty.small);
    let about = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(small(command.title()).color(k.c.text_base))
        .child(small(id).color(k.c.text_faint).truncate().min_w(0.0));
    row()
        .key(format!("row-shortcut-{id}"))
        .w_full()
        .py(5.0)
        .gap(12.0)
        .center_y()
        .child(about)
        .children(app.shortcuts.is_changed(command).then_some(reset))
        .child(button)
        .child(line.h(1.0).w_full().fill(k.c.border_muted).key("line"))
}
