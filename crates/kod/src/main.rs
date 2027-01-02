#![deny(unsafe_code)]
// Without this, Windows opens a console next to the editor.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod accounts;
mod agents;
mod app;
mod background;
mod colors;
mod columns;
mod conflicts;
mod copies;
mod crumbs;
mod debug;
mod files;
mod find;
mod folds;
mod git;
mod graph;
mod guides;
mod helpers;
mod history;
mod host;
mod invitations;
mod keys;
mod lines;
mod lint;
mod long;
mod lsp;
mod menu;
mod minimap;
mod modes;
mod online;
mod paints;
mod panes;
mod peek;
mod picker;
mod places;
mod preview;
mod rebase;
mod rows;
mod runs;
mod scheme;
mod scm;
mod scrolls;
mod sessions;
mod settings;
mod shared;
mod status;
mod tabs;
mod terminal;
#[cfg(test)]
mod tests;
mod theme;
mod trust;
mod updates;
mod view;
mod viewer;

use std::env;
use std::path::{Path, PathBuf};

use rune::{AppSpec, Titlebar};

use app::App;

const HELP: &str = "\
A code editor

Usage: kod [--foreground] [PATH]...
       kod join INVITATION
       kod host [OPTIONS] [FOLDER]
       kod login [SERVER]
       kod mcp [FOLDER]
       kod register

PATH is a folder or a file to open. A file that doesn't exist is created when you save it.

kod leaves the terminal free. With --foreground, the command ends when you close the window.

kod join opens a window that goes into a room of somebody else. INVITATION is the link to it. Put it in
quotes, as it has a # in it.

kod host keeps a room for FOLDER, or the current folder, open without a window. See kod host --help.

kod login signs in at a server for rooms without a window, or keeps its password. SERVER is the one in
the settings if you leave it out.

kod mcp is for AI agents. It connects them to the window that has FOLDER open, or the current folder.

kod register lets the web page of an invitation open kod, on Linux and Windows.

Options:
      --foreground  Keep the terminal until the window is closed
  -h, --help        Show this help
  -V, --version     Show the version";

fn main() {
    let first = env::args().nth(1);
    match first.as_deref() {
        Some("-h" | "--help") => println!("{HELP}"),
        Some("-V" | "--version") => println!("kod {}", env!("CARGO_PKG_VERSION")),
        Some("mcp") => serve_agent(),
        Some("host") => {
            if let Err(e) = host::run(env::args().skip(2), config_dir()) {
                eprintln!("kod: {e}");
                std::process::exit(1);
            }
        }
        Some("register") => match scheme::register() {
            Ok(()) => println!("Links to rooms can open kod now"),
            Err(e) => {
                eprintln!("kod: {e}");
                std::process::exit(1);
            }
        },
        Some("login") => {
            if let Err(e) = login(env::args().nth(2)) {
                eprintln!("kod: {e}");
                std::process::exit(1);
            }
        }
        _ => {
            let foreground = first.as_deref() == Some(background::FOREGROUND);
            if !foreground && background::detach() {
                return;
            }
            let args = rune::extra_args();
            let args = args.get(usize::from(foreground)..).unwrap_or_default();
            let (paths, invited) = match args {
                [join, link] if join == "join" => (&[][..], Some(link.clone())),
                [link] if let Some(link) = scheme::invitation(link) => (&[][..], Some(link)),
                paths => (paths, None),
            };
            let paths = paths.iter().map(|arg| absolute(Path::new(arg))).collect();
            rune::set_app_id("io.github.rakunlabs.kod");
            set_icon();
            let config = config_dir();
            let languages = config.as_ref().map(|dir| dir.join("languages"));
            let mut app = App::new(paths, languages.as_deref());
            app.invited = invited;
            if let Some(dir) = config {
                app.load_state(dir.join("state.json"));
                app.sessions.keep_in(dir.join("sessions"));
                app.load_settings(dir);
            }
            // A build for development is not a release to replace.
            if !cfg!(debug_assertions)
                && let Ok(program) = env::current_exe()
            {
                app.update_program(absolute(&program));
            }
            build(app).run();
        }
    }
}

fn login(server: Option<String>) -> Result<(), String> {
    let config = config_dir().ok_or("there is no folder for settings")?;
    let settings = settings::read(&config)?;
    accounts::login(&config, &server.unwrap_or(settings.online_server))
}

/// Connects an agent, which talks to this process, to a window.
fn serve_agent() {
    let folder = env::args_os().nth(2).unwrap_or(".".into());
    let folder = absolute(Path::new(&folder));
    let Some(config) = config_dir() else {
        eprintln!("kod: there is no folder for settings");
        return;
    };
    let (input, output) = (std::io::stdin().lock(), std::io::stdout());
    if let Err(e) = kod_mcp::serve(input, output, &config.join("agents"), &folder) {
        eprintln!("kod: {e}");
    }
}

/// Windows takes the icon from `kod.exe`, where `build.rs` puts it as number 1.
#[cfg(windows)]
fn set_icon() {
    rune::set_app_icon_resource(1);
}

#[cfg(not(windows))]
fn set_icon() {
    // A window without an icon still works.
    rune::set_app_icon(include_bytes!("../../../assets/icon/kod.png")).ok();
}

fn build(state: App) -> rune::App<App> {
    let app = AppSpec {
        min_size: Some((480.0, 320.0)),
        setup: Some(|app: &mut App, waker| app.start(waker)),
        families: (settings::SANS, state.config.families),
        poll: Some(|app: &mut App, _, tx| app.poll(tx)),
        ..AppSpec::without_init("kod", (1200.0, 800.0), view::view)
    }
    .with_state(state)
    .on_key_capture(|app, event, tx| app.on_key(event, tx))
    .on_modifiers(|app, mods, tx| app.modifiers_changed(mods, tx))
    .on_focus(|app, focused, _| app.focus_changed(focused))
    .on_ime(|app, event, tx| app.on_ime(event) || app.modes_ime(event, tx))
    .on_close_request(|app, _| app.on_close_request())
    .on_quit_request(|app, _| app.on_quit_request())
    .titlebar(
        Titlebar::new(view::TITLE_BAR_HEIGHT)
            .own_frame(true)
            .controls(!view::OWN_WINDOW_BUTTONS),
    );
    if cfg!(target_os = "macos") {
        menu::items(|_| true)
            .into_iter()
            .fold(app, rune::App::menu_item)
    } else {
        app
    }
}

/// Where the user's settings, fonts and language packs are, and what kod remembers.
fn config_dir() -> Option<PathBuf> {
    let var = |name| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let config = if cfg!(windows) {
        var("APPDATA")?
    } else {
        var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))?
    };
    Some(config.join("kod"))
}

fn absolute(path: &Path) -> PathBuf {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    // Windows resolves `..` above, and its canonical paths are hard to read.
    if cfg!(windows) {
        return full;
    }
    if let Ok(path) = full.canonicalize() {
        return path;
    }
    match (
        full.parent().and_then(|dir| dir.canonicalize().ok()),
        full.file_name(),
    ) {
        (Some(dir), Some(name)) => dir.join(name),
        _ => full,
    }
}
