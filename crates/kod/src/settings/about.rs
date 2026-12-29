//! What this kod is and where it comes from.

use std::env::consts::{ARCH, OS};

use kod_core::command::Command;
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::App;
use crate::updates::State;

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

fn details() -> [(&'static str, String); 5] {
    let known = |value: Option<&str>| value.unwrap_or("Unknown").to_owned();
    let utc = |time: Option<&str>| time.map_or("Unknown".into(), |time| format!("{time} UTC"));
    [
        ("Version", env!("CARGO_PKG_VERSION").into()),
        ("Commit", known(option_env!("KOD_COMMIT"))),
        ("Commit time", utc(option_env!("KOD_COMMIT_TIME"))),
        ("Built", utc(option_env!("KOD_BUILD_TIME"))),
        ("System", format!("{OS} {ARCH}")),
    ]
}

pub fn view(app: &App, k: &Kit) -> El {
    let line = |name: &'static str, value: El| {
        row()
            .key(format!("about-{name}"))
            .w_full()
            .py(6.0)
            .child(text(name).font(k.ty.small).color(k.c.text_faint).w(120.0))
            .child(value)
    };
    let mut page = col()
        .key("about")
        .w_full()
        .pt(18.0)
        .child(
            text("kod")
                .font(k.ty.body_medium)
                .color(k.c.text_base)
                .pb(2.0),
        )
        .child(
            text("A code editor written in Rust, drawn with Rune.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .pb(12.0),
        );
    for (name, value) in details() {
        let value = text(value).font(k.ty.small).color(k.c.text_base);
        page = page.child(line(name, value));
    }
    let status = text(app.updates.status())
        .font(k.ty.small)
        .color(k.c.text_base)
        .wrap()
        .grow(1.0)
        .min_w(0.0);
    page = page.child(line("Updates", status));
    let open = |app: &mut App, url: &str, tx: &mut Tx| {
        if tx.open_url(url).is_err() {
            app.notice = Some(format!("Could not open {url}"));
        }
    };
    let link = text(REPOSITORY.trim_start_matches("https://"))
        .font(k.ty.small)
        .color(k.c.text_accent)
        .key("about-link")
        .role("link")
        .on_press(move |app: &mut App, tx: &mut Tx| open(app, REPOSITORY, tx));
    let button = |label: &'static str| Button::new(label).variant(ButtonVariant::Neutral);
    let (update, command) = match app.updates.state {
        State::Installed(_) => ("Restart to Update", Command::Update),
        State::Available(_) | State::Installing(_) => ("Install Update", Command::Update),
        _ => ("Check for Updates", Command::CheckUpdates),
    };
    let actions = row()
        .gap(8.0)
        .pt(16.0)
        .child(
            button(update)
                .disabled(!app.can_run(command))
                .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
                .build(k)
                .key("about-update"),
        )
        .child(
            button("Copy Details")
                .on_press(|_: &mut App, tx: &mut Tx| {
                    let lines = details().map(|(name, value)| format!("{name}: {value}"));
                    tx.copy(lines.join("\n"));
                })
                .build(k)
                .key("about-copy"),
        )
        .child(
            button("Report a Problem")
                .on_press(move |app: &mut App, tx: &mut Tx| {
                    open(app, &format!("{REPOSITORY}/issues"), tx);
                })
                .build(k)
                .key("about-issues"),
        );
    page.child(line("GitHub", link))
        .child(line(
            "License",
            text(env!("CARGO_PKG_LICENSE"))
                .font(k.ty.small)
                .color(k.c.text_base),
        ))
        .child(actions.pb(16.0))
}
