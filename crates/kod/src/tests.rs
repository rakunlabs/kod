use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};

use crate::app::{App, Prompt};
use crate::build;

fn open(paths: &[&Path]) -> Runtime<App> {
    let mut app = App::new(paths.iter().map(|path| path.to_path_buf()).collect(), None);
    app.trust.folders.push("/".into());
    start(app)
}

fn start(app: App) -> Runtime<App> {
    let mut rt = build(app).headless_runtime(
        (1000.0, 700.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.frame(0.0);
    rt
}

fn wait(rt: &mut Runtime<App>, what: &str, ready: impl Fn(&App) -> bool) {
    for _ in 0..2000 {
        rt.frame(1.0 / 60.0);
        if ready(&rt.state) {
            rt.frame(1.0 / 60.0);
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

fn press(rt: &mut Runtime<App>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(1.0 / 60.0);
}

fn command(rt: &mut Runtime<App>, key: char) {
    press(rt, Key::Command(key), Mods::CMD);
}

fn click(rt: &mut Runtime<App>, key: &str) {
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is not shown"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn open_file(content: &str) -> (tempfile::TempDir, std::path::PathBuf, Runtime<App>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.rs");
    fs::write(&path, content).unwrap();
    let mut rt = open(&[&path]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    (dir, path, rt)
}

#[test]
fn types_into_a_file_and_saves_it() {
    let (_dir, path, mut rt) = open_file("fn main() {}\n");
    assert_eq!(
        rt.state
            .active_doc()
            .unwrap()
            .language
            .as_ref()
            .unwrap()
            .name,
        "Rust"
    );
    press(&mut rt, Key::Text("x".into()), Mods::NONE);
    assert!(rt.state.docs[0].dirty);
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "xfn main() {}\n");
    command(&mut rt, 'z');
    assert_eq!(rt.state.docs[0].edit.text, "fn main() {}\n");
    assert!(rt.state.docs[0].dirty);
}

#[test]
fn opens_files_from_the_tree_and_keeps_folders_open_on_refresh() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.rs"), "").unwrap();
    let mut rt = open(&[dir.path()]);
    wait(&mut rt, "the tree", |app| app.files.contains("src"));
    rt.state.files.set_expanded("src", true);
    fs::write(dir.path().join("src/new.rs"), "").unwrap();
    rt.state.refresh_files();
    wait(&mut rt, "the refresh", |app| {
        app.files.contains("src/new.rs")
    });
    assert!(rt.state.files.is_expanded("src"));
    rt.settle_all();
    click(&mut rt, "src/new.rs");
    wait(&mut rt, "the file", |app| app.active.is_some());
    assert_eq!(
        rt.state.active_doc().unwrap().path,
        Some(dir.path().join("src/new.rs"))
    );
}

#[test]
fn asks_before_closing_an_unsaved_tab() {
    let (_dir, path, mut rt) = open_file("a");
    press(&mut rt, Key::Text("b".into()), Mods::NONE);
    command(&mut rt, 'w');
    assert!(matches!(rt.state.prompt, Some(Prompt::CloseTab(_))));
    click(&mut rt, "prompt-cancel");
    assert_eq!((rt.state.prompt, rt.state.docs.len()), (None, 1));
    command(&mut rt, 'w');
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the tab to close", |app| app.docs.is_empty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "ba");
}

#[test]
fn closing_the_window_offers_to_save() {
    let (_dir, path, mut rt) = open_file("a");
    press(&mut rt, Key::Text("b".into()), Mods::NONE);
    assert_eq!(rt.request_close(), rune::CloseResponse::Defer);
    rt.frame(0.0);
    assert_eq!(rt.state.prompt, Some(Prompt::Quit));
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "ba");
    assert_eq!(rt.request_close(), rune::CloseResponse::Close);
}

#[test]
fn does_not_overwrite_changes_made_elsewhere() {
    let (_dir, path, mut rt) = open_file("a");
    press(&mut rt, Key::Text("b".into()), Mods::NONE);
    fs::write(&path, "from elsewhere").unwrap();
    command(&mut rt, 's');
    wait(&mut rt, "the question", |app| {
        matches!(app.prompt, Some(Prompt::Overwrite(_)))
    });
    assert_eq!(fs::read_to_string(&path).unwrap(), "from elsewhere");
    click(&mut rt, "prompt-discard");
    wait(&mut rt, "the reload", |app| {
        app.docs[0].edit.text == "from elsewhere"
    });
    assert!(!rt.state.docs[0].dirty);
}

#[test]
fn a_missing_file_is_created_on_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new.txt");
    let mut rt = open(&[&path]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    assert!(!path.exists());
    press(&mut rt, Key::Text("hi".into()), Mods::NONE);
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "hi");
}

#[test]
fn reports_a_file_it_cannot_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.bin");
    fs::write(&path, b"a\0b").unwrap();
    let mut rt = open(&[&path]);
    wait(&mut rt, "the notice", |app| app.notice.is_some());
    assert!(rt.state.docs.is_empty());
}

#[test]
fn toggles_a_line_comment() {
    let (_dir, _path, mut rt) = open_file("a\nb\n");
    command(&mut rt, '/');
    assert_eq!(rt.state.docs[0].edit.text, "// a\nb\n");
    command(&mut rt, '/');
    assert_eq!(rt.state.docs[0].edit.text, "a\nb\n");
    assert!(!rt.state.docs[0].dirty);
}

#[test]
fn each_tab_keeps_its_scroll_position() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    fs::write(&a, "line\n".repeat(500)).unwrap();
    fs::write(&b, "line\n".repeat(500)).unwrap();
    let mut rt = open(&[&a, &b]);
    wait(&mut rt, "the files", |app| app.docs.len() == 2);
    rt.settle_all();
    rt.wheel(600.0, 400.0, -900.0);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let shown = rt.state.active.unwrap();
    let scroll = |rt: &Runtime<App>, id| rt.state.doc(id).unwrap().layout.scroll_offset()[1];
    let before = scroll(&rt, shown).abs();
    assert!(before > 100.0, "scrolled by {before}");
    press(&mut rt, Key::Tab, Mods::CTRL);
    rt.settle_all();
    assert_ne!(rt.state.active, Some(shown));
    press(&mut rt, Key::Tab, Mods::CTRL);
    rt.settle_all();
    assert_eq!(rt.state.active, Some(shown));
    assert_eq!(scroll(&rt, shown).abs(), before);
}

#[test]
fn the_highlighter_knows_every_language() {
    for entry in
        fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../languages")).unwrap()
    {
        let path = entry.unwrap().path();
        let registry = kod_lang::Registry::builtin();
        let language = registry.get(path.file_stem().unwrap().to_str().unwrap());
        let highlight = language
            .unwrap_or_else(|| panic!("{path:?} is not built in"))
            .highlight
            .clone();
        // Files with columns are colored in another way.
        let Some(highlight) = highlight else { continue };
        assert!(
            rune_highlights::Lang::from_name(&highlight).is_some(),
            "{highlight}"
        );
    }
}

fn type_text(rt: &mut Runtime<App>, text: &str) {
    for c in text.chars() {
        press(rt, Key::Text(c.into()), Mods::NONE);
    }
}

fn selected(rt: &Runtime<App>) -> (usize, usize) {
    rt.state.active_doc().unwrap().edit.range()
}

#[test]
fn finds_text_and_steps_through_the_matches() {
    let (_dir, _path, mut rt) = open_file("one two\nOne\none\n");
    command(&mut rt, 'f');
    rt.settle_all();
    type_text(&mut rt, "one");
    assert_eq!(rt.state.docs[0].edit.text, "one two\nOne\none\n");
    assert_eq!(rt.state.find.matches, [0..3, 8..11, 12..15]);
    assert_eq!(selected(&rt), (0, 3));
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(selected(&rt), (8, 11));
    press(&mut rt, Key::Enter, Mods::SHIFT);
    press(&mut rt, Key::Enter, Mods::SHIFT);
    assert_eq!(selected(&rt), (12, 15), "goes around");
    press(&mut rt, Key::Escape, Mods::NONE);
    assert!(!rt.state.find.open);
    rt.settle_all();
    type_text(&mut rt, "x");
    assert_eq!(
        rt.state.docs[0].edit.text, "one two\nOne\nx\n",
        "the editor has the focus again"
    );
    press(&mut rt, Key::Function(3), Mods::NONE);
    assert_eq!(rt.state.find.matches, [0..3, 8..11], "matches follow edits");
}

#[test]
fn scrolls_to_a_match_out_of_view() {
    let (_dir, _path, mut rt) = open_file(&format!("{}needle\n", "line\n".repeat(400)));
    command(&mut rt, 'f');
    rt.settle_all();
    type_text(&mut rt, "needle");
    rt.settle_all();
    assert!(rt.state.docs[0].layout.scroll_offset()[1] > 5000.0);
}

#[test]
fn goes_to_a_line_and_column() {
    let (_dir, _path, mut rt) = open_file(&"çok\n".repeat(400));
    command(&mut rt, 'g');
    rt.settle_all();
    type_text(&mut rt, "300:3");
    press(&mut rt, Key::Enter, Mods::NONE);
    rt.settle_all();
    assert!(rt.state.picker.is_none());
    let start = 299 * "çok\n".len() + "ço".len();
    assert_eq!(selected(&rt), (start, start));
    assert!(rt.state.docs[0].layout.scroll_offset()[1] > 4000.0);
}

#[test]
fn goes_to_a_file_by_name() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.rs"), "").unwrap();
    fs::write(dir.path().join("src/main.rs"), "").unwrap();
    let mut rt = open(&[dir.path()]);
    wait(&mut rt, "the listing", |app| app.paths.len() == 2);
    command(&mut rt, 'p');
    rt.settle_all();
    type_text(&mut rt, "main");
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the file", |app| app.active.is_some());
    assert_eq!(
        rt.state.active_doc().unwrap().path,
        Some(dir.path().join("src/main.rs"))
    );
}

#[test]
fn searches_the_folder_and_opens_a_match() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "nothing\n").unwrap();
    fs::write(
        dir.path().join("b.txt"),
        format!("{}  the needle\n", "line\n".repeat(300)),
    )
    .unwrap();
    let mut rt = open(&[dir.path()]);
    wait(&mut rt, "the listing", |app| app.paths.len() == 2);
    press(&mut rt, Key::Command('f'), Mods::CMD | Mods::SHIFT);
    rt.settle_all();
    type_text(&mut rt, "needle");
    wait(&mut rt, "the match", |app| {
        app.picker
            .as_ref()
            .is_some_and(|picker| picker.choices.len() == 1)
    });
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the file", |app| app.active.is_some());
    rt.settle_all();
    assert_eq!(rt.state.active_doc().unwrap().edit.selected(), "needle");
    assert!(rt.state.docs[0].layout.scroll_offset()[1] > 3000.0);
}

#[test]
fn runs_a_command_from_the_list() {
    let (_dir, _path, mut rt) = open_file("a");
    press(&mut rt, Key::Function(1), Mods::NONE);
    rt.settle_all();
    command(&mut rt, 'w');
    assert_eq!(
        rt.state.docs.len(),
        1,
        "shortcuts do not reach the document behind"
    );
    type_text(&mut rt, "comment");
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.docs[0].edit.text, "// a");
}

/// Opens a file that has `fake_server.py` as its language server.
#[cfg(unix)]
fn open_with_server(content: &str) -> (tempfile::TempDir, std::path::PathBuf, Runtime<App>) {
    let dir = tempfile::tempdir().unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/src/fake_server.py");
    let pack = format!(
        "name = \"Fake\"\nextensions = [\"fake\"]\n[[lsp]]\ncommand = \"python3\"\nargs = [{script:?}]\n"
    );
    let packs = dir.path().join("packs");
    fs::create_dir(&packs).unwrap();
    fs::write(packs.join("fake.toml"), pack).unwrap();
    let path = dir.path().join("a.fake");
    fs::write(&path, content).unwrap();
    let mut app = App::new(vec![path.clone()], Some(&packs));
    app.trust.folders.push("/".into());
    let mut rt = build(app).headless_runtime(
        (1000.0, 700.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    // The first diagnostics say that the server has read the file.
    wait(&mut rt, "the server", |app| {
        app.docs.first().is_some_and(|doc| !doc.marks.is_empty())
    });
    (dir, path, rt)
}

#[cfg(unix)]
#[test]
fn shows_problems_and_moves_them_with_the_text() {
    let (_dir, _path, mut rt) = open_with_server("ğ bad\nbad");
    let ranges = |rt: &Runtime<App>| {
        rt.state.docs[0]
            .marks
            .iter()
            .map(|m| m.range.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ranges(&rt), [3..6, 7..10]);
    press(&mut rt, Key::Function(8), Mods::NONE);
    press(&mut rt, Key::Function(8), Mods::NONE);
    assert_eq!(selected(&rt), (7, 7));
    type_text(&mut rt, "x");
    assert_eq!(ranges(&rt), [3..6, 8..11]);
}

#[cfg(unix)]
#[test]
fn completes_words() {
    let (_dir, _path, mut rt) = open_with_server("bad\n");
    type_text(&mut rt, "a");
    wait(&mut rt, "the menu", |app| app.lsp.menu.is_some());
    type_text(&mut rt, "p");
    assert_eq!(rt.state.lsp.menu.as_ref().unwrap().shown.len(), 3);
    press(&mut rt, Key::Down, Mods::NONE);
    press(&mut rt, Key::Up, Mods::NONE);
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.docs[0].edit.text, "import apple\napplebad\n");
    assert_eq!(selected(&rt), (18, 18));
    assert!(rt.state.lsp.menu.is_none());
    command(&mut rt, 'z');
    assert_eq!(rt.state.docs[0].edit.text, "apbad\n");
}

#[cfg(unix)]
#[test]
fn an_import_is_only_added_once() {
    let (_dir, _path, mut rt) = open_with_server("bad\n");
    type_text(&mut rt, "a");
    wait(&mut rt, "the menu", |app| app.lsp.menu.is_some());
    // As if the server had not told more about it yet.
    rt.state.lsp.menu.as_mut().unwrap().forget_resolved();
    press(&mut rt, Key::Enter, Mods::NONE);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(rt.state.docs[0].edit.text, "import apple\napplebad\n");
}

#[cfg(unix)]
#[test]
fn the_menu_closes_when_the_caret_moves() {
    let (_dir, _path, mut rt) = open_with_server("bad\n");
    type_text(&mut rt, "a");
    wait(&mut rt, "the menu", |app| app.lsp.menu.is_some());
    press(&mut rt, Key::Left, Mods::NONE);
    assert!(rt.state.lsp.menu.is_none());
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.docs[0].edit.text, "\nabad\n");
}

#[cfg(unix)]
#[test]
fn goes_to_a_definition_and_back() {
    let (_dir, _path, mut rt) = open_with_server("bad\n target");
    press(&mut rt, Key::Function(12), Mods::NONE);
    wait(&mut rt, "the jump", |app| app.docs[0].edit.focus == 5);
    if cfg!(target_os = "macos") {
        press(&mut rt, Key::Text("-".into()), Mods::CTRL);
    } else {
        press(&mut rt, Key::Left, Mods::ALT);
    }
    assert_eq!(selected(&rt), (0, 0));
}

#[cfg(unix)]
#[test]
fn formats_a_file() {
    let (_dir, _path, mut rt) = open_with_server("bad  bad");
    press(&mut rt, Key::Text("f".into()), Mods::ALT | Mods::SHIFT);
    wait(&mut rt, "the format", |app| {
        app.docs[0].edit.text == "bad bad"
    });
    assert!(rt.state.docs[0].dirty);
}

#[cfg(unix)]
#[test]
fn shows_a_card_under_the_pointer() {
    let (_dir, _path, mut rt) = open_with_server("bad word");
    rt.settle_all();
    let [x, y, ..] = rt.state.docs[0].text_rect().unwrap();
    rt.pointer_move(x + 4.0, y + 8.0);
    wait(&mut rt, "the card", |app| {
        app.lsp
            .card
            .as_ref()
            .is_some_and(|card| card.text.is_some())
    });
    rt.settle_all();
    // What it says can be selected and copied, and a press doesn't reach the editor under it.
    let caret = selected(&rt);
    let (middle, line) = rt.find("hover-text").unwrap();
    rt.pointer_move(middle + 60.0, line);
    rt.pointer_down(middle + 60.0, line);
    rt.pointer_move(middle - 75.0, line);
    rt.pointer_up(middle - 75.0, line);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.selected_text().as_deref(), Some("about this"));
    assert_eq!(selected(&rt), caret);
    command(&mut rt, 'c');
    let copied = rt.take_copy_request().unwrap();
    assert_eq!(copied.content().text(), "about this");
    rt.pointer_move(x + 400.0, y + 300.0);
    wait(&mut rt, "the card to close", |app| app.lsp.card.is_none());
}

#[test]
fn a_missing_server_is_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let pack = "name = \"X\"\nextensions = [\"x\"]\n[[lsp]]\ncommand = \"kod-no-such-server\"\n";
    fs::write(dir.path().join("x.toml"), pack).unwrap();
    let path = dir.path().join("a.x");
    let mut app = App::new(vec![path], Some(dir.path()));
    app.trust.folders.push("/".into());
    let mut rt = build(app).headless_runtime(
        (1000.0, 700.0),
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    wait(&mut rt, "the server", |app| {
        app.lsp
            .servers
            .iter()
            .any(|server| server.stopped().is_some())
    });
    assert_eq!(rt.state.notice, None);
}

#[test]
fn runs_commands_from_the_menus() {
    let (_dir, _path, mut rt) = open_file("one two");
    press(&mut rt, Key::Text("x".into()), Mods::NONE);
    click(&mut rt, "menu-menu-Edit-trigger");
    assert!(rt.state.menu.is_open());
    click(&mut rt, "menu-item-edit.undo");
    assert_eq!(rt.state.docs[0].edit.text, "one two");
    assert!(!rt.state.menu.is_open());

    click(&mut rt, "menu-menu-Edit-trigger");
    click(&mut rt, "menu-item-edit.select_all");
    assert_eq!(selected(&rt), (0, 7));
    click(&mut rt, "menu-menu-Edit-trigger");
    click(&mut rt, "menu-item-edit.cut");
    assert_eq!(rt.state.docs[0].edit.text, "");
    type_text(&mut rt, "new");
    assert_eq!(rt.state.docs[0].edit.text, "new");

    click(&mut rt, "menu-menu-File-trigger");
    press(&mut rt, Key::Escape, Mods::NONE);
    assert!(!rt.state.menu.is_open());
    click(&mut rt, "menu-menu-File-trigger");
    click(&mut rt, "menu-item-tab.close");
    assert!(matches!(rt.state.prompt, Some(Prompt::CloseTab(_))));
}

#[test]
fn zooms_and_remembers_it() {
    let (dir, _path, mut rt) = open_file("one");
    let state = dir.path().join("config/state.json");
    rt.state.load_state(state.clone());
    command(&mut rt, '=');
    assert_eq!(rt.state.zoom.percent, 110);
    command(&mut rt, '-');
    command(&mut rt, '-');
    assert_eq!(rt.state.zoom.percent, 90);
    command(&mut rt, '0');
    assert_eq!(rt.state.zoom.percent, 100);
    click(&mut rt, "zoom-button");
    click(&mut rt, "zoom-150");
    assert_eq!(rt.state.zoom.percent, 150);
    assert!(!rt.state.status_menus.is_open());

    let mut wheel = rune::WheelEvent::new(0.0, 50.0).at(400.0, 300.0);
    wheel.ticks = Some(1.0);
    rt.wheel_event(wheel);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.zoom.percent, 150);
    wheel.mods = Mods::CMD;
    rt.wheel_event(wheel);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.zoom.percent, 160);

    let mut next = App::new(Vec::new(), None);
    next.load_state(state);
    assert_eq!(next.zoom.percent, 160);
}

#[test]
fn chooses_the_indentation() {
    let (_dir, _path, mut rt) = open_file("a\n    b");
    click(&mut rt, "indent-button");
    click(&mut rt, "indent-Space-2");
    assert_eq!(rt.state.docs[0].edit.text, "a\n    b");
    press(&mut rt, Key::Tab, Mods::NONE);
    assert_eq!(rt.state.docs[0].edit.text, "  a\n    b");
    command(&mut rt, 'z');

    click(&mut rt, "indent-button");
    click(&mut rt, "indent-Space-4");
    rt.state.docs[0].edit.set_caret(7);
    click(&mut rt, "indent-button");
    click(&mut rt, "convert-Tab");
    assert_eq!(rt.state.docs[0].edit.text, "a\n\tb");
    assert_eq!(rt.state.docs[0].edit.focus, 4);
    command(&mut rt, 'z');
    assert_eq!(rt.state.docs[0].edit.text, "a\n    b");
}

#[test]
fn chooses_the_line_endings() {
    let (_dir, path, mut rt) = open_file("a\r\nb\n");
    assert!(rt.state.docs[0].mixed_endings);
    click(&mut rt, "ending-button");
    click(&mut rt, "ending-CRLF");
    assert!(rt.state.docs[0].dirty && !rt.state.docs[0].mixed_endings);
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "a\r\nb\r\n");

    click(&mut rt, "ending-button");
    click(&mut rt, "ending-LF");
    assert!(rt.state.docs[0].dirty);
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "a\nb\n");
}

#[test]
fn the_active_tab_is_in_view() {
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<_> = (0..20)
        .map(|n| dir.path().join(format!("a_long_file_name_{n}.txt")))
        .collect();
    let mut rt = open(&[]);
    let in_view = |rt: &mut Runtime<App>, id: u64| {
        for _ in 0..90 {
            rt.frame(1.0 / 60.0);
        }
        let elements = rt.elements();
        let key = format!("t-{id}");
        let tab = elements.iter().find(|e| e.key.as_ref() == Some(&key));
        let [x, _, w, _] = tab.unwrap().rect;
        assert!(x >= -1.0 && x + w <= 1001.0, "tab {id} is at {x}, {w} wide");
    };
    for (n, path) in paths.into_iter().enumerate() {
        rt.state.open_file(path, None);
        wait(&mut rt, "the file", |app| app.docs.len() == n + 1);
    }
    in_view(&mut rt, 20);
    press(&mut rt, Key::Tab, Mods::CTRL);
    assert_eq!(rt.state.active, Some(1));
    in_view(&mut rt, 1);
}

#[test]
fn an_unsaved_tab_is_marked() {
    let (_dir, _path, mut rt) = open_file("a");
    assert!(rt.find("unsaved").is_none());
    type_text(&mut rt, "b");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("unsaved").is_some());
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    rt.settle_all();
    assert!(rt.find("unsaved").is_none());
}

#[test]
fn double_clicking_beside_the_tabs_opens_a_new_file() {
    let (_dir, _path, mut rt) = open_file("a");
    let double_click = |rt: &mut Runtime<App>, x: f32, y: f32| {
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        for _ in 0..2 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        }
    };
    let (x, y) = rt.find("t-1").unwrap();
    double_click(&mut rt, x, y);
    assert_eq!(rt.state.docs.len(), 1);
    double_click(&mut rt, 900.0, y);
    assert_eq!(rt.state.docs.len(), 2);
    assert_eq!(rt.state.active, Some(2));
    type_text(&mut rt, "new");
    assert_eq!(rt.state.docs[1].edit.text, "new");
}

#[test]
fn settings_apply_when_saved() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("kod");
    let mut rt = open(&[]);
    rt.state.load_settings(config.clone());
    let before = rt.state.config.style;
    command(&mut rt, ',');
    click(&mut rt, "settings-file");
    wait(&mut rt, "the settings", |app| app.docs.len() == 2);
    rt.update(|app, tx| app.remove(app.docs[0].id, tx));
    rt.settle_all();
    assert!(config.join("fonts").is_dir());

    let save = |rt: &mut Runtime<App>, text: &str| {
        command(rt, 'a');
        type_text(rt, text);
        command(rt, 's');
        wait(rt, "the save", |app| !app.docs[0].dirty);
    };
    save(&mut rt, "font_size = 20");
    assert_eq!(rt.state.config.style.size, 20.0);
    assert_eq!(rt.state.config.style.family, before.family);
    assert_eq!(rt.state.notice, None);

    save(&mut rt, "font_size = 900");
    assert_eq!(rt.state.config.style.size, 20.0);
    assert!(rt.state.notice.take().unwrap().contains("font_size"));

    save(&mut rt, "font = 'No Such Font'");
    wait(&mut rt, "the check", |app| app.notice.is_some());
    assert!(rt.state.notice.take().unwrap().contains("No Such Font"));
}

fn run_git(folder: &Path, args: &[&str]) {
    let who = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
    let mut git = std::process::Command::new("git");
    let output = git.current_dir(folder).args(who).args(args).output();
    assert!(output.unwrap().status.success());
}

#[test]
fn marks_what_differs_from_git() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    fs::write(&path, "one\ntwo\n").unwrap();
    run_git(dir.path(), &["init", "-q", "-b", "work"]);
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-qm", "x"]);
    let mut rt = open(&[dir.path(), &path]);
    wait(&mut rt, "the file and the branch", |app| {
        app.active.is_some() && app.git.head == "work"
    });
    assert!(rt.state.git.files.is_empty());
    type_text(&mut rt, "x");
    wait(&mut rt, "the change", |app| !app.docs[0].changes.is_empty());
    assert_eq!(rt.state.docs[0].changes[0].lines, 0..1);
    command(&mut rt, 's');
    wait(&mut rt, "the status", |app| {
        app.git.files.contains_key("a.txt")
    });
    run_git(dir.path(), &["commit", "-qam", "y"]);
    rt.state.focus_changed(true);
    wait(&mut rt, "the commit", |app| {
        app.git.files.is_empty() && app.docs[0].changes.is_empty()
    });
}

#[test]
fn chooses_a_theme() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(&[]);
    rt.state.load_settings(dir.path().to_path_buf());
    rt.update(|app, tx| app.run(kod_core::command::Command::ChooseTheme, tx));
    rt.frame(1.0 / 60.0);
    type_text(&mut rt, "dracula");
    let dracula = crate::theme::find("Dracula").unwrap();
    assert_eq!(rt.state.theme(), dracula);
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.config.theme, dracula);
    let file = fs::read_to_string(dir.path().join("settings.toml")).unwrap();
    assert!(file.contains("\ntheme = \"Dracula\"\n"), "{file}");
    assert_eq!(rt.state.notice, None);
}

#[test]
fn saves_by_itself() {
    let (_dir, path, mut rt) = open_file("a");
    type_text(&mut rt, "b");
    rt.state.focus_changed(false);
    assert!(rt.state.docs[0].dirty);
    rt.state.config.settings.auto_save = crate::settings::AutoSave::Focus;
    rt.state.focus_changed(false);
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "ba");

    rt.state.config.settings.auto_save = crate::settings::AutoSave::Delay;
    type_text(&mut rt, "c");
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "bca");
}

#[test]
fn the_minimap_scrolls_the_text() {
    let (_dir, _path, mut rt) = open_file(&"some text\n".repeat(1000));
    let offset = |rt: &Runtime<App>| rt.state.docs[0].layout.scroll_offset()[1];
    assert_eq!(offset(&rt), 0.0);
    let (x, _) = rt.find("minimap").unwrap();
    rt.pointer_down(x, 600.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x, 600.0);
    rt.frame(1.0 / 60.0);
    let scrolled = offset(&rt);
    assert!(scrolled > 1000.0, "{scrolled}");
    rt.state.config.settings.minimap = false;
    rt.settle_all();
}

/// A PDF with one red page of 200 by 100 points for each of `pages`.
fn red_pdf(pages: usize) -> Vec<u8> {
    padded_pdf(pages, 0)
}

/// With so many bytes that nothing needs.
fn padded_pdf(pages: usize, padding: usize) -> Vec<u8> {
    let kids: Vec<_> = (0..pages).map(|n| format!("{} 0 R", n + 4)).collect();
    let paint = "1 0 0 rg 0 0 200 100 re f";
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        format!("<</Type/Pages/Count {pages}/Kids[{}]>>", kids.join(" ")),
        format!("<</Length {}>>stream\n{paint}\nendstream", paint.len()),
    ];
    let page = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 3 0 R>>";
    objects.extend(std::iter::repeat_n(page.to_owned(), pages));
    let mut pdf = format!("%PDF-1.4\n%{}\n", "x".repeat(padding));
    let mut table = String::from("0000000000 65535 f \n");
    for (n, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", pdf.len());
        pdf += &format!("{} 0 obj\n{object}\nendobj\n", n + 1);
    }
    let (start, size) = (pdf.len(), objects.len() + 1);
    pdf += &format!("xref\n0 {size}\n{table}trailer\n<</Size {size}/Root 1 0 R>>\n");
    pdf += &format!("startxref\n{start}\n%%EOF");
    pdf.into_bytes()
}

#[test]
fn shows_a_pdf_and_never_writes_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pdf");
    let bytes = red_pdf(30);
    fs::write(&path, &bytes).unwrap();
    let mut rt = open(&[&path]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    let details = |app: &App| app.docs[0].viewer.as_ref().unwrap().details();
    assert_eq!(details(&rt.state), "Page 1 of 30");
    rt.wheel_event(rune::WheelEvent::new(0.0, -2000.0).at(500.0, 400.0));
    wait(&mut rt, "the scrolling", |app| {
        details(app) != "Page 1 of 30"
    });
    for key in ['s', 'v', 'a', 'x', '/'] {
        command(&mut rt, key);
    }
    assert!(!rt.state.docs[0].dirty);
    let id = rt.state.docs[0].id;
    rt.update(|app, tx| app.save(id, tx));
    std::thread::sleep(Duration::from_millis(50));
    rt.frame(1.0 / 60.0);
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn a_damaged_file_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.pdf", "a.png"] {
        let path = dir.path().join(name);
        fs::write(&path, "nothing").unwrap();
        let mut rt = open(&[&path]);
        wait(&mut rt, "the notice", |app| app.notice.is_some());
        assert!(rt.state.docs.is_empty());
    }
}

#[test]
fn previews_markdown_and_shows_images() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let dir = tempfile::tempdir().unwrap();
    fs::copy(docs.join("editor.png"), dir.path().join("a.png")).unwrap();
    let path = dir.path().join("a.md");
    fs::write(&path, "# Title\n\n[picture](a.png)\n\n![x](a.png)\n").unwrap();
    let mut rt = open(&[&path]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    press(
        &mut rt,
        Key::Text("V".into()),
        Mods {
            shift: true,
            ..Mods::CMD
        },
    );
    assert_eq!(rt.state.docs.len(), 2, "{:?}", rt.state.notice);
    assert!(rt.find("markdown").is_some());
    rt.state.open_file(dir.path().join("a.png"), None);
    wait(&mut rt, "the image", |app| app.docs.len() == 3);
    let details = rt.state.active_doc().unwrap().viewer.as_ref().unwrap();
    assert_eq!(details.details(), "1200 × 800");
    assert!(rt.find("image").is_some());
}

#[test]
fn a_button_beside_the_tabs_shows_the_preview() {
    let dir = tempfile::tempdir().unwrap();
    let (page, code) = (dir.path().join("a.md"), dir.path().join("a.rs"));
    fs::write(&page, "# Title\n").unwrap();
    fs::write(&code, "").unwrap();
    let mut rt = open(&[&page]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    let file = rt.state.active.unwrap();
    click(&mut rt, "preview-toggle-0");
    rt.settle_all();
    let preview = rt.state.preview_of(file).unwrap();
    assert_eq!((preview.name().as_str(), preview.pane), ("Preview a.md", 1));
    let preview = preview.id;
    assert!(rt.find("markdown").is_some());
    assert_eq!(rt.state.active, Some(file));
    type_text(&mut rt, "x");
    assert_eq!(rt.state.doc(file).unwrap().edit.text, "x# Title\n");

    // It is a tab like others, so it can go to where the file is.
    rt.update(|app, tx| app.move_tab(preview, tx));
    rt.settle_all();
    assert!(!rt.state.is_split());
    assert_eq!(rt.state.active, Some(preview));
    assert!(rt.find("markdown").is_some());
    click(&mut rt, "preview-toggle-0");
    assert!(rt.state.preview_of(file).is_none());
    assert_eq!(rt.state.active, Some(file));

    rt.settle_all();
    let (x, y) = rt.find("preview-toggle-0").unwrap();
    assert!(x > 950.0);
    for _ in 0..2 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.docs.iter().all(|doc| doc.name() != "Untitled"));

    rt.state.open_file(code, None);
    wait(&mut rt, "the code", |app| {
        app.docs.iter().any(|doc| doc.name() == "a.rs")
    });
    rt.settle_all();
    assert!(rt.find("preview-toggle-0").is_none());
}

#[test]
fn a_preview_closes_with_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("a.md");
    fs::write(&page, "# Title\n").unwrap();
    let mut rt = open(&[&page]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    let file = rt.state.active.unwrap();
    rt.update(|app, tx| app.toggle_preview(tx));
    assert!(rt.state.is_split());
    rt.update(|app, tx| app.close(file, tx));
    wait(&mut rt, "the preview", |app| app.docs.is_empty());
    assert!(!rt.state.is_split());
}

#[test]
fn a_preview_comes_back_with_the_tabs() {
    let config = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let page = folder.path().join("a.md");
    fs::write(&page, "# Title\n").unwrap();
    let mut rt = window(config.path(), &[folder.path(), &page]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    rt.update(|app, tx| app.toggle_preview(tx));
    rt.state.end_session();
    drop(rt);
    wait_for_end(config.path());
    let mut rt = window(config.path(), &[folder.path()]);
    wait(&mut rt, "the tabs", |app| app.docs.len() == 2);
    assert!(rt.state.is_split());
    let file = rt.state.active.unwrap();
    assert_eq!(rt.state.preview_of(file).map(|doc| doc.pane), Some(1));
}

#[test]
fn the_preview_draws_formulas_and_diagrams() {
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("a.md");
    let text = "# Top\n\n[go](#down)\n\n> [!NOTE]\n> Read\n\n$$\nx^2\n$$\n\n```mermaid\ngraph TD\nA-->B\n```\n\n<details><summary>More</summary>\n\ninside\n\n</details>\n\n";
    let text = format!("{text}{}## Down\n", "line\n\n".repeat(80));
    fs::write(&page, text).unwrap();
    let mut rt = open(&[&page]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    rt.update(|app, tx| app.toggle_preview(tx));
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    rt.settle_all();
    let has = |rt: &Runtime<App>, text: &str| {
        let mut all = rt.elements().into_iter();
        all.any(|own| {
            own.key.as_deref() != Some("input")
                && own.text.as_deref().is_some_and(|own| own.contains(text))
        })
    };
    assert!(rt.find("alert-title").is_some());
    assert!(!has(&rt, "graph TD"), "the source of the diagram is shown");
    assert!(has(&rt, "More") && !has(&rt, "inside"));
    for _ in 0..500 {
        rt.frame(1.0 / 60.0);
        if !has(&rt, "x^2") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!has(&rt, "x^2"), "the source of the formula is shown");
}

#[test]
fn asks_before_running_code_from_a_folder() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("project");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("a.x"), "").unwrap();
    run_git(&folder, &["init", "-q", "-b", "work"]);
    let pack = "name = \"X\"\nextensions = [\"x\"]\n[[lsp]]\ncommand = \"kod-no-such-server\"\n";
    fs::write(dir.path().join("x.toml"), pack).unwrap();
    let state = dir.path().join("state.json");
    let run = || {
        let mut app = App::new(vec![folder.clone(), folder.join("a.x")], Some(dir.path()));
        app.load_state(state.clone());
        let mut rt = start(app);
        wait(&mut rt, "the file", |app| app.active.is_some());
        rt
    };

    let mut rt = run();
    assert_eq!(rt.state.prompt, Some(Prompt::Trust));
    click(&mut rt, "prompt-discard");
    std::thread::sleep(Duration::from_millis(50));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.prompt, None);
    assert!(rt.state.lsp.servers.is_empty() && rt.state.git.head.is_empty());
    click(&mut rt, "restricted");
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "git", |app| app.git.head == "work");
    assert_eq!(rt.state.lsp.servers.len(), 1);
    command(&mut rt, '=');

    let mut rt = run();
    assert_eq!((rt.state.prompt, rt.state.zoom.percent), (None, 110));
    wait(&mut rt, "git", |app| app.git.head == "work");
    assert!(!rt.state.is_trusted(&folder.join("../other")));
    assert!(!rt.state.is_trusted(dir.path()));
}

#[cfg(unix)]
#[test]
fn runs_commands_in_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(&[dir.path()]);
    wait(&mut rt, "the folder", |app| app.root.is_some());
    press(
        &mut rt,
        Key::Text("`".into()),
        Mods {
            ctrl: true,
            ..Mods::NONE
        },
    );
    wait(&mut rt, "the terminal", |app| app.terminals.focused);
    // The files are looked at soon after Enter, which is too early if the shell still starts.
    wait(&mut rt, "the prompt", |app| {
        let terminal = app.terminals.active();
        terminal.is_some_and(|terminal| !terminal.screen().trim().is_empty())
    });
    type_text(&mut rt, "printf '%s-%s\\n' four two; touch made");
    press(&mut rt, Key::Enter, Mods::NONE);
    let shows = |app: &App, text: &str| {
        let screen = app.terminals.active().map(|terminal| terminal.screen());
        screen.is_some_and(|screen| screen.contains(text))
    };
    wait(&mut rt, "the output", |app| shows(app, "four-two"));
    wait(&mut rt, "the new file", |app| app.files.contains("made"));
    // This one takes longer than kod waits at first.
    type_text(&mut rt, "sleep 1.5; touch later; echo");
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the later file", |app| app.files.contains("later"));

    command(&mut rt, 'j');
    assert!(!rt.state.terminals.open);
    command(&mut rt, 'j');
    wait(&mut rt, "the terminal", |app| app.terminals.focused);
    assert!(shows(&rt.state, "four-two"));

    // It can have the space of the editor, which is where it was after that.
    let path = dir.path().join("made");
    fs::write(&path, "line\n".repeat(300)).unwrap();
    rt.update(|app, _| app.open_file(path, None));
    wait(&mut rt, "the file", |app| app.active.is_some());
    let draw = |rt: &mut Runtime<App>| {
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
    };
    draw(&mut rt);
    let offset = |app: &App| app.active_doc().unwrap().layout.scroll_offset()[1];
    let key = crate::app::scroll_key(rt.state.active.unwrap());
    rt.update(|_, tx| tx.scroll_to_instant(key, 0.0, 500.0));
    draw(&mut rt);
    assert_eq!(offset(&rt.state), 500.0);
    let height = |rt: &Runtime<App>| rt.presented("terminal-panel").unwrap().0[3];
    let before = height(&rt);
    click(&mut rt, "terminal-maximize");
    draw(&mut rt);
    assert!(height(&rt) > before + 200.0 && rt.find("tab-bar").is_none());
    click(&mut rt, "terminal-maximize");
    draw(&mut rt);
    assert_eq!((height(&rt), offset(&rt.state)), (before, 500.0));
    click(&mut rt, "terminal-maximize");
    let id = rt.state.active.unwrap();
    rt.update(|app, tx| app.select(id, tx));
    draw(&mut rt);
    assert_eq!((height(&rt), offset(&rt.state)), (before, 500.0));
    rt.update(|app, tx| app.toggle_terminal(tx));
    wait(&mut rt, "the terminal", |app| app.terminals.focused);

    type_text(&mut rt, "exit");
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the end", |app| app.terminals.active().is_none());
    assert!(!rt.state.terminals.open && !rt.state.terminals.focused);
}

#[test]
fn nothing_has_round_corners() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.rs");
    fs::write(&path, "fn long() {}\n".repeat(300)).unwrap();
    for n in 0..100 {
        fs::write(dir.path().join(format!("{n}.txt")), "").unwrap();
    }
    let mut rt = open(&[dir.path(), &path]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    let check = |rt: &mut Runtime<App>, what: &str| {
        rt.settle_all();
        let elements = rt.elements();
        // Rune reports 4 for every mark in a text, whatever it draws.
        let round = elements
            .iter()
            .filter(|e| e.radius > 0.0 && e.role != "mark");
        let round: Vec<_> = round.map(|e| (&e.path, e.radius)).collect();
        assert!(round.is_empty(), "{what}: {round:?}");
        elements.iter().any(|e| e.key.as_deref() == Some("thumb"))
    };
    assert!(check(&mut rt, "the editor"), "no scroll bar");
    command(&mut rt, 'f');
    type_text(&mut rt, "long");
    check(&mut rt, "find");
    command(&mut rt, 'p');
    check(&mut rt, "go to file");
    press(&mut rt, Key::Escape, Mods::NONE);
    click(&mut rt, "indent-button");
    check(&mut rt, "a menu");
}

#[cfg(unix)]
fn accept(rt: &mut Runtime<App>, word: &str) {
    type_text(rt, &word[..1]);
    wait(rt, "the menu", |app| app.lsp.menu.is_some());
    type_text(rt, &word[1..]);
    press(rt, Key::Enter, Mods::NONE);
}

#[cfg(unix)]
#[test]
fn fills_in_the_parameters_of_a_completion() {
    let (_dir, _path, mut rt) = open_with_server("\nbad\n");
    accept(&mut rt, "apply");
    wait(&mut rt, "the import", |app| {
        app.docs[0].edit.text == "import apply\napply(one, two)\nbad\n"
    });
    let text = |rt: &Runtime<App>| rt.state.docs[0].edit.selected().to_owned();
    let parameter = |app: &App| {
        let signature = app.lsp.call.as_ref()?.signature.as_ref()?;
        Some(signature.label[signature.parameter.clone()?].to_owned())
    };
    assert_eq!(text(&rt), "one");
    wait(&mut rt, "the parameters", |app| {
        parameter(app).as_deref() == Some("one: A")
    });
    rt.settle_all();
    assert!(rt.find("call-label").is_some());
    type_text(&mut rt, "1");
    press(&mut rt, Key::Tab, Mods::NONE);
    assert_eq!(text(&rt), "two");
    wait(&mut rt, "the next parameter", |app| {
        parameter(app).as_deref() == Some("two: B")
    });
    press(&mut rt, Key::Tab, Mods::SHIFT);
    assert_eq!(text(&rt), "1");
    press(&mut rt, Key::Tab, Mods::NONE);
    type_text(&mut rt, "2");
    press(&mut rt, Key::Tab, Mods::NONE);
    type_text(&mut rt, ";");
    let doc = &rt.state.docs[0];
    assert_eq!(doc.edit.text, "import apply\napply(1, 2);\nbad\n");
    assert_eq!(doc.stops, None);
    wait(&mut rt, "the card to close", |app| app.lsp.call.is_none());
    press(&mut rt, Key::Tab, Mods::NONE);
    assert!(rt.state.docs[0].edit.text.contains(";    "));
}

#[cfg(unix)]
#[test]
fn a_completion_follows_the_indentation() {
    let (_dir, _path, mut rt) = open_with_server("  \nbad\n");
    press(&mut rt, Key::End, Mods::NONE);
    accept(&mut rt, "block");
    let edit = &rt.state.docs[0].edit;
    assert_eq!(edit.text, "  block {\n      \n  }\nbad\n");
    assert_eq!(edit.focus, "  block {\n      ".len());
}

#[cfg(unix)]
#[test]
fn shows_more_about_a_completion() {
    let (_dir, _path, mut rt) = open_with_server("bad\n");
    press(&mut rt, Key::Text(" ".into()), Mods::CTRL);
    wait(&mut rt, "more", |app| {
        let item = app.lsp.menu.as_ref().and_then(|menu| menu.active_item());
        item.is_some_and(|(_, more)| more.doc.as_deref() == Some("about apple"))
    });
    rt.settle_all();
    let card = rt.find("item-text").unwrap();
    assert!(card.0 > rt.find("completions-content").unwrap().0);
}

#[cfg(unix)]
#[test]
fn renames_in_open_and_closed_files() {
    let (dir, _path, mut rt) = open_with_server("bad bad\n");
    let other = dir.path().join("other.fake");
    fs::write(&other, "bad\r\nx\r\n").unwrap();
    press(&mut rt, Key::Function(2), Mods::NONE);
    rt.settle_all();
    type_text(&mut rt, "fine");
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the rename", |app| {
        app.docs[0].edit.text == "fine fine\n"
    });
    wait(&mut rt, "the other file", |_| {
        fs::read_to_string(&other).unwrap() == "fine\r\nx\r\n"
    });
    command(&mut rt, 'z');
    assert_eq!(rt.state.docs[0].edit.text, "bad bad\n");
}

#[cfg(unix)]
#[test]
fn lists_references() {
    let (dir, _path, mut rt) = open_with_server("x\n bad\n");
    fs::write(dir.path().join("other.fake"), "bad there").unwrap();
    press(&mut rt, Key::Function(12), Mods::SHIFT | Mods::ALT);
    wait(&mut rt, "the list", |app| {
        app.picker.as_ref().is_some_and(|p| p.choices.len() == 2)
    });
    rt.settle_all();
    type_text(&mut rt, "there");
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the file", |app| app.docs.len() == 2);
    assert_eq!(rt.state.active_doc().unwrap().name(), "other.fake");
}

#[cfg(unix)]
#[test]
fn fixes_problems() {
    let (_dir, _path, mut rt) = open_with_server("bad x\n");
    let choose = |rt: &mut Runtime<App>, text: &str| {
        command(rt, '.');
        wait(rt, "the list", |app| app.picker.is_some());
        rt.settle_all();
        type_text(rt, text);
        press(rt, Key::Enter, Mods::NONE);
    };
    choose(&mut rt, "");
    wait(&mut rt, "the fix", |app| {
        app.docs[0].edit.text == "good x\n"
    });
    choose(&mut rt, "add");
    wait(&mut rt, "the command", |app| {
        app.docs[0].edit.text == "added\ngood x\n"
    });
}

#[cfg(unix)]
#[test]
fn formats_before_saving() {
    let (_dir, path, mut rt) = open_with_server("bad  bad\n");
    rt.state.config.settings.format_on_save = true;
    type_text(&mut rt, "x");
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "xbad bad\n");
}

#[cfg(unix)]
#[test]
fn hints_make_room_in_the_text() {
    let content = "a hinted b\nx hinted\nplain b bad\n";
    let (_dir, _path, mut rt) = open_with_server(content);
    let style = rt.state.config.style;
    let place = |rt: &Runtime<App>, byte| rt.state.docs[0].position(byte, style).unwrap();
    let before = 9.0 * rune::text::advance("0", style);
    wait(&mut rt, "the hints", |app| {
        app.docs[0].position(9, style).unwrap()[0] > before
    });
    rt.settle_all();
    assert!(rt.find("hint-8").is_some() && rt.find("hint-19").is_some());
    let [left, top, ..] = rt.state.docs[0].text_rect().unwrap();
    // The editor and kod agree about where things are.
    for byte in [2, 9, 13, 22] {
        let [x, y] = place(&rt, byte);
        let at = [left + x + 2.0, top + y + 5.0];
        assert_eq!(rt.state.docs[0].byte_at(at, style), Some((byte, true)));
        rt.pointer_down(at[0], at[1]);
        rt.pointer_up(at[0], at[1]);
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.docs[0].edit.focus, byte);
    }
    rt.update(|app, _| app.docs[0].edit.set_caret(0));
    type_text(&mut rt, "z");
    assert_eq!(rt.state.docs[0].edit.text, format!("z{content}"));
    rt.state.config.settings.inlay_hints = false;
    wait(&mut rt, "no hints", |app| {
        app.docs[0].position(10, style).unwrap()[0] < before + 20.0
    });
}

#[test]
fn a_tab_is_as_wide_as_four_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.go");
    fs::write(&path, "\ta\n    b\n").unwrap();
    let mut rt = open(&[&path]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    rt.settle_all();
    let style = rt.state.config.style;
    let x = |rt: &Runtime<App>, byte| rt.state.docs[0].position(byte, style).unwrap()[0];
    assert!((x(&rt, 1) - x(&rt, 7)).abs() < 0.5);
    press(&mut rt, Key::Tab, Mods::NONE);
    assert_eq!(rt.state.docs[0].edit.text, "\t\ta\n    b\n");
}

#[test]
fn selects_matches_and_edits_them_together() {
    let (_dir, _path, mut rt) = open_file("one ones one\none");
    rt.settle_all();
    let text = |rt: &Runtime<App>| rt.state.docs[0].edit.text.clone();
    for _ in 0..3 {
        command(&mut rt, 'd');
    }
    command(&mut rt, 'u');
    type_text(&mut rt, "x");
    assert_eq!(text(&rt), "x ones x\none");
    command(&mut rt, 'z');
    assert_eq!(text(&rt), "one ones one\none");
    press(&mut rt, Key::Escape, Mods::NONE);
    press(&mut rt, Key::Command('l'), Mods::CMD | Mods::SHIFT);
    let carets = |rt: &Runtime<App>| rt.state.docs[0].edit.carets().len();
    assert!(carets(&rt) > 2);
}

#[test]
fn moves_and_deletes_lines_with_the_keys() {
    let (_dir, _path, mut rt) = open_file("a\nb\nc\n");
    rt.settle_all();
    let text = |rt: &Runtime<App>| rt.state.docs[0].edit.text.clone();
    press(&mut rt, Key::Down, Mods::ALT);
    assert_eq!(text(&rt), "b\na\nc\n");
    press(&mut rt, Key::Down, Mods::ALT | Mods::SHIFT);
    assert_eq!(text(&rt), "b\na\na\nc\n");
    press(&mut rt, Key::Command('k'), Mods::CMD | Mods::SHIFT);
    assert_eq!(text(&rt), "b\na\nc\n");
    press(&mut rt, Key::Enter, Mods::CMD);
    type_text(&mut rt, "d");
    assert_eq!(text(&rt), "b\na\nc\nd\n");
    for _ in 0..5 {
        command(&mut rt, 'z');
    }
    assert_eq!(text(&rt), "a\nb\nc\n");
    // The keys for text do nothing to it from the find bar.
    command(&mut rt, 'f');
    rt.settle_all();
    press(&mut rt, Key::Enter, Mods::CMD);
    press(&mut rt, Key::Down, Mods::ALT);
    assert_eq!(text(&rt), "a\nb\nc\n");
}

#[test]
fn breakpoints_follow_their_lines_and_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.go");
    let state = dir.path().join("state.json");
    fs::write(&path, "a\nb\nc\n").unwrap();
    let kept = || {
        let state = fs::read_to_string(&state).unwrap();
        let state: serde_json::Value = serde_json::from_str(&state).unwrap();
        let points = &state["breakpoints"][path.to_str().unwrap()];
        let points = points.as_array().cloned().unwrap_or_default();
        let lines = points.iter().map(|point| point["line"].as_u64().unwrap());
        lines.collect::<Vec<_>>()
    };
    let mut app = App::new(vec![path.clone()], None);
    app.trust.folders.push("/".into());
    app.load_state(state.clone());
    app.trust.folders.push("/".into());
    let mut rt = start(app);
    wait(&mut rt, "the file", |app| app.active.is_some());
    rt.settle_all();
    press(&mut rt, Key::Down, Mods::NONE);
    press(&mut rt, Key::Function(9), Mods::NONE);
    assert_eq!(kept(), [1]);
    press(&mut rt, Key::Up, Mods::NONE);
    press(&mut rt, Key::Enter, Mods::NONE);
    rt.settle_all();
    press(&mut rt, Key::Function(9), Mods::NONE);
    assert_eq!(kept(), [1, 2]);
    press(&mut rt, Key::Function(9), Mods::NONE);
    assert_eq!(kept(), [2]);
}

/// Debugs a real program. Needs `dlv` and `rust-gdb`.
#[test]
#[ignore]
fn debugs_real_programs() {
    let go = "package main\n\nimport \"fmt\"\n\nfunc add(a, b int) int {\n\tsum := a + b\n\treturn sum\n}\n\nfunc main() {\n\tfmt.Println(add(1, 2))\n}\n";
    let rust = "fn add(a: i32, b: i32) -> i32 {\n    let sum = a + b;\n    println!(\"in\");\n    sum\n}\n\nfn main() {\n    println!(\"{}\", add(1, 2));\n}\n";
    let manifest = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    for (project, about, file, code, line) in [
        ("go.mod", "module demo\n\ngo 1.22\n", "main.go", go, 6),
        ("Cargo.toml", manifest, "src/main.rs", rust, 2),
    ] {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join(project), about).unwrap();
        let path = dir.path().join(file);
        fs::write(&path, code).unwrap();
        let mut rt = open(&[dir.path(), &path]);
        wait(&mut rt, "the file", |app| app.active.is_some());
        rt.settle_all();
        let id = rt.state.docs[0].id;
        rt.state.toggle_breakpoint(id, line);
        press(&mut rt, Key::Function(5), Mods::NONE);
        let shown = |app: &App| {
            let session = app.debug.session.as_ref();
            session.and_then(|session| session.line_in(&path))
        };
        wait(&mut rt, "the breakpoint", |app| shown(app).is_some());
        assert_eq!(shown(&rt.state), Some((line, true)), "{file}");
        let variable = |rt: &mut Runtime<App>, name: &str| {
            for _ in 0..500 {
                rt.frame(1.0 / 60.0);
                std::thread::sleep(Duration::from_millis(10));
                let elements = rt.elements();
                let mut found = elements.iter().filter_map(|e| e.key.clone());
                if found.any(|key| key.starts_with("variable-") && key.ends_with(name)) {
                    return;
                }
            }
            panic!("{name} is not shown");
        };
        variable(&mut rt, "/a");
        rt.settle_all();
        click(&mut rt, "debug-input");
        type_text(&mut rt, "a + 40");
        press(&mut rt, Key::Enter, Mods::NONE);
        wait(&mut rt, "the value", |app| app.debug.printed("41"));
        press(&mut rt, Key::Function(10), Mods::NONE);
        wait(&mut rt, "the step", |app| {
            shown(app).is_some_and(|(at, _)| at != line)
        });
        press(&mut rt, Key::Function(5), Mods::NONE);
        wait(&mut rt, "the end", |app| app.debug.session.is_none());
        assert!(rt.state.debug.printed("3"), "{file}: no output");
    }
}

#[cfg(unix)]
#[test]
fn marks_what_linters_find() {
    let dir = tempfile::tempdir().unwrap();
    let packs = dir.path().join("packs");
    fs::create_dir(&packs).unwrap();
    let pack = r#"
name = "Checked"
extensions = ["checked"]
[[linter]]
command = "grep"
args = ["-Hn", "bad", "${file}"]
pattern = '^(?P<file>.+?):(?P<line>\d+):(?P<message>.+)$'
[[linter]]
command = "./no-such-linter"
pattern = '(?P<line>)(?P<message>)'
"#;
    fs::write(packs.join("checked.toml"), pack).unwrap();
    let path = dir.path().join("a.checked");
    fs::write(&path, "x\n  bad one\n").unwrap();
    let mut app = App::new(vec![path.clone()], Some(&packs));
    app.trust.folders.push("/".into());
    let mut rt = start(app);
    let marks = |app: &App| {
        let marks = app.docs.first().map(|doc| doc.marks.clone());
        let marks = marks.unwrap_or_default().into_iter();
        marks
            .map(|mark| (mark.range, mark.message))
            .collect::<Vec<_>>()
    };
    wait(&mut rt, "the problem", |app| !marks(app).is_empty());
    assert_eq!(marks(&rt.state), [(4..11, "bad one".to_owned())]);
    assert!(rt.state.linters.failed.is_empty());
    rt.settle_all();
    type_text(&mut rt, "bad");
    command(&mut rt, 's');
    wait(&mut rt, "the new problem", |app| marks(app).len() == 2);
    assert_eq!(marks(&rt.state)[0].0, 0..4);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn goes_back_and_forward_through_files() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    fs::write(&a, "line\n".repeat(50)).unwrap();
    fs::write(&b, "other\n".repeat(50)).unwrap();
    let mut rt = open(&[&a]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    rt.settle_all();
    let place = |app: &App| {
        let doc = app.active_doc()?;
        Some((doc.name(), doc.edit.line_of_byte(doc.edit.focus)))
    };
    let at = |name: &str, line| Some((name.to_owned(), line));
    let go = |rt: &mut Runtime<App>, line: &str| {
        press(rt, Key::Text("g".into()), Mods::CTRL);
        rt.settle_all();
        type_text(rt, line);
        press(rt, Key::Enter, Mods::NONE);
    };
    go(&mut rt, "4");
    go(&mut rt, "40");
    rt.state.open_file(b.clone(), None);
    wait(&mut rt, "the other file", |app| {
        place(app) == at("b.txt", 0)
    });
    press(&mut rt, Key::Left, Mods::ALT);
    assert_eq!(place(&rt.state), at("a.txt", 39));
    press(&mut rt, Key::Left, Mods::ALT);
    assert_eq!(place(&rt.state), at("a.txt", 3));
    press(&mut rt, Key::Left, Mods::ALT);
    assert_eq!(place(&rt.state), at("a.txt", 3), "there is nothing before");
    press(&mut rt, Key::Right, Mods::ALT);
    assert_eq!(place(&rt.state), at("a.txt", 39));
    // A file that was closed opens again.
    let id = rt.state.docs[1].id;
    rt.state.docs.retain(|doc| doc.id != id);
    press(&mut rt, Key::Right, Mods::ALT);
    wait(&mut rt, "the closed file", |app| {
        place(app) == at("b.txt", 0)
    });
    rt.settle_all();
    rt.button_down(500.0, 300.0, rune::PointerButton::Back);
    rt.button_up(500.0, 300.0, rune::PointerButton::Back);
    rt.frame(1.0 / 60.0);
    assert_eq!(place(&rt.state), at("a.txt", 39));
}

#[test]
fn the_settings_tab_writes_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(&[]);
    rt.state.load_settings(dir.path().to_path_buf());
    let file = || fs::read_to_string(dir.path().join("settings.toml")).unwrap();
    command(&mut rt, ',');
    click(&mut rt, "setting-minimap");
    assert!(!rt.state.config.settings.minimap);
    assert!(file().contains("\nminimap = false\n"), "{}", file());
    click(&mut rt, "reset-minimap");
    assert!(rt.state.config.settings.minimap);
    assert!(file().contains("\n# minimap = true\n"), "{}", file());

    click(&mut rt, "section-Text");
    click(&mut rt, "setting-font_size");
    press(&mut rt, Key::Up, Mods::NONE);
    assert_eq!(rt.state.config.settings.font_size, 14.0);
    assert!(file().contains("\nfont_size = 14\n"), "{}", file());

    // The search looks in all sections.
    click(&mut rt, "settings-query");
    type_text(&mut rt, "colors of the window");
    click(&mut rt, "setting-theme");
    type_text(&mut rt, "dracula");
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.config.settings.theme, "Dracula");
    assert!(rt.state.active_doc().unwrap().is_settings());
    click(&mut rt, "section-Text");
    click(&mut rt, "setting-font");
    wait(&mut rt, "the fonts", |app| {
        app.picker.as_ref().is_some_and(|p| !p.choices.is_empty())
    });
    press(&mut rt, Key::Escape, Mods::NONE);
    assert!(rt.state.picker.is_none());
    rt.update(|app, tx| app.run(kod_core::command::Command::About, tx));
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    assert!(rt.find("about-link").is_some());
    assert_eq!(rt.state.docs.len(), 1);
    command(&mut rt, 'w');
    assert!(rt.state.docs.is_empty());
    assert_eq!(rt.state.notice, None);
}

#[test]
fn an_update_shows_a_button() {
    use crate::updates::State;
    use kod_core::update::Version;

    let mut rt = open(&[]);
    let shown = |rt: &mut Runtime<App>| {
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        rt.find("update").is_some()
    };
    assert!(!shown(&mut rt));
    let version = Version::current();
    rt.state.update_checked(Err("offline".into()));
    assert!(!shown(&mut rt));
    assert_eq!(rt.state.notice, None);

    // Without a file to replace, nothing is downloaded.
    rt.state.update_program("/nowhere/kod".into());
    rt.state.updates.due = false;
    rt.state.update_checked(Ok(Some(version)));
    assert!(shown(&mut rt));
    rt.state.config.settings.check_updates = false;
    assert!(!shown(&mut rt));
    rt.state.config.settings.check_updates = true;
    click(&mut rt, "update");
    wait(&mut rt, "the failure", |app| app.notice.is_some());
    assert_eq!(rt.state.updates.state, State::Available(version));

    // Staying in kod means that it doesn't start again later.
    rt.state.update_installed(version, Ok(()));
    command(&mut rt, 'n');
    press(&mut rt, Key::Text("a".into()), Mods::NONE);
    rt.state.updates.restarting = true;
    assert_eq!(rt.request_close(), rune::CloseResponse::Defer);
    rt.frame(0.0);
    click(&mut rt, "prompt-cancel");
    assert!(!rt.state.updates.restarting);
    assert!(shown(&mut rt));
}

#[test]
fn a_temporary_tab_is_replaced_until_it_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        fs::write(dir.path().join(name), name).unwrap();
    }
    let mut rt = open(&[dir.path()]);
    wait(&mut rt, "the tree", |app| app.files.contains("d.txt"));
    let names = |app: &App| app.docs.iter().map(|doc| doc.name()).collect::<Vec<_>>();
    let glance = |rt: &mut Runtime<App>, name: &str| {
        click(rt, name);
        wait(rt, name, |app| {
            app.active_doc().is_some_and(|doc| doc.name() == name)
        });
    };
    glance(&mut rt, "a.txt");
    glance(&mut rt, "b.txt");
    assert_eq!(names(&rt.state), ["b.txt"]);
    let tab = format!("t-{}", rt.state.docs[0].id);
    click(&mut rt, &tab);
    rt.settle_all();
    type_text(&mut rt, "x");
    glance(&mut rt, "c.txt");
    assert_eq!(names(&rt.state), ["b.txt", "c.txt"]);
    let tab = format!("t-{}", rt.state.docs[1].id);
    click(&mut rt, &tab);
    let (x, y) = rt.find(&tab).unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.docs[1].temporary);
    glance(&mut rt, "d.txt");
    assert_eq!(names(&rt.state), ["b.txt", "c.txt", "d.txt"]);

    // The menu acts on the tab it was opened on.
    let (x, y) = rt.find(&tab).unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(1.0 / 60.0);
    click(&mut rt, "tab.close_right");
    assert_eq!(names(&rt.state), ["b.txt", "c.txt"]);
    rt.update(|app, tx| app.run(kod_core::command::Command::CloseAllTabs, tx));
    assert_eq!(rt.state.prompt, Some(Prompt::CloseTabs));
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the tabs to close", |app| app.docs.is_empty());
    let saved = fs::read_to_string(dir.path().join("b.txt")).unwrap();
    assert_eq!(saved, "xb.txt");
}

#[test]
fn changes_files_in_the_tree() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(root.join(name), name).unwrap();
    }
    let mut rt = open(&[&root]);
    wait(&mut rt, "the tree", |app| app.files.contains("c.txt"));
    let menu = |rt: &mut Runtime<App>, on: &str, item: &str| {
        rt.settle_all();
        let (x, y) = rt.find(on).unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(1.0 / 60.0);
        click(rt, item);
        rt.settle_all();
    };

    menu(&mut rt, "src", "files.new_file");
    type_text(&mut rt, "deep/new.rs");
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the new file", |app| {
        let doc = app.active_doc();
        app.files.contains("src/deep/new.rs") && doc.is_some_and(|doc| doc.name() == "new.rs")
    });
    menu(&mut rt, "src", "files.new_folder");
    press(&mut rt, Key::Escape, Mods::NONE);
    wait(&mut rt, "the tree", |app| app.files.len() == 6);

    // The tab of a file goes with it.
    click(&mut rt, "a.txt");
    wait(&mut rt, "the file", |app| {
        app.active_doc().is_some_and(|doc| doc.name() == "a.txt")
    });
    press(&mut rt, Key::Function(2), Mods::NONE);
    rt.settle_all();
    type_text(&mut rt, "z");
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the new name", |app| {
        app.active_doc().is_some_and(|doc| doc.name() == "z.txt")
    });
    wait(&mut rt, "the tree", |app| app.files.contains("z.txt"));

    // Several files at once.
    let selected = |app: &App| app.files.selected().map(str::to_owned).collect::<Vec<_>>();
    click(&mut rt, "b.txt");
    rt.physical_input(rune::PhysicalInput::Modifiers(Mods::CMD));
    click(&mut rt, "c.txt");
    rt.physical_input(rune::PhysicalInput::Modifiers(Mods::NONE));
    assert_eq!(selected(&rt.state).len(), 2);
    command(&mut rt, 'x');
    click(&mut rt, "src");
    command(&mut rt, 'v');
    let request = rt.take_clipboard_read_requests().pop().unwrap();
    let cut = [root.join("b.txt"), root.join("c.txt")];
    let content = rune::ClipboardContent::default().with_files(cut);
    assert!(rt.complete_clipboard_read(request.id, content));
    wait(&mut rt, "the move", |app| {
        app.files.contains("src/b.txt") && app.files.contains("src/c.txt")
    });
    assert!(!root.join("b.txt").exists());

    // Dragging asks first.
    rt.settle_all();
    let (from, to) = (rt.find("z.txt").unwrap(), rt.find("src/deep").unwrap());
    rt.pointer_down(from.0, from.1);
    for step in 1..=10 {
        let part = step as f32 / 10.0;
        let at = |from: f32, to: f32| from + (to - from) * part;
        rt.pointer_move(at(from.0, to.0), at(from.1, to.1));
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(to.0, to.1);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.prompt, Some(Prompt::Move));
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the move", |app| {
        app.files.contains("src/deep/z.txt")
    });

    menu(&mut rt, "src/b.txt", "files.delete");
    assert_eq!(rt.state.prompt, Some(Prompt::Delete { permanent: false }));
    click(&mut rt, "prompt-accept");
    let request = rt.take_trash_requests().pop().unwrap();
    assert_eq!(request.paths, [root.join("src/b.txt")]);
    let failed = Err(rune::TrashError::Failed("no trash".into()));
    assert!(rt.complete_trash(request.id, failed));
    wait(&mut rt, "the question", |app| {
        app.prompt == Some(Prompt::Delete { permanent: true })
    });
    assert!(root.join("src/b.txt").exists());
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the tree", |app| !app.files.contains("src/b.txt"));
    assert!(!root.join("src/b.txt").exists());
}

#[cfg(not(target_os = "macos"))]
#[test]
fn replaces_what_it_finds() {
    let (_dir, _path, mut rt) = open_file("let a = 1;\nlet b = 2;\nLet c = 3;\nend");
    let text = |rt: &Runtime<App>| rt.state.docs[0].edit.text.clone();
    let before = text(&rt);
    command(&mut rt, 'h');
    rt.settle_all();
    type_text(&mut rt, r"let (\w)");
    assert!(rt.state.find.matches.is_empty());
    press(&mut rt, Key::Text("r".into()), Mods::ALT);
    assert_eq!(rt.state.find.matches.len(), 3);
    press(&mut rt, Key::Text("c".into()), Mods::ALT);
    assert_eq!(rt.state.find.matches.len(), 2);
    press(&mut rt, Key::Tab, Mods::NONE);
    rt.settle_all();
    type_text(&mut rt, "$1:");
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(text(&rt), "a: = 1;\nlet b = 2;\nLet c = 3;\nend");
    assert_eq!(rt.state.docs[0].edit.selected(), "let b");
    press(&mut rt, Key::Text("c".into()), Mods::ALT);
    click(&mut rt, "replace-all");
    assert_eq!(text(&rt), "a: = 1;\nb: = 2;\nc: = 3;\nend");
    assert!(rt.state.docs[0].dirty);
    // Each is one step to undo.
    rt.update(|app, tx| app.run(kod_core::command::Command::Undo, tx));
    rt.update(|app, tx| app.run(kod_core::command::Command::Undo, tx));
    assert_eq!(text(&rt), before);
}

#[test]
fn searches_the_folder_with_options() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "main domain\nMain\n").unwrap();
    let mut rt = open(&[dir.path()]);
    wait(&mut rt, "the tree", |app| app.files.contains("a.txt"));
    rt.update(|app, tx| app.run(kod_core::command::Command::SearchFolder, tx));
    rt.settle_all();
    type_text(&mut rt, "main");
    let count = |app: &App| app.picker.as_ref().map(|picker| picker.choices.len());
    wait(&mut rt, "the matches", |app| count(app) == Some(3));
    click(&mut rt, "find.word");
    wait(&mut rt, "the words", |app| count(app) == Some(2));
    click(&mut rt, "find.case");
    wait(&mut rt, "the case", |app| count(app) == Some(1));
}

#[test]
fn replaces_in_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(at(name), "one two one\n").unwrap();
    }
    let mut rt = open(&[dir.path(), &at("a.txt")]);
    wait(&mut rt, "the file and the tree", |app| {
        app.active.is_some() && app.files.contains("c.txt")
    });
    let plan = |rt: &mut Runtime<App>, with: &str| {
        rt.update(|app, tx| app.run(kod_core::command::Command::ReplaceInFolder, tx));
        rt.settle_all();
        type_text(rt, "one");
        wait(rt, "the matches", |app| {
            app.picker.as_ref().is_some_and(|p| !p.choices.is_empty())
        });
        press(rt, Key::Tab, Mods::NONE);
        rt.settle_all();
        command(rt, 'a');
        type_text(rt, with);
        press(rt, Key::Enter, Mods::NONE);
        wait(rt, "the question", |app| {
            app.prompt == Some(Prompt::Replace)
        });
    };
    plan(&mut rt, "1");
    assert_eq!(rt.state.find.plan.len(), 3);
    click(&mut rt, "prompt-cancel");
    assert!(rt.state.find.plan.is_empty() && rt.state.picker.is_some());
    assert_eq!(fs::read_to_string(at("b.txt")).unwrap(), "one two one\n");
    press(&mut rt, Key::Escape, Mods::NONE);

    plan(&mut rt, "1");
    fs::write(at("c.txt"), "changed one\n").unwrap();
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the result", |app| app.notice.is_some());
    assert!(rt.state.notice.take().unwrap().contains("c.txt"));
    assert_eq!(rt.state.docs[0].edit.text, "1 two 1\n");
    assert!(rt.state.docs[0].dirty && rt.state.picker.is_none());
    let read = |name| fs::read_to_string(at(name)).unwrap();
    assert_eq!(
        read("a.txt"),
        "one two one\n",
        "it is open, so it is not saved"
    );
    assert_eq!(read("b.txt"), "1 two 1\n");
    assert_eq!(read("c.txt"), "changed one\n");
}

#[test]
fn shows_the_columns_of_a_csv_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.csv");
    fs::write(&path, "id;name\n1;Ada, Countess\n22;\"x;y\"\n3\n").unwrap();
    let mut rt = open(&[&path]);
    wait(&mut rt, "the columns", |app| {
        app.active_doc().is_some_and(|doc| doc.columns.is_some())
    });
    let doc = &rt.state.docs[0];
    let columns = doc.columns.as_ref().unwrap();
    assert_eq!((columns.separator, columns.rows.len()), (';', 4));
    assert_eq!(
        columns.name_at(&doc.edit.text, 12),
        Some((2, "name".into()))
    );
    assert_eq!(doc.marks.len(), 1);
    assert_eq!(&doc.edit.text[doc.marks[0].range.clone()], "3");

    rt.update(|app, tx| app.run(kod_core::command::Command::AlignColumns, tx));
    let aligned = "id;name\n1 ;Ada, Countess\n22;\"x;y\"\n3\n";
    assert_eq!(rt.state.docs[0].edit.text, aligned);
    rt.update(|app, tx| app.run(kod_core::command::Command::TogglePreview, tx));
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    let cells = rt.elements();
    let shows = |label: &str| cells.iter().any(|e| e.text.as_deref() == Some(label));
    assert!(shows("x;y") && shows("Ada, Countess"));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn edits_with_the_keys_of_vim() {
    let (_dir, path, mut rt) = open_file("one two\nthree one\n");
    rt.state.modes.set_style(kod_core::modal::Style::Vim);
    let text = |rt: &Runtime<App>| rt.state.docs[0].edit.text.clone();
    let mode = |rt: &Runtime<App>| rt.state.modes.status().unwrap().0;
    assert_eq!(mode(&rt), "NORMAL");
    type_text(&mut rt, "wcwx y");
    assert_eq!(mode(&rt), "INSERT");
    press(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(
        (mode(&rt), text(&rt)),
        ("NORMAL", "one x y\nthree one\n".into())
    );
    // The word that was deleted and all that was typed are one step.
    type_text(&mut rt, "u");
    assert_eq!(text(&rt), "one two\nthree one\n");
    press(&mut rt, Key::Command('r'), Mods::CMD);
    assert_eq!(text(&rt), "one x y\nthree one\n");

    type_text(&mut rt, "gg/one");
    rt.settle_all();
    press(&mut rt, Key::Enter, Mods::NONE);
    rt.settle_all();
    assert!(!rt.state.find.open);
    assert_eq!((selected(&rt), mode(&rt)), ((14, 14), "NORMAL"));
    type_text(&mut rt, "n");
    assert_eq!(selected(&rt), (0, 0));

    type_text(&mut rt, "yyjp");
    let request = rt.take_clipboard_read_requests().pop().unwrap();
    let content = rune::ClipboardContent::new("one x y\n");
    assert!(rt.complete_clipboard_read(request.id, content));
    rt.frame(1.0 / 60.0);
    assert_eq!(text(&rt), "one x y\nthree one\none x y\n");

    type_text(&mut rt, ":");
    rt.settle_all();
    type_text(&mut rt, "%s/one/1/");
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(text(&rt), "1 x y\nthree 1\n1 x y\n");
    rt.settle_all();
    type_text(&mut rt, "ZZ");
    wait(&mut rt, "the tab to close", |app| app.docs.is_empty());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "1 x y\nthree 1\n1 x y\n"
    );
}

#[cfg(unix)]
#[test]
fn peeks_at_places() {
    let (_dir, _path, mut rt) = open_with_server("bad\nx\nbad\nbad target\n");
    press(&mut rt, Key::Function(12), Mods::SHIFT);
    wait(&mut rt, "the panel", |app| app.peek.is_some());
    rt.settle_all();
    assert!(rt.find("peek").is_some());
    // It starts at the next place after the caret's own.
    assert_eq!(rt.state.peek.as_ref().unwrap().active, 1);
    press(&mut rt, Key::Down, Mods::NONE);
    press(&mut rt, Key::Enter, Mods::NONE);
    assert!(rt.state.peek.is_none());
    assert_eq!(selected(&rt), (10, 10));

    let callers = kod_core::command::Command::ShowCallers;
    rt.update(|app, tx| app.run(callers, tx));
    wait(&mut rt, "the callers", |app| app.peek.is_some());
    press(&mut rt, Key::Escape, Mods::NONE);
    assert!(rt.state.peek.is_none());
    rt.update(|app, tx| app.run(callers, tx));
    wait(&mut rt, "the callers", |app| app.peek.is_some());
    type_text(&mut rt, "y");
    assert!(rt.state.peek.is_none());

    // Everything else is in the menu of the text.
    let (x, y) = rt.find("editor-area").unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(1.0 / 60.0);
    click(&mut rt, "go.definition");
    let target = rt.state.docs[0].edit.text.find("target").unwrap();
    wait(&mut rt, "the jump", |app| app.docs[0].edit.focus == target);
}

#[cfg(unix)]
#[test]
fn underlines_what_can_be_clicked() {
    let (_dir, _path, mut rt) = open_with_server("bad word\ntarget");
    rt.settle_all();
    let [x, y, ..] = rt.state.docs[0].text_rect().unwrap();
    rt.pointer_move(x + 4.0, y + 8.0);
    rt.frame(1.0 / 60.0);
    rt.physical_input(rune::PhysicalInput::Modifiers(Mods::CTRL | Mods::CMD));
    rt.frame(1.0 / 60.0);
    let link = |app: &App| app.lsp.link_in(&app.docs[0]);
    wait(&mut rt, "the link", |app| link(app) == Some(0..3));
    rt.physical_input(rune::PhysicalInput::Modifiers(Mods::NONE));
    rt.frame(1.0 / 60.0);
    assert_eq!(link(&rt.state), None);
}

#[cfg(unix)]
#[test]
fn shows_what_the_caret_is_in() {
    let (_dir, _path, mut rt) = open_with_server("bad word");
    wait(&mut rt, "the symbols", |app| {
        let doc = &app.docs[0];
        !doc.symbols.around(&doc.edit.text, 0).is_empty()
    });
    rt.settle_all();
    assert!(rt.find("crumb-file").is_some());
    assert!(rt.find("symbol-0-0").is_some());
}

#[test]
fn keeps_the_start_of_a_block_in_view() {
    let body = "    if b {\n        c();\n    }\n".repeat(100);
    let (_dir, _path, mut rt) = open_file(&format!("fn a() {{\n{body}}}\n"));
    rt.settle_all();
    assert!(rt.find("stuck").is_none());
    assert!(rt.find("end-0").is_some());
    assert!(rt.find("indent-0-1").is_some());
    rt.wheel_event(rune::WheelEvent::new(0.0, -1000.0).at(500.0, 400.0));
    rt.settle_all();
    click(&mut rt, "stuck-0");
    assert_eq!(selected(&rt), (0, 0));
    rt.settle_all();
    assert!(rt.find("stuck").is_none());

    // The caret is never under these lines.
    let end = rt.state.docs[0].edit.text.len();
    rt.update(|app, tx| app.show_bytes(app.docs[0].id, end..end, tx));
    rt.settle_all();
    for _ in 0..60 {
        press(&mut rt, Key::Up, Mods::NONE);
    }
    rt.settle_all();
    let doc = &rt.state.docs[0];
    let caret = doc.position(doc.edit.focus, rt.state.config.style);
    let caret = caret.unwrap()[1];
    let line = rt.state.config.style.line_height;
    assert!(caret - doc.layout.scroll_offset()[1] >= line - 8.0);

    let settings = &mut rt.state.config.settings;
    settings.sticky_lines = false;
    settings.line_ends = false;
    settings.indent_colors = false;
    settings.breadcrumbs = false;
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    for key in ["stuck", "end-0", "indent-0-1", "crumbs"] {
        assert!(rt.find(key).is_none(), "{key}");
    }
}

#[test]
fn compares_a_file_with_its_past() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    fs::write(&path, "old\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &["commit", "-q", "-m", "The first"],
    ] {
        let mut git = std::process::Command::new("git");
        git.args(["-c", "user.name=Ada", "-c", "user.email=a@b.c"]);
        let done = git.args(args).current_dir(dir.path()).status().unwrap();
        assert!(done.success());
    }
    let mut rt = open(&[&path]);
    wait(&mut rt, "git", App::can_use_git);
    type_text(&mut rt, "new ");
    use kod_core::command::Command;
    rt.update(|app, tx| app.run(Command::OpenChanges, tx));
    wait(&mut rt, "the changes", |app| {
        app.active_doc().unwrap().name() == "a.txt (changes)"
    });
    rt.settle_all();
    command(&mut rt, 'w');
    rt.update(|app, tx| app.run(Command::FileHistory, tx));
    wait(&mut rt, "the history", |app| app.picker.is_some());
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the commit", |app| app.docs.len() == 2);
    rt.settle_all();
    command(&mut rt, 'w');

    rt.state.config.settings.line_author = true;
    wait(&mut rt, "the author", |app| {
        app.docs[0].authors.of(0).is_some()
    });
    rt.settle_all();
    assert!(rt.find("line-author").is_some());
}

#[cfg(unix)]
#[test]
fn runs_a_test_from_its_button() {
    let dir = tempfile::tempdir().unwrap();
    let packs = dir.path().join("packs");
    fs::create_dir(&packs).unwrap();
    let pack = r#"
name = "Run"
extensions = ["run"]
[[run]]
pattern = '^test (?P<name>.+)'
command = "echo"
args = ["ran ${name} of ${fileStem}"]
"#;
    fs::write(packs.join("run.toml"), pack).unwrap();
    let path = dir.path().join("a.run");
    fs::write(&path, "x\ntest it's\n").unwrap();
    let mut app = App::new(vec![path.clone()], Some(&packs));
    app.trust.folders.push("/".into());
    let mut rt = start(app);
    wait(&mut rt, "the file", |app| {
        app.active_doc().is_some_and(|doc| doc.runs.is_at(1))
    });
    type_text(&mut rt, "y");
    rt.settle_all();
    assert!(rt.find("debug-1").is_none());
    click(&mut rt, "run-1");
    wait(&mut rt, "the output", |app| {
        let terminal = app.terminals.active();
        terminal.is_some_and(|t| t.screen().contains("\nran it's of a"))
    });
    // The file was saved first.
    assert_eq!(fs::read_to_string(&path).unwrap(), "yx\ntest it's\n");
}

/// Needs `dlv`, `go`, `cargo` and `rust-gdb`.
#[test]
#[ignore]
fn debugs_real_tests() {
    let go = "package demo\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\tsum := 1 + 2\n\tt.Log(sum)\n}\n";
    let rust = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n#[test]\nfn adds() {\n    let sum = add(1, 2);\n    assert_eq!(sum, 3);\n}\n";
    let manifest = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    for (project, about, file, code, line) in [
        ("go.mod", "module demo\n\ngo 1.22\n", "a_test.go", go, 6),
        ("Cargo.toml", manifest, "src/lib.rs", rust, 7),
    ] {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join(project), about).unwrap();
        let path = dir.path().join(file);
        fs::write(&path, code).unwrap();
        let mut rt = open(&[dir.path(), &path]);
        wait(&mut rt, "the file", |app| app.active.is_some());
        rt.settle_all();
        let id = rt.state.docs[0].id;
        rt.state.toggle_breakpoint(id, line);
        let button = if file.ends_with(".go") {
            "debug-4"
        } else {
            "debug-5"
        };
        click(&mut rt, button);
        let shown = |app: &App| {
            let session = app.debug.session.as_ref();
            session.and_then(|session| session.line_in(&path))
        };
        wait(&mut rt, "the breakpoint", |app| shown(app).is_some());
        assert_eq!(shown(&rt.state), Some((line, true)), "{file}");
        press(&mut rt, Key::Function(5), Mods::NONE);
        wait(&mut rt, "the end", |app| app.debug.session.is_none());
    }
}

#[cfg(unix)]
#[test]
fn follows_the_text_under_the_pointer_as_it_scrolls() {
    let lines: String = (0..200).map(|n| format!("word{n} bad\n")).collect();
    let (_dir, _path, mut rt) = open_with_server(&format!("{lines}target"));
    rt.settle_all();
    let word = |app: &App| {
        let doc = &app.docs[0];
        let link = app.lsp.link_in(doc)?;
        Some(doc.edit.text[link].to_owned())
    };
    // The word that is drawn at a height in the window.
    let drawn = |rt: &Runtime<App>, y: f32| {
        let doc = &rt.state.docs[0];
        let top = doc.text_rect().unwrap()[1];
        let line = (y - top) / rt.state.config.style.line_height;
        format!("word{}", line as usize)
    };
    let (x, y) = (rt.state.docs[0].text_rect().unwrap()[0] + 4.0, 400.0);
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    rt.physical_input(rune::PhysicalInput::Modifiers(Mods::CTRL | Mods::CMD));
    wait(&mut rt, "the link", |app| word(app).is_some());
    let first = word(&rt.state).unwrap();
    assert_eq!(first, drawn(&rt, y));
    rt.wheel_event(rune::WheelEvent::new(0.0, -1000.0).at(x, y));
    wait(&mut rt, "the scrolling", |app| {
        app.docs[0].layout.scroll_offset()[1] == 1000.0
    });
    rt.settle_all();
    rt.pointer_move(x + 12.0, y);
    wait(&mut rt, "another link", |app| {
        word(app).is_some_and(|word| word != first)
    });
    let second = word(&rt.state).unwrap();
    assert_eq!(second, drawn(&rt, y));
}

#[test]
fn large_files_have_no_ligatures() {
    let (_dir, _path, mut rt) = open_file(&"a -> b;\n".repeat(5000));
    let style = rt.state.config.style;
    let of = |app: &App| app.docs[0].style(style).features;
    assert_eq!(of(&rt.state), style.features);
    type_text(&mut rt, &"x".repeat(10));
    rt.state.docs[0].set_text(&"a -> b;\n".repeat(70_000), 0);
    assert_eq!(of(&rt.state), "");
    let doc = &rt.state.docs[0];
    assert_eq!(doc.line_count(), 70_001);
    for line in [0, 1, 69_999, 70_000, 70_001] {
        assert_eq!(doc.line(line), doc.edit.line_range(line));
    }
}

#[test]
fn draws_only_a_part_of_a_long_line() {
    let long: String = (0..20_000).map(|n| format!("ğ{n};")).collect();
    let (_dir, path, mut rt) = open_file(&format!("first\n{long}\nlast\n"));
    rt.settle_all();
    let drawn = |rt: &Runtime<App>| {
        let doc = &rt.state.docs[0];
        doc.edit.text[doc.drawn(doc.line(1))].to_owned()
    };
    assert!(drawn(&rt).len() < 10_000 && drawn(&rt).starts_with("ğ0;"));
    assert_eq!(rt.state.docs[0].drawn(0..5), 0..5);
    // The part follows the caret, and the text stays whole.
    let at = rt.state.docs[0].edit.text.find("ğ15000;").unwrap();
    rt.update(|app, tx| app.show_bytes(app.docs[0].id, at..at, tx));
    wait(&mut rt, "the part", |app| {
        let doc = &app.docs[0];
        doc.edit.text[doc.drawn(doc.line(1))].contains("ğ15000;")
    });
    rt.settle_all();
    // A place left of the caret, which is at the edge of what is in view.
    let at = rt.state.docs[0].edit.text.find("ğ14990;").unwrap();
    // The computed place is where a click on it leads back to.
    let style = rt.state.config.style;
    let doc = &rt.state.docs[0];
    let [left, top, ..] = doc.text_rect().unwrap();
    let [x, y] = doc.position(at, style).unwrap();
    assert!((60.0..900.0).contains(&(left + x)), "in view: {}", left + x);
    let place = [left + x + 2.0, top + y + 4.0];
    assert_eq!(doc.byte_at(place, style), Some((at, true)));
    rt.update(|app, _| app.point_at(app.docs[0].id, place));
    rt.frame(1.0 / 60.0);
    assert_eq!(selected(&rt), (at, at));
    type_text(&mut rt, "new");
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    let saved = fs::read_to_string(&path).unwrap();
    assert_eq!(
        saved,
        format!("first\n{}\nlast\n", long.replace("ğ14990;", "newğ14990;"))
    );
    // Without long lines, nothing is hidden.
    rt.state.docs[0].set_text("short", 0);
    assert!(!rt.state.docs[0].hides());
}

#[test]
fn edits_the_hidden_parts_of_a_long_line() {
    let long: String = (0..5_000).map(|n| format!("a{n};")).collect();
    let (_dir, _path, mut rt) = open_file(&format!("{long}\n"));
    rt.settle_all();
    assert!(rt.state.docs[0].hides());
    // Replaces all, most of which are hidden.
    command(&mut rt, 'f');
    rt.settle_all();
    type_text(&mut rt, "a");
    rt.state.find.replacing = true;
    rt.state.find.replacement = rune::TextEdit::new("bc");
    rt.update(|app, tx| app.run(kod_core::command::Command::ReplaceAll, tx));
    rt.settle_all();
    assert_eq!(
        rt.state.docs[0].edit.text,
        format!("{}\n", long.replace('a', "bc"))
    );
    rt.update(|app, tx| app.run(kod_core::command::Command::Undo, tx));
    assert_eq!(rt.state.docs[0].edit.text, format!("{long}\n"));
    rt.settle_all();
    assert!(rt.state.docs[0].hides());

    rt.update(|app, tx| app.run(kod_core::command::Command::SelectAll, tx));
    rt.settle_all();
    assert_eq!(rt.state.docs[0].edit.selected(), format!("{long}\n"));
    let at = long.find("a4000;").unwrap();
    rt.update(|app, tx| app.show_bytes(app.docs[0].id, at..at + 5, tx));
    rt.settle_all();
    assert_eq!(rt.state.docs[0].edit.selected(), "a4000");
    // Other cursors stay in the part that is drawn.
    rt.update(|app, tx| app.show_bytes(app.docs[0].id, 0..1, tx));
    rt.update(|app, tx| app.run(kod_core::command::Command::SelectAllMatches, tx));
    rt.settle_all();
    type_text(&mut rt, "b");
    let text = &rt.state.docs[0].edit.text;
    assert_eq!(text.replace('b', "a"), format!("{long}\n"));
    assert!(text.starts_with("b0;b1;") && text.ends_with("a4999;\n"));
}

#[test]
fn chooses_the_language() {
    let (_dir, _path, mut rt) = open_file("a = 1\n");
    let name = |app: &App| {
        let language = app.docs[0].language.as_ref();
        language.map(|language| language.name.clone())
    };
    let choose = |rt: &mut Runtime<App>, text: &str| {
        click(rt, "language");
        rt.settle_all();
        type_text(rt, text);
        press(rt, Key::Enter, Mods::NONE);
        rt.settle_all();
    };
    choose(&mut rt, "python");
    assert_eq!(name(&rt.state).as_deref(), Some("Python"));
    // Saving doesn't go back to the one that fits the name.
    type_text(&mut rt, "b");
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(name(&rt.state).as_deref(), Some("Python"));
    choose(&mut rt, "plain");
    assert_eq!(name(&rt.state), None);
    choose(&mut rt, "detect");
    assert_eq!(name(&rt.state).as_deref(), Some("Rust"));
}

#[test]
fn changes_a_language_in_the_settings() {
    let dir = tempfile::tempdir().unwrap();
    let packs = dir.path().join("packs");
    let path = dir.path().join("go.mod");
    fs::write(&path, "module a // x\n").unwrap();
    let mut app = App::new(vec![path], Some(&packs));
    app.trust.folders.push("/".into());
    let mut rt = start(app);
    wait(&mut rt, "the file", |app| app.active.is_some());
    let language = |rt: &Runtime<App>| rt.state.docs[0].language.clone().unwrap();
    assert_eq!(language(&rt).name, "Go Module");
    let text = &rt.state.docs[0].edit.text;
    assert_eq!(
        crate::colors::highlight(Some(&language(&rt)), text).len(),
        3
    );

    rt.update(|app, tx| app.open_settings(tx));
    rt.settle_all();
    click(&mut rt, "settings-query");
    type_text(&mut rt, "go module");
    click(&mut rt, "language-gomod");
    let fill = |rt: &mut Runtime<App>, key: &str, text: &str| {
        rt.settle_all();
        click(rt, key);
        rt.settle_all();
        command(rt, 'a');
        type_text(rt, text);
        press(rt, Key::Enter, Mods::NONE);
        rt.settle_all();
    };
    let file = || fs::read_to_string(packs.join("gomod.toml")).unwrap();
    fill(&mut rt, "language-lsp-0", "gopls -v \"a b\"");
    assert_eq!(language(&rt).lsp[0].args, ["-v", "a b"]);
    fill(&mut rt, "language-lsp-1", "other");
    assert_eq!(language(&rt).lsp.len(), 2);
    // A width that is not possible isn't written.
    let before = file();
    fill(&mut rt, "language-indent", "99");
    assert_eq!(file(), before);
    fill(&mut rt, "language-indent", "8");
    assert_eq!(language(&rt).indent.width, 8);
    click(&mut rt, "language-reset-lsp");
    assert_eq!(language(&rt).lsp.len(), 1);
    assert!(
        !file().contains("lsp") && file().contains("indent"),
        "{}",
        file()
    );
    // Without its name, the file is plain text at once.
    fill(&mut rt, "language-filenames", "x.mod");
    assert_eq!(rt.state.docs[0].language, None);
    assert_eq!(rt.state.notice, None);
}

#[cfg(test)]
fn repository(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init", "-q", "-b", "work"]);
    run_git(dir.path(), &["config", "user.name", "Ada"]);
    run_git(dir.path(), &["config", "user.email", "a@b.c"]);
    for (name, text) in files {
        fs::write(dir.path().join(name), text).unwrap();
    }
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-qm", "First"]);
    dir
}

#[test]
fn stages_and_commits_in_the_panel() {
    use kod_core::command::Command;
    let dir = repository(&[("a.txt", "one\ntwo\nthree\n"), ("b.txt", "b\n")]);
    let path = dir.path().join("a.txt");
    fs::write(&path, "ONE\ntwo\nTHREE\n").unwrap();
    fs::write(dir.path().join("b.txt"), "changed\n").unwrap();
    fs::write(dir.path().join("new.txt"), "new\n").unwrap();
    let mut rt = open(&[dir.path(), &path]);
    let counts = |app: &App| {
        app.git.repo.as_ref().map(|repo| {
            let changes = &repo.changes;
            [
                changes.staged.len(),
                changes.changed.len(),
                changes.untracked.len(),
            ]
        })
    };
    wait(&mut rt, "the changes", |app| {
        app.active.is_some() && counts(app) == Some([0, 2, 1])
    });
    // Only the change at the cursor.
    wait(&mut rt, "the version in git", App::can_use_git);
    rt.update(|app, tx| app.run(Command::StageChange, tx));
    wait(&mut rt, "the change", |app| counts(app) == Some([1, 2, 1]));
    rt.update(|app, tx| app.run(Command::ShowGit, tx));
    rt.settle_all();
    click(&mut rt, "commit-message");
    type_text(&mut rt, "Second");
    press(&mut rt, Key::Enter, Mods::CTRL | Mods::CMD);
    wait(&mut rt, "the commit", |app| {
        counts(app) == Some([0, 2, 1]) && app.scm.message.text.is_empty()
    });
    // The other files, one by one and all at once.
    click(&mut rt, "scm-stage-Untracked-new.txt");
    wait(&mut rt, "the new file", |app| {
        counts(app) == Some([1, 2, 0])
    });
    click(&mut rt, "scm-unstage-Staged");
    wait(&mut rt, "the new file", |app| {
        counts(app) == Some([0, 2, 1])
    });
    click(&mut rt, "scm-discard-Changed-b.txt");
    assert_eq!(rt.state.prompt, Some(Prompt::Discard));
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the discard", |app| counts(app) == Some([0, 1, 1]));
    assert_eq!(fs::read_to_string(dir.path().join("b.txt")).unwrap(), "b\n");

    click(&mut rt, "amend");
    wait(&mut rt, "the message", |app| {
        app.scm.message.text == "Second"
    });
    click(&mut rt, "amend");
    click(&mut rt, "commit");
    wait(&mut rt, "the commit", |app| counts(app) == Some([0, 0, 0]));

    rt.update(|app, tx| app.run(Command::GitGraph, tx));
    wait(&mut rt, "the graph", |app| app.graph.len() == 3);
    rt.settle_all();
    let id = std::process::Command::new("git")
        .args(["rev-parse", "HEAD~1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let id = String::from_utf8(id.stdout).unwrap();
    click(&mut rt, &format!("commit-{}", id.trim()));
    let mut shown = false;
    for _ in 0..200 {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(5));
        shown = rt.find("touched-a.txt").is_some();
        if shown {
            break;
        }
    }
    assert!(shown);
    // Its changes are next to the list of files.
    wait(&mut rt, "the changes", |app| app.graph.shown_files() == 1);
    click(&mut rt, "touched-a.txt");
    assert_eq!(rt.state.active_doc().unwrap().name(), "Git Graph");
    click(&mut rt, "commit-open-0");
    wait(&mut rt, "the difference", |app| {
        let name = app.active_doc().unwrap().name();
        name == format!("a.txt ({})", &id[..8])
    });
    assert_eq!(rt.state.notice, None);
}

#[test]
fn steps_through_the_past_of_a_file() {
    let dir = repository(&[("a.txt", "1\n")]);
    let path = dir.path().join("a.txt");
    for text in ["2\n", "3\n"] {
        fs::write(&path, text).unwrap();
        run_git(dir.path(), &["commit", "-qam", text.trim()]);
    }
    fs::write(&path, "4\n").unwrap();
    let mut rt = open(&[&path]);
    wait(&mut rt, "git", App::can_use_git);
    use kod_core::command::Command;
    rt.update(|app, tx| app.run(Command::OpenChanges, tx));
    let shown = |app: &App| {
        app.shown_texts()
            .map(|texts| texts.join("|").replace('\n', ""))
    };
    let mut step = |key: Option<Key>, expected: &str| {
        if let Some(key) = key {
            press(&mut rt, key, Mods::ALT);
        }
        wait(&mut rt, expected, |app| {
            shown(app).as_deref() == Some(expected)
        });
        rt.settle_all();
    };
    step(None, "3|4");
    step(Some(Key::PageUp), "2|3");
    step(Some(Key::PageUp), "1|2");
    step(Some(Key::PageUp), "|1");
    step(Some(Key::PageUp), "|1");
    step(Some(Key::PageDown), "1|2");
    click(&mut rt, "change-with");
    rt.settle_all();
    assert_eq!(rt.state.docs.len(), 2);
}

#[test]
fn a_branch_changes_the_open_files() {
    let dir = repository(&[("a.txt", "old\n")]);
    run_git(dir.path(), &["switch", "-qc", "other"]);
    fs::write(dir.path().join("a.txt"), "other\n").unwrap();
    run_git(dir.path(), &["commit", "-qam", "x"]);
    let path = dir.path().join("a.txt");
    let mut rt = open(&[dir.path(), &path]);
    wait(&mut rt, "git", |app| {
        app.active.is_some() && app.git.head == "other"
    });
    click(&mut rt, "branch");
    wait(&mut rt, "the branches", |app| app.picker.is_some());
    rt.settle_all();
    type_text(&mut rt, "work");
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the branch", |app| {
        app.git.head == "work" && app.docs[0].edit.text == "old\n"
    });
    click(&mut rt, "branch");
    wait(&mut rt, "the branches", |app| app.picker.is_some());
    rt.settle_all();
    type_text(&mut rt, "my branch");
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the new branch", |app| app.git.head == "my-branch");
    assert_eq!(rt.state.notice, None);
}

#[test]
fn a_large_file_waits_for_typing_to_pause() {
    let dir = repository(&[("a.rs", &"fn main() {}\n".repeat(10_000))]);
    let path = dir.path().join("a.rs");
    let mut rt = open(&[&path]);
    wait(&mut rt, "the buttons", |app| {
        app.active_doc()
            .is_some_and(|doc| doc.base.text().is_some())
    });
    type_text(&mut rt, "x");
    assert!(rt.state.docs[0].is_large() && !rt.state.docs[0].has_rested());
    assert!(rt.state.docs[0].changes.is_empty());
    wait(&mut rt, "the mark", |app| !app.docs[0].changes.is_empty());
    assert_eq!(rt.state.docs[0].changes[0].lines, 0..1);
}

/// Two branches that change the same line of `a.txt`. The current one is `work`.
#[cfg(test)]
fn diverged() -> tempfile::TempDir {
    let dir = repository(&[("a.txt", "start\nold\nend\n")]);
    let commit = |text: &str, title: &str| {
        fs::write(dir.path().join("a.txt"), text).unwrap();
        run_git(dir.path(), &["commit", "-qam", title]);
    };
    run_git(dir.path(), &["switch", "-qc", "other"]);
    commit("start\ntheirs\nend\n", "Theirs");
    run_git(dir.path(), &["switch", "-q", "work"]);
    commit("start\nours\nend\n", "Ours");
    dir
}

#[test]
fn merges_and_resolves_conflicts() {
    use kod_core::command::Command;
    let dir = diverged();
    let path = dir.path().join("a.txt");
    let mut rt = open(&[dir.path(), &path]);
    wait(&mut rt, "git", |app| {
        app.active.is_some() && app.git.head == "work"
    });
    rt.update(|app, tx| app.run(Command::ShowGit, tx));
    rt.update(|app, tx| app.run(Command::MergeBranch, tx));
    wait(&mut rt, "the branches", |app| app.picker.is_some());
    rt.settle_all();
    press(&mut rt, Key::Enter, Mods::NONE);
    let operation = |app: &App| app.git.repo.as_ref().and_then(|repo| repo.operation);
    wait(&mut rt, "the conflict", |app| {
        operation(app).is_some()
            && app.docs[0].conflicts.len() == 1
            && app.docs[0].conflicts.has_versions()
    });
    assert!(rt.state.notice.take().unwrap().contains("conflicts"));
    assert!(!rt.state.can_run(Command::GoOn));
    assert!(!rt.state.can_run(Command::Stash));
    // Both the text and the versions above it can choose.
    rt.settle_all();
    assert!(rt.find("take-Incoming-0").is_some());
    click(&mut rt, "version-Both-0");
    assert_eq!(rt.state.docs[0].edit.text, "start\nours\ntheirs\nend\n");
    rt.update(|app, tx| app.run(Command::Undo, tx));
    wait(&mut rt, "the conflict", |app| {
        app.docs[0].conflicts.len() == 1
    });
    click(&mut rt, "take-Incoming-0");
    assert_eq!(rt.state.docs[0].edit.text, "start\ntheirs\nend\n");
    click(&mut rt, "resolve");
    wait(&mut rt, "staging", |app| app.can_run(Command::GoOn));
    click(&mut rt, "git.continue");
    wait(&mut rt, "the merge", |app| operation(app).is_none());
    assert_eq!(rt.state.notice, None);
    assert!(rt.find("conflict-bar").is_none());

    // The same for a rebase, which is given up.
    run_git(dir.path(), &["reset", "-q", "--hard", "HEAD^"]);
    rt.update(|app, _| app.refresh_files());
    rt.update(|app, _| app.ask_rebase("other".into()));
    assert_eq!(rt.state.prompt, Some(Prompt::Rebase));
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the rebase", |app| operation(app).is_some());
    rt.state.notice = None;
    // Both lose something, so both ask.
    click(&mut rt, "git.skip");
    assert_eq!(rt.state.prompt, Some(Prompt::Skip));
    click(&mut rt, "prompt-cancel");
    click(&mut rt, "git.abort");
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the end", |app| operation(app).is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), "start\nours\nend\n");
}

#[test]
fn stashes_and_picks_commits() {
    use kod_core::command::Command;
    let dir = repository(&[("a.txt", "a\n")]);
    run_git(dir.path(), &["switch", "-qc", "other"]);
    fs::write(dir.path().join("b.txt"), "b\n").unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-qm", "Add b"]);
    for tag in 0..12 {
        run_git(dir.path(), &["tag", &format!("v0.{tag}.0")]);
    }
    run_git(dir.path(), &["switch", "-q", "work"]);
    let path = dir.path().join("a.txt");
    fs::write(&path, "changed\n").unwrap();
    let mut rt = open(&[dir.path(), &path]);
    wait(&mut rt, "git", |app| {
        app.active.is_some() && app.can_run(Command::Stash)
    });
    rt.update(|app, tx| app.run(Command::ShowGit, tx));
    rt.settle_all();
    click(&mut rt, "scm-stash");
    rt.settle_all();
    type_text(&mut rt, "Later");
    press(&mut rt, Key::Enter, Mods::NONE);
    let stashes = |app: &App| app.git.repo.as_ref().map_or(0, |repo| repo.stashes.len());
    wait(&mut rt, "the stash", |app| {
        stashes(app) == 1 && app.docs[0].edit.text == "a\n"
    });
    let stash = rt.state.git.repo.as_ref().unwrap().stashes[0].clone();
    assert_eq!(stash.title, "Later");
    click(&mut rt, &format!("stash-{}", stash.id));
    let file = format!("stashed-{}-a.txt", stash.id);
    for _ in 0..300 {
        rt.frame(1.0 / 60.0);
        if rt.find(&file).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    click(&mut rt, &file);
    wait(&mut rt, "the difference", |app| {
        app.shown_texts() == Some(&["a\n".into(), "changed\n".into()])
    });
    click(&mut rt, &format!("stash-pop-{}", stash.id));
    wait(&mut rt, "the changes", |app| {
        stashes(app) == 0 && app.docs[0].edit.text == "changed\n"
    });

    rt.update(|app, tx| app.run(Command::GitGraph, tx));
    wait(&mut rt, "the graph", |app| app.graph.len() == 2);
    rt.settle_all();
    // The tags that have no room are in one label.
    assert!(rt.find("more-names").is_some());
    let at = (0..2).find(|&at| rt.state.can_run_on_commit(Command::CherryPick, at));
    rt.update(|app, tx| app.run_on_commit(Command::CherryPick, at.unwrap(), tx));
    wait(&mut rt, "the commit", |app| app.graph.len() == 3);
    assert_eq!(fs::read_to_string(dir.path().join("b.txt")).unwrap(), "b\n");
    assert_eq!(rt.state.notice, None);
}

#[test]
fn lists_the_breakpoints() {
    use kod_core::command::Command;
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (dir.path().join("a.go"), dir.path().join("b.go"));
    for path in [&first, &second] {
        fs::write(path, "one\ntwo\nthree\n").unwrap();
    }
    let mut rt = open(&[&first]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    let first_id = rt.state.docs[0].id;
    rt.update(|app, _| app.toggle_breakpoint(first_id, 2));
    rt.update(|app, _| app.open_file(second.clone(), None));
    wait(&mut rt, "the file", |app| app.docs.len() == 2);
    let second_id = rt.state.docs[1].id;
    rt.update(|app, _| app.toggle_breakpoint(second_id, 1));
    rt.settle_all();
    click(&mut rt, "breakpoints");
    rt.settle_all();
    let point = format!("point-{}-2", first.display());
    click(&mut rt, &point);
    wait(&mut rt, "the line", |app| {
        let doc = app.active_doc().unwrap();
        doc.id == first_id && doc.edit.line_of_byte(doc.edit.focus) == 2
    });
    click(&mut rt, &format!("point-on-{}-2", first.display()));
    let sent = |app: &App, path: &Path| {
        let sent = app.debug.breakpoints.request(path, &kod_rpc::Paths::Local);
        sent["breakpoints"].as_array().unwrap().len()
    };
    assert_eq!(sent(&rt.state, &first), 0);
    click(&mut rt, &format!("point-remove-{}-2", first.display()));
    assert_eq!(rt.state.debug.breakpoints.count(), 1);
    rt.update(|app, tx| app.run(Command::RemoveBreakpoints, tx));
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    assert_eq!(rt.state.debug.breakpoints.count(), 0);
    assert!(rt.find("breakpoints").is_none());
}

#[test]
fn changes_commits_in_the_rebase_tab() {
    use kod_core::command::Command;
    let dir = repository(&[("a.txt", "a\n")]);
    for name in ["b", "c", "d"] {
        fs::write(dir.path().join(name), name).unwrap();
        run_git(dir.path(), &["add", "."]);
        run_git(dir.path(), &["commit", "-qm", name]);
    }
    let log = |format: &str| {
        let output = std::process::Command::new("git")
            .args(["log", &format!("--format={format}")])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let log = String::from_utf8(output.stdout).unwrap();
        log.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    let path = dir.path().join("a.txt");
    let mut rt = open(&[dir.path(), &path]);
    wait(&mut rt, "git", |app| {
        app.active.is_some() && app.can_run(Command::EditCommits)
    });
    let ids = log("%H");
    rt.update(|app, _| app.plan_rebase(Some(ids[2].clone())));
    wait(&mut rt, "the commits", |app| app.rebase.is_some());
    rt.settle_all();
    let steps = |app: &App| app.rebase.as_ref().unwrap().steps();
    // `d` goes to the bottom, with the mouse and then with the keys.
    let grip = rt.find(&format!("step-grip-{}", ids[0])).unwrap();
    rt.pointer_down(grip.0, grip.1);
    rt.pointer_move(grip.0, grip.1 + 31.0);
    rt.pointer_up(grip.0, grip.1 + 31.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(steps(&rt.state)[1].id, ids[0]);
    press(&mut rt, Key::Down, Mods::ALT);
    assert_eq!(steps(&rt.state)[2].id, ids[0]);
    press(&mut rt, Key::Up, Mods::NONE);
    press(&mut rt, Key::Text("f".into()), Mods::NONE);
    press(&mut rt, Key::Down, Mods::NONE);
    click(&mut rt, &format!("step-message-{}", ids[0]));
    type_text(&mut rt, "New ");
    rt.settle_all();
    click(&mut rt, "rebase-start");
    wait(&mut rt, "the rebase", |app| app.rebase.is_none());
    assert_eq!(rt.state.notice, None);
    assert_eq!(rt.state.docs.len(), 1);
    let titles = log("%s");
    assert_eq!((&*titles[0], titles.len()), ("c", 3));
    assert!(titles[1].contains("New") && titles[1].contains('d'));
}

#[test]
fn the_graph_stays_as_it_was() {
    use kod_core::command::Command;
    let dir = repository(&[("a.txt", "a\n")]);
    for at in 0..60 {
        let name = format!("{at}.txt");
        fs::write(dir.path().join(&name), format!("{at}\n").repeat(80)).unwrap();
        fs::write(dir.path().join("a.txt"), format!("{at}\n")).unwrap();
        run_git(dir.path(), &["add", "."]);
        run_git(dir.path(), &["commit", "-qm", &name]);
    }
    let path = dir.path().join("a.txt");
    let state = dir.path().join(".git/state.json");
    let mut app = App::new(vec![dir.path().into(), path], None);
    app.load_state(state.clone());
    app.trust.folders.push("/".into());
    let mut rt = start(app);
    wait(&mut rt, "git", |app| {
        app.active.is_some() && app.git.repo.is_some()
    });
    let text = rt.state.active.unwrap();
    rt.update(|app, tx| app.run(Command::GitGraph, tx));
    wait(&mut rt, "the graph", |app| app.graph.len() == 61);
    rt.settle_all();
    let id = rt.state.active.unwrap();
    let row = format!("commit-{}", rt.state.graph.id(2).unwrap());
    click(&mut rt, &row);
    wait(&mut rt, "the changes", |app| app.graph.shown_files() == 2);
    // The details fade in.
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }

    // The line above the details moves with the mouse.
    let top = |rt: &Runtime<App>| rt.presented("commit-details").unwrap().0[1];
    let before = top(&rt);
    let (x, y) = rt.find("commit-resize").unwrap();
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(x, y);
    for step in 1..=6 {
        rt.pointer_move(x, y - 10.0 * step as f32);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x, y - 60.0);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert!((before - top(&rt) - 60.0).abs() < 1.5);
    let kept = fs::read_to_string(&state).unwrap();
    assert!(kept.contains("graph_height"));

    // Settling doesn't say where things are scrolled to.
    let draw = |rt: &mut Runtime<App>| {
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
    };
    // Each part is where it was after another tab was shown.
    let diff = format!(
        "{}/scroll-scroll-area/scroll",
        row.replace("commit-", "commit-diff-")
    );
    rt.update(|_, tx| {
        tx.scroll_to_instant("graph-list", 0.0, 400.0);
        tx.scroll_to_instant(diff.clone(), 0.0, 300.0);
    });
    draw(&mut rt);
    let places = |rt: &Runtime<App>| {
        let at = |start| rt.state.scrolls.at(id, start).unwrap();
        (at("graph-list"), at("commit-diff-"))
    };
    assert_eq!(places(&rt), (400.0, 300.0));
    rt.update(|app, tx| app.select(text, tx));
    draw(&mut rt);
    assert!(rt.find("graph-list").is_none());
    rt.update(|app, tx| app.select(id, tx));
    draw(&mut rt);
    assert_eq!(places(&rt), (400.0, 300.0));
}

#[test]
fn marks_the_file_in_view() {
    use kod_core::command::Command;
    let dir = repository(&[("a.txt", "a\n")]);
    for at in 10..60 {
        fs::write(dir.path().join(format!("{at}.txt")), "x\n".repeat(30)).unwrap();
    }
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-qm", "Many"]);
    let path = dir.path().join("a.txt");
    let mut rt = open(&[dir.path(), &path]);
    wait(&mut rt, "git", |app| {
        app.active.is_some() && app.git.repo.is_some()
    });
    rt.update(|app, tx| app.run(Command::GitGraph, tx));
    wait(&mut rt, "the graph", |app| app.graph.len() == 2);
    rt.settle_all();
    let id = rt.state.graph.id(0).unwrap();
    click(&mut rt, &format!("commit-{id}"));
    wait(&mut rt, "the changes", |app| app.graph.shown_files() == 50);
    let draw = |rt: &mut Runtime<App>| {
        for _ in 0..90 {
            rt.frame(1.0 / 60.0);
        }
    };
    draw(&mut rt);
    assert_eq!(rt.state.marked_file(), "10.txt");
    // The list follows, as it has no room for all files.
    let diff = format!("commit-diff-{id}/scroll-scroll-area/scroll");
    rt.update(|_, tx| tx.scroll_to_instant(diff, 0.0, 20_000.0));
    draw(&mut rt);
    let marked = rt.state.marked_file().to_owned();
    assert!(&*marked > "30.txt", "{marked}");
    let list = rt.presented("commit-files").unwrap().0;
    let row = rt.presented(&format!("touched-{marked}")).unwrap().0;
    assert!(row[1] >= list[1] - 1.0 && row[1] + row[3] <= list[1] + list[3] + 1.0);

    // The last one can't get to the top, but a click marks it until the wheel turns.
    rt.update(|_, tx| tx.scroll_into_view_in("commit-files", "touched-59.txt"));
    draw(&mut rt);
    click(&mut rt, "touched-59.txt");
    draw(&mut rt);
    assert_eq!(rt.state.marked_file(), "59.txt");
    let (x, y) = rt.find("commit-details").unwrap();
    rt.pointer_move(x - 100.0, y + 60.0);
    rt.wheel_event(rune::WheelEvent::new(0.0, 900.0).at(x - 100.0, y + 60.0));
    draw(&mut rt);
    assert!(rt.state.marked_file() < "59.txt");
}

#[test]
fn git_answers_for_the_folder_that_is_open() {
    use kod_core::command::Command;
    let first = repository(&[("a.txt", "a\n")]);
    let second = repository(&[("b.txt", "b\n")]);
    fs::write(second.path().join("b.txt"), "changed\n").unwrap();
    let mut rt = open(&[first.path()]);
    wait(&mut rt, "git", |app| app.git.head == "work");
    // The answer comes when the other folder is open.
    rt.update(|app, tx| {
        app.run(Command::SwitchBranch, tx);
        app.run(Command::GitFetch, tx);
        app.open_folder(second.path().into());
    });
    wait(&mut rt, "git", |app| app.can_run(Command::Stash));
    std::thread::sleep(Duration::from_millis(100));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.picker.is_none() && !rt.state.is_git_running());

    // What is typed while a commit runs stays.
    rt.state.scm.message = rune::TextEdit::new("One");
    rt.update(|app, tx| app.commit(tx));
    rt.state.scm.message = rune::TextEdit::new("Two");
    wait(&mut rt, "the commit", |app| {
        !app.is_git_running() && !app.can_run(Command::Stash)
    });
    assert_eq!(rt.state.scm.message.text, "Two");
    assert_eq!(rt.state.notice, None);
}

#[test]
fn a_running_save_does_not_answer_a_question() {
    use kod_core::command::Command;
    let dir = tempfile::tempdir().unwrap();
    let paths = ["a.txt", "b.txt"].map(|name| dir.path().join(name));
    for path in &paths {
        fs::write(path, "old\n").unwrap();
    }
    let mut rt = open(&[&paths[0], &paths[1]]);
    wait(&mut rt, "the files", |app| app.docs.len() == 2);
    for doc in &mut rt.state.docs {
        doc.set_text("new\n", 0);
    }
    let id = rt.state.docs[0].id;
    rt.update(|app, tx| {
        app.save(id, tx);
        app.run(Command::CloseAllTabs, tx);
    });
    assert_eq!(rt.state.prompt, Some(Prompt::CloseTabs));
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(rt.state.docs.len(), 2);
    click(&mut rt, "prompt-cancel");
    let unsaved = &rt.state.docs[1].path.clone().unwrap();
    assert_eq!(fs::read_to_string(unsaved).unwrap(), "old\n");
}

#[test]
fn undoes_one_command_after_very_many() {
    let (_dir, _path, mut rt) = open_file(&"ab\n".repeat(400));
    rt.state.modes.set_style(kod_core::modal::Style::Vim);
    rt.settle_all();
    let id = rt.state.active.unwrap();
    // Each `cwx` is two steps for the text, and one command.
    for _ in 0..100 {
        type_text(&mut rt, "cwx");
        press(&mut rt, Key::Escape, Mods::NONE);
        type_text(&mut rt, "j0");
    }
    let before = rt.state.doc(id).unwrap().edit.text.clone();
    type_text(&mut rt, "x");
    type_text(&mut rt, "u");
    assert_eq!(rt.state.doc(id).unwrap().edit.text, before);
}

#[test]
fn two_windows_keep_their_breakpoints() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let paths = ["a.go", "b.go"].map(|name| dir.path().join(name));
    let mut windows = paths.each_ref().map(|path| {
        fs::write(path, "a\nb\n").unwrap();
        let mut app = App::new(vec![path.clone()], None);
        app.load_state(state.clone());
        app.trust.folders.push("/".into());
        let mut rt = start(app);
        wait(&mut rt, "the file", |app| app.active.is_some());
        rt
    });
    for rt in &mut windows {
        let id = rt.state.active.unwrap();
        rt.update(|app, _| app.toggle_breakpoint(id, 1));
    }
    let id = windows[0].state.active.unwrap();
    windows[0].update(|app, tx| app.save(id, tx));
    wait(&mut windows[0], "the save", |app| !app.docs[0].is_saving());
    let kept = fs::read_to_string(&state).unwrap();
    assert!(kept.contains("a.go") && kept.contains("b.go"), "{kept}");
}

fn window(config: &Path, paths: &[&Path]) -> Runtime<App> {
    let mut app = App::new(paths.iter().map(|path| path.to_path_buf()).collect(), None);
    app.load_state(config.join("state.json"));
    app.sessions.keep_in(config.join("sessions"));
    app.trust.folders.push("/".into());
    start(app)
}

/// Waits for the lock of a window that was closed. Programs that other tests start have it for a
/// moment too.
fn wait_for_end(config: &Path) {
    for _ in 0..500 {
        if !kod_core::session::others(&config.join("sessions")).running {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the window is still open");
}

/// How many unsaved texts are on disk.
fn kept_texts(config: &Path) -> usize {
    let files = fs::read_dir(config.join("sessions")).into_iter().flatten();
    let names = files.map(|file| file.unwrap().file_name());
    names
        .filter(|name| name.to_string_lossy().ends_with(".txt"))
        .count()
}

#[test]
fn unsaved_text_comes_back_after_a_crash() {
    use kod_core::command::Command;
    let (config, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let paths = ["a.txt", "b.txt"].map(|name| dir.path().join(name));
    for path in &paths {
        fs::write(path, "one\r\ntwo\r\n").unwrap();
    }
    let mut rt = window(config.path(), &[dir.path(), &paths[0], &paths[1]]);
    wait(&mut rt, "the files", |app| app.docs.len() == 2);
    let at = rt
        .state
        .docs
        .iter()
        .position(|doc| doc.path.as_ref() == Some(&paths[0]));
    let id = rt.state.docs[at.unwrap()].id;
    rt.update(|app, tx| app.select(id, tx));
    rt.frame(1.0 / 60.0);
    type_text(&mut rt, "new ");
    rt.update(|app, tx| app.run(Command::NewFile, tx));
    rt.frame(1.0 / 60.0);
    type_text(&mut rt, "note");
    wait(&mut rt, "the session", |_| kept_texts(config.path()) == 2);
    std::thread::sleep(Duration::from_millis(100));
    // As in a crash, nothing asks or saves.
    drop(rt);
    wait_for_end(config.path());
    fs::write(&paths[0], "from elsewhere\n").unwrap();

    let mut rt = window(config.path(), &[]);
    wait(&mut rt, "the tabs", |app| app.docs.len() == 3);
    assert_eq!(rt.state.root.as_deref(), Some(dir.path()));
    let doc = |app: &App, path: Option<&std::path::PathBuf>| {
        let mut docs = app.docs.iter();
        docs.position(|doc| doc.path.as_ref() == path).unwrap()
    };
    let changed = doc(&rt.state, Some(&paths[0]));
    assert_eq!(rt.state.docs[changed].edit.text, "new one\ntwo\n");
    assert!(rt.state.docs[changed].format.crlf && rt.state.docs[changed].dirty);
    assert!(!rt.state.docs[doc(&rt.state, Some(&paths[1]))].dirty);
    let new = &rt.state.docs[doc(&rt.state, None)];
    assert_eq!((new.edit.text.as_str(), new.edit.focus), ("note", 4));
    assert_eq!(rt.state.active, Some(new.id));

    // The file has changed since, so saving asks.
    let id = rt.state.docs[changed].id;
    rt.update(|app, tx| app.save(id, tx));
    wait(&mut rt, "the question", |app| app.prompt.is_some());
    assert_eq!(rt.state.prompt, Some(Prompt::Overwrite(id)));
    click(&mut rt, "prompt-accept");
    wait(&mut rt, "the save", |app| !app.docs[changed].dirty);
    assert_eq!(fs::read_to_string(&paths[0]).unwrap(), "new one\r\ntwo\r\n");
}

#[test]
fn closing_a_window_keeps_its_tabs_but_not_what_was_discarded() {
    let (config, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let path = dir.path().join("a.txt");
    fs::write(&path, "line\n".repeat(300)).unwrap();
    let mut rt = window(config.path(), &[dir.path(), &path]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    rt.update(|app, tx| app.go_to_line(200, 2, tx));
    rt.settle_all();
    type_text(&mut rt, "x");
    wait(&mut rt, "the session", |_| kept_texts(config.path()) == 1);
    let scroll = rt.state.docs[0].layout.scroll_offset();
    assert!(scroll[1] > 100.0);
    assert_eq!(rt.request_close(), rune::CloseResponse::Defer);
    rt.frame(0.0);
    click(&mut rt, "prompt-discard");
    drop(rt);
    wait_for_end(config.path());
    assert_eq!(kept_texts(config.path()), 0);

    let mut rt = window(config.path(), &[]);
    wait(&mut rt, "the tab", |app| app.active.is_some());
    rt.settle_all();
    let doc = &rt.state.docs[0];
    assert!(!doc.dirty);
    assert_eq!(doc.edit.line_of_byte(doc.edit.focus), 200);
    assert_eq!(doc.layout.scroll_offset(), scroll);
    // A second window starts with nothing, and doesn't take the tabs.
    std::thread::sleep(Duration::from_millis(1200));
    rt.frame(1.0 / 60.0);
    let second = window(config.path(), &[]);
    assert!(second.state.root.is_none() && second.state.docs.is_empty());
}

#[test]
fn opens_a_folder_from_before() {
    use kod_core::command::Command;
    let config = tempfile::tempdir().unwrap();
    let folders = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let mut rt = window(config.path(), &[folders[0].path()]);
    rt.update(|app, _| app.enter_folder(folders[1].path().into()));
    rt.update(|app, tx| app.run(Command::OpenRecent, tx));
    rt.frame(1.0 / 60.0);
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.root.as_deref(), Some(folders[0].path()));
}

#[test]
fn knows_where_the_text_is_drawn() {
    use rune_kit::code_editor::{CodeLayoutOptions, CodeLayoutSnapshot};
    let content = "\tif a -> b {\n  x\t\ty\tğü 😀 z != 1\r\n日本\t語 end\n\n";
    let (_dir, _path, mut rt) = open_file(content);
    rt.settle_all();
    let doc = &rt.state.docs[0];
    let style = rt.state.config.style;
    let text = doc.edit.text.clone();
    let drawn = CodeLayoutSnapshot::build(&text, &[], CodeLayoutOptions::new(style));
    for (byte, _) in text.char_indices().filter(|(_, char)| *char != '\r') {
        let [x, y] = doc.position(byte, style).unwrap();
        let [left, top] = drawn.position_for_byte(byte);
        let off = [left - x, top - y];
        assert!(
            off.iter().all(|off| off.abs() < 0.5),
            "{byte} {:?}: {off:?}",
            &text[byte..]
        );
    }
}

#[cfg(unix)]
#[test]
fn a_server_follows_small_changes() {
    let (_dir, _path, mut rt) = open_with_server("ğ😀 bad\nbad\nend\n");
    // Each one waits for what the server says, so that all of them have to be right.
    for (at, insert) in [(6, "bad "), (0, "😀\n"), (3, "x\nbad")] {
        let edit = &mut rt.state.docs[0].edit;
        edit.set_caret(edit.text.floor_char_boundary(at));
        edit.insert(insert);
        rt.state.docs[0].changed();
        rt.state.docs[0].marks.clear();
        let text = rt.state.docs[0].edit.text.clone();
        let wanted: Vec<_> = text
            .match_indices("bad")
            .map(|(at, _)| at..at + 3)
            .collect();
        wait(&mut rt, "the problems", |app| {
            let marks = app.docs[0].marks.iter().map(|mark| mark.range.clone());
            marks.collect::<Vec<_>>() == wanted
        });
    }
}

#[cfg(unix)]
#[test]
fn servers_color_words_and_mark_the_same_name() {
    let (_dir, _path, mut rt) = open_with_server("Bad one\nbad one\n");
    let colors = |app: &App| {
        let colors = app.docs[0].words.colors().iter();
        colors.map(|(range, _)| range.clone()).collect::<Vec<_>>()
    };
    wait(&mut rt, "the colors", |app| {
        colors(app).first() == Some(&(0..3))
    });
    type_text(&mut rt, "  ");
    // The color has moved before the server answers, and is the same after it.
    assert_eq!(colors(&rt.state).first(), Some(&(2..5)));
    rt.state.docs[0].edit.set_caret(7);
    wait(&mut rt, "the places", |app| {
        app.docs[0].words.places(&app.docs[0].edit) == [6..9, 14..17]
    });
    rt.state.docs[0].edit.set_caret(4);
    assert!(
        rt.state.docs[0]
            .words
            .places(&rt.state.docs[0].edit)
            .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn goes_to_symbols() {
    use kod_core::command::Command;
    let (dir, _path, mut rt) = open_with_server("\nbad\n");
    fs::write(dir.path().join("other.fake"), "x").unwrap();
    rt.state.docs[0].edit.set_caret(3);
    rt.update(|app, tx| app.run(Command::GoToSymbol, tx));
    let choices = |app: &App| app.picker.as_ref().map_or(0, |picker| picker.choices.len());
    wait(&mut rt, "the symbols", |app| choices(app) == 1);
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(selected(&rt), (0, 0));

    rt.update(|app, tx| app.run(Command::GoToFolderSymbol, tx));
    rt.settle_all();
    type_text(&mut rt, "Some");
    wait(&mut rt, "the symbol", |app| choices(app) == 1);
    press(&mut rt, Key::Enter, Mods::NONE);
    wait(&mut rt, "the file", |app| app.docs.len() == 2);
    assert!(
        rt.state
            .active_doc()
            .unwrap()
            .path
            .as_ref()
            .unwrap()
            .ends_with("other.fake")
    );
}

#[cfg(unix)]
#[test]
fn formats_with_a_program_and_formats_a_part() {
    use kod_core::command::Command;
    let (dir, path, mut rt) = open_with_server("a  bad\nB\nc  d\n");
    rt.state.docs[0].edit.set_selection(10, 14);
    rt.update(|app, tx| app.run(Command::FormatSelection, tx));
    wait(&mut rt, "the part", |app| {
        app.docs[0].edit.text == "a  bad\nB\nc d\n"
    });
    rt.state.docs[0].edit.set_caret(9);
    let mut tool = |command: &str, args: &[&str]| {
        let args = args.iter().map(|arg| arg.to_string()).collect();
        let language = rt.state.docs[0].language.as_mut().unwrap();
        let formatter = kod_lang::Tool {
            command: command.into(),
            args,
            settings: Default::default(),
        };
        // Servers go by the rest of the language.
        language.formatter = Some(formatter);
        rt.update(|app, tx| app.run(Command::Format, tx));
    };
    tool("tr", &["a-z", "A-Z"]);
    wait(&mut rt, "the program", |app| {
        app.docs[0].edit.text == "A  BAD\nB\nC D\n"
    });
    // The line that did not change keeps the caret.
    assert_eq!(rt.state.docs[0].edit.focus, 9);
    let mut tool = |command: &str| {
        let language = rt.state.docs[0].language.as_mut().unwrap();
        language.formatter.as_mut().unwrap().command = command.into();
        rt.update(|app, tx| app.run(Command::Format, tx));
    };
    tool("false");
    wait(&mut rt, "the notice", |app| app.notice.is_some());
    rt.state.notice = None;
    let language = rt.state.docs[0].language.as_mut().unwrap();
    language.formatter.as_mut().unwrap().command = "kod-no-such-formatter".into();
    // Then a server does it.
    rt.state.config.settings.format_on_save = true;
    let id = rt.state.docs[0].id;
    rt.update(|app, tx| app.save(id, tx));
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "A BAD\nB\nC D\n");
    drop(dir);
}

#[test]
#[ignore = "needs gopls and rust-analyzer"]
fn works_with_real_servers() {
    use kod_core::command::Command;
    let go = "package main\n\nimport \"fmt\"\n\ntype Thing struct{ Name string }\n\nfunc main() {\n\tthing := Thing{\"ğ😀\"}\n\tfmt.Println(thing.Name)\n}\n";
    let rust = "struct Thing {\n    name: String,\n}\n\nfn main() {\n    let thing = Thing { name: \"ğ😀\".into() };\n    println!(\"{}\", thing.name);\n}\n";
    for (project, name, text, bad) in [
        (
            "module example.com/a\n\ngo 1.21\n",
            "main.go",
            go,
            "undefinedName()",
        ),
        (
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            "src/main.rs",
            rust,
            "let = 1;",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = if name.ends_with("go") {
            "go.mod"
        } else {
            "Cargo.toml"
        };
        fs::write(dir.path().join(file), project).unwrap();
        fs::write(&path, text).unwrap();
        let mut rt = open(&[dir.path(), &path]);
        wait(&mut rt, "the colors", |app| {
            app.docs
                .first()
                .is_some_and(|doc| !doc.words.colors().is_empty())
        });
        let word = |app: &App, at: usize| {
            app.docs[0]
                .words
                .colors()
                .iter()
                .any(|(range, _)| range.start == at)
        };
        let at = text.find("Thing").unwrap();
        wait(&mut rt, "the type", |app| word(app, at));
        rt.state.docs[0].edit.set_caret(at + 2);
        wait(&mut rt, "the same names", |app| {
            app.docs[0].words.places(&app.docs[0].edit).len() == 2
        });

        // The server only gets this change, and has to find it where it is.
        let end = text.rfind('}').unwrap();
        rt.state.docs[0].edit.set_caret(end);
        type_text(&mut rt, bad);
        rt.state.docs[0].edit.insert("\n");
        rt.state.docs[0].changed();
        wait(&mut rt, "the mistake", |app| {
            app.docs[0].marks.iter().any(|mark| mark.range.start >= end)
        });

        rt.update(|app, tx| app.run(Command::GoToFolderSymbol, tx));
        rt.settle_all();
        type_text(&mut rt, "Thing");
        wait(&mut rt, "the symbol", |app| {
            app.picker
                .as_ref()
                .is_some_and(|picker| !picker.choices.is_empty())
        });
        eprintln!("{name} works");
    }
}

const NESTED: &str =
    "fn a() {\n    if x {\n        y();\n    }\n    z();\n}\n\nfn b() {\n    c();\n}\n";

#[test]
fn folds_blocks_and_opens_them_for_the_caret() {
    use kod_core::command::Command;
    let (_dir, path, mut rt) = open_file(NESTED);
    rt.settle_all();
    let style = rt.state.config.style;
    let count = |rt: &Runtime<App>| rt.state.docs[0].rows(style).count();
    assert_eq!(count(&rt), 11);
    click(&mut rt, "fold-0");
    assert_eq!(count(&rt), 7);
    rt.settle_all();
    assert!(rt.find("folded-0").is_some());
    let row = |rt: &Runtime<App>, at| rt.state.docs[0].position(at, style).unwrap()[1];
    let closing = NESTED.find("}\n\n").unwrap();
    assert_eq!(row(&rt, closing), style.line_height);

    // The keys go around what is folded, and typing before it leaves it folded.
    rt.update(|app, tx| app.show_bytes(app.docs[0].id, 0..0, tx));
    rt.settle_all();
    press(&mut rt, Key::End, Mods::NONE);
    rt.settle_all();
    assert_eq!((selected(&rt), count(&rt)), ((8, 8), 7));
    type_text(&mut rt, " //");
    press(&mut rt, Key::Down, Mods::NONE);
    rt.settle_all();
    assert_eq!(selected(&rt).0, closing + 3 + 1);
    assert_eq!(count(&rt), 7);
    assert!(
        rt.state.docs[0]
            .edit
            .text
            .starts_with("fn a() { //\n    if x")
    );

    // Lines above it move it.
    rt.update(|app, tx| app.show_bytes(app.docs[0].id, 0..0, tx));
    press(&mut rt, Key::Enter, Mods::NONE);
    rt.settle_all();
    assert_eq!(rt.state.docs[0].folds.lines(), [1]);

    // Going to a line in it opens it.
    rt.update(|app, tx| app.go_to_line(3, 0, tx));
    assert_eq!(count(&rt), 12);
    rt.update(|app, tx| app.run(Command::Fold, tx));
    assert_eq!(rt.state.docs[0].folds.lines(), [2]);
    rt.update(|app, tx| app.run(Command::FoldAll, tx));
    assert_eq!(rt.state.docs[0].folds.lines(), [1, 2, 8]);
    rt.update(|app, tx| app.run(Command::UnfoldAll, tx));
    assert_eq!(count(&rt), 12);
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    let written = fs::read_to_string(path).unwrap();
    assert!(
        written.contains("        y();\n    }\n    z();\n"),
        "{written}"
    );
}

#[test]
fn deleting_next_to_a_fold_opens_it_first() {
    let (_dir, _path, mut rt) = open_file(NESTED);
    rt.settle_all();
    let closing = NESTED.find("}\n\n").unwrap();
    let word = if cfg!(target_os = "macos") {
        Mods::ALT
    } else {
        Mods::CTRL
    };
    for (at, key, mods) in [
        (8, Key::Delete, Mods::NONE),
        (7, Key::Delete, word),
        (closing, Key::Backspace, Mods::NONE),
        (closing + 1, Key::Backspace, word),
    ] {
        rt.update(|app, _| {
            app.docs[0].set_text(NESTED, at);
            app.docs[0].set_folds(vec![0]);
        });
        rt.settle_all();
        press(&mut rt, key.clone(), mods);
        rt.settle_all();
        let doc = &rt.state.docs[0];
        assert_eq!(
            (doc.edit.text.as_str(), doc.folds.lines()),
            (NESTED, &[][..])
        );
        // Now the key does what it says.
        press(&mut rt, key, mods);
        let text = &rt.state.docs[0].edit.text;
        assert!(text.len() < NESTED.len(), "{at}");
        assert!(text.contains("y();") && text.contains("z();"), "{text}");
    }
    // Next to other characters, nothing opens.
    rt.update(|app, _| {
        app.docs[0].set_text(NESTED, 3);
        app.docs[0].set_folds(vec![0]);
    });
    rt.settle_all();
    press(&mut rt, Key::Delete, Mods::NONE);
    rt.settle_all();
    assert_eq!(rt.state.docs[0].folds.lines(), [0]);
    assert_eq!(rt.state.docs[0].edit.text, NESTED.replacen('a', "", 1));
}

#[test]
fn vim_goes_over_folds() {
    let (_dir, _path, mut rt) = open_file(NESTED);
    rt.state.modes.set_style(kod_core::modal::Style::Vim);
    rt.settle_all();
    type_text(&mut rt, "zcj");
    rt.settle_all();
    assert_eq!(selected(&rt).0, NESTED.find("}\n\n").unwrap());
    type_text(&mut rt, "k");
    rt.settle_all();
    assert_eq!(
        (selected(&rt).0, rt.state.docs[0].folds.lines()),
        (0, &[0][..])
    );
    type_text(&mut rt, "zo");
    assert!(rt.state.docs[0].folds.lines().is_empty());
}

#[test]
fn knows_where_wrapped_text_is_drawn() {
    use rune_kit::code_editor::{CodeLayoutOptions, CodeLayoutSnapshot};
    let words = "some words and ğü 😀 more\tof them, 日本語 ".repeat(20);
    let content = format!(
        "fn a() {{\n\t{words}\n    b;\n}}\n{}\nend\n",
        // More than the window has room for, as the text is never lower than that.
        "x".repeat(4000)
    );
    let (_dir, _path, mut rt) = open_file(&content);
    // The width is known after the first time it is drawn.
    let draw = |rt: &mut Runtime<App>| {
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
    };
    rt.update(|app, _| app.config.settings.wrap_lines = true);
    draw(&mut rt);
    for folds in [vec![], vec![0]] {
        rt.update(|app, _| app.docs[0].set_folds(folds));
        draw(&mut rt);
        let style = rt.state.config.style;
        let doc = &rt.state.docs[0];
        let [_, _, width, height] = doc.text_rect().unwrap();
        let mut options = CodeLayoutOptions::new(style);
        options.wrap_width = Some(width);
        options.wrap_anywhere = true;
        let ranges = doc.folds_near(0..99);
        let drawn = CodeLayoutSnapshot::build(&content, &ranges, options);
        let rows = doc.rows(style);
        assert_eq!(rows.count(), drawn.visual_row_count());
        let shown = doc.line_count() - doc.hidden_lines().iter().map(|l| l.len()).sum::<usize>();
        assert!(rows.count() > shown);
        // This is what the window has drawn.
        let all = rows.count() as f32 * style.line_height;
        assert!(
            (all - height).abs() < 1.0,
            "{all} {height} {width} {}",
            drawn.total_height()
        );
        let [left, top, ..] = doc.text_rect().unwrap();
        for row in drawn.visual_rows() {
            let line = doc.line_at(row.byte_start);
            assert_eq!(rows.line_at(row.visual_row), (line, row.sub_row));
            for (at, _) in content[row.byte_start..row.byte_end].char_indices() {
                let byte = row.byte_start + at;
                let [x, y] = doc.position(byte, style).unwrap();
                let [own_x, _] = drawn.position_for_byte(byte);
                let off = [x - own_x, y - row.y];
                assert!(off.iter().all(|off| off.abs() < 0.6), "{byte}: {off:?}");
                let place = [left + x + 1.0, top + y + 4.0];
                assert_eq!(doc.byte_at(place, style), Some((byte, true)));
            }
        }
    }
}

#[test]
fn what_is_folded_and_wrapped_is_kept() {
    let (config, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let path = dir.path().join("a.rs");
    fs::write(&path, NESTED).unwrap();
    let mut rt = window(config.path(), &[dir.path(), &path]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    rt.state.load_settings(config.path().into());
    press(
        &mut rt,
        Key::Text("z".into()),
        if cfg!(target_os = "macos") {
            Mods::CMD | Mods::ALT
        } else {
            Mods::ALT
        },
    );
    assert!(rt.state.config.settings.wrap_lines);
    rt.update(|app, _| app.toggle_fold(app.docs[0].id, 0));
    rt.settle_all();
    assert_eq!(rt.request_close(), rune::CloseResponse::Close);
    drop(rt);
    wait_for_end(config.path());
    // Without the lines that were folded, nothing is.
    for (text, folds) in [(NESTED, &[0][..]), ("a\n", &[])] {
        fs::write(&path, text).unwrap();
        let mut rt = window(config.path(), &[]);
        wait(&mut rt, "the tab", |app| app.active.is_some());
        rt.settle_all();
        assert_eq!(rt.state.docs[0].folds.lines(), folds);
        assert_eq!(rt.request_close(), rune::CloseResponse::Close);
        drop(rt);
        wait_for_end(config.path());
    }
}

#[test]
fn changes_shortcuts_in_the_settings() {
    use kod_core::command::Command;
    let dir = tempfile::tempdir().unwrap();
    let (_dir, _path, mut rt) = open_file("a\n");
    rt.state.load_settings(dir.path().into());
    let file = dir.path().join("shortcuts.toml");
    let run = |rt: &mut Runtime<App>, command| {
        rt.update(|app, tx| app.run(command, tx));
        rt.settle_all();
    };
    let find = |rt: &mut Runtime<App>, id: &str| {
        run(rt, Command::OpenShortcuts);
        click(rt, "settings-query");
        rt.key(KeyEvent {
            key: Key::Command('a'),
            mods: Mods::CMD,
        });
        type_text(rt, id);
        rt.settle_all();
        click(rt, &format!("shortcut-{id}"));
    };
    // Letters alone don't end the recording, and the shortcut of another command moves.
    find(&mut rt, "file.new");
    press(&mut rt, Key::Text("q".into()), Mods::NONE);
    assert_eq!(rt.state.settings_page.recording, Some(Command::NewFile));
    press(&mut rt, Key::Command('s'), Mods::CMD);
    assert_eq!(rt.state.settings_page.recording, None);
    assert!(
        rt.state
            .notice
            .take()
            .is_some_and(|notice| notice.contains("Save"))
    );
    let text = fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("\"file.new\" = \"mod+s\"") && text.starts_with("# "),
        "{text}"
    );
    let count = rt.state.docs.len();
    command(&mut rt, 's');
    assert_eq!(rt.state.docs.len(), count + 1);
    command(&mut rt, 'n');
    assert_eq!(rt.state.docs.len(), count + 1);

    // Taking it away again leaves the other command its own shortcut.
    find(&mut rt, "file.new");
    press(&mut rt, Key::Function(7), Mods::SHIFT);
    assert_eq!(
        crate::keys::label(Command::NewFile),
        rune::Keybind::new("shift+f7").label()
    );
    assert_ne!(crate::keys::label(Command::Save), "");
    find(&mut rt, "file.new");
    press(&mut rt, Key::Backspace, Mods::NONE);
    assert_eq!(crate::keys::label(Command::NewFile), "");
    rt.settle_all();
    click(&mut rt, "reset-shortcut-file.new");
    assert_eq!(
        crate::keys::label(Command::NewFile),
        rune::Keybind::new("mod+n").label()
    );
    assert!(!fs::read_to_string(&file).unwrap().contains("file.new"));
    find(&mut rt, "file.new");
    press(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.notice, None);

    // Two shortcuts that the user has given stay apart.
    fs::write(&file, "\"file.new\" = [\"f7\", \"alt+n\"]\n").unwrap();
    rt.state.reload_shortcuts();
    find(&mut rt, "file.save");
    press(&mut rt, Key::Function(7), Mods::NONE);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"file.new\" = [\"alt+n\"]"), "{text}");
    assert!(text.contains("\"file.save\" = \"f7\""), "{text}");

    // Saving the file applies it.
    rt.update(|app, tx| app.open_shortcuts_file(tx));
    wait(&mut rt, "the file", |app| {
        app.active_doc()
            .is_some_and(|doc| doc.name() == "shortcuts.toml")
    });
    let id = rt.state.active.unwrap();
    rt.update(|app, tx| {
        app.docs
            .iter_mut()
            .find(|doc| doc.id == id)
            .unwrap()
            .set_text("\"file.new\" = \"f6\"\n", 0);
        app.save(id, tx);
    });
    wait(&mut rt, "the save", |app| {
        crate::keys::label(Command::NewFile) == "F6" && !app.doc(id).unwrap().dirty
    });
}

/// Opens files in one folder.
fn open_files(texts: &[&str]) -> (tempfile::TempDir, Runtime<App>) {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        paths.push(dir.path().join(format!("{index}.txt")));
        fs::write(&paths[index], text).unwrap();
    }
    let all: Vec<_> = paths.iter().map(|path| path.as_path()).collect();
    let mut rt = open(&all);
    wait(&mut rt, "the files", |app| app.docs.len() == texts.len());
    // They are read at the same time, so any of them can be first.
    rt.state.docs.sort_by_key(|doc| doc.name());
    rt.settle_all();
    (dir, rt)
}

fn run(rt: &mut Runtime<App>, command: kod_core::command::Command) {
    rt.update(|app, tx| app.run(command, tx));
    // The first frames find out how large things are.
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    rt.settle_all();
}

/// The names of the tabs on both sides.
fn tabs(app: &App) -> [Vec<String>; 2] {
    [0, 1].map(|pane| app.tabs_in(pane).map(|doc| doc.name()).collect())
}

#[test]
fn both_sides_edit_the_same_text() {
    use kod_core::command::Command;
    let (_dir, path, mut rt) = open_file("one\ntwo\nthree\n");
    run(&mut rt, Command::SplitRight);
    assert!(rt.find("panes-resize-1").is_some() && rt.find("tabs-2").is_some());
    let caret = |rt: &Runtime<App>, pane| rt.state.shown_in(pane).unwrap().edit.focus;
    let text = |rt: &Runtime<App>, pane| rt.state.shown_in(pane).unwrap().edit.text.clone();
    // The right side has the focus. The caret of the left one stays at its text.
    rt.update(|app, tx| app.show_bytes(app.docs[0].id, 4..4, tx));
    rt.settle_all();
    run(&mut rt, Command::GoToPane1);
    rt.update(|app, tx| app.show_bytes(app.docs[0].id, 8..8, tx));
    rt.settle_all();
    assert_eq!((caret(&rt, 0), caret(&rt, 1)), (8, 4));
    run(&mut rt, Command::GoToPane2);
    type_text(&mut rt, "xy");
    rt.settle_all();
    for pane in [0, 1] {
        assert_eq!(text(&rt, pane), "one\nxytwo\nthree\n");
    }
    assert_eq!((caret(&rt, 0), caret(&rt, 1)), (10, 6));

    // Undo is shared, also from the other side.
    run(&mut rt, Command::GoToPane1);
    type_text(&mut rt, "z");
    rt.settle_all();
    assert_eq!(text(&rt, 1), "one\nxytwo\nzthree\n");
    command(&mut rt, 'z');
    command(&mut rt, 'z');
    rt.settle_all();
    assert_eq!(
        (text(&rt, 0), text(&rt, 1)),
        (text(&rt, 1), "one\ntwo\nthree\n".into())
    );

    // A click goes to a side, and typing follows it.
    let view = rt.state.shown_in(1).unwrap().view;
    let [x, y, ..] = rt.state.by_view(view).unwrap().text_rect().unwrap();
    rt.pointer_down(x + 2.0, y + 4.0);
    rt.pointer_up(x + 2.0, y + 4.0);
    let draw = |rt: &mut Runtime<App>| {
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
    };
    draw(&mut rt);
    let focused =
        |rt: &Runtime<App>| [0, 1].map(|pane| rt.state.shown_in(pane).unwrap().edit.focused);
    assert_eq!((rt.state.panes.active, caret(&rt, 1)), (1, 0));
    assert_eq!(focused(&rt), [false, true]);
    run(&mut rt, Command::Find);
    assert_eq!(focused(&rt), [false, false]);
    press(&mut rt, Key::Escape, Mods::NONE);
    draw(&mut rt);
    assert_eq!(focused(&rt), [false, true]);
    type_text(&mut rt, "!");
    rt.settle_all();
    assert_eq!(text(&rt, 0), "!one\ntwo\nthree\n");

    // Closing one of the tabs doesn't ask, as the text is still there.
    command(&mut rt, 'w');
    rt.settle_all();
    assert_eq!(rt.state.prompt, None);
    assert!(!rt.state.is_split() && rt.state.docs[0].dirty);
    type_text(&mut rt, "?");
    command(&mut rt, 's');
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    assert!(fs::read_to_string(&path).unwrap().contains('?'));
    command(&mut rt, 'w');
    assert!(rt.state.docs.is_empty());
}

#[test]
fn folds_and_places_are_apart() {
    use kod_core::command::Command;
    let content = format!("{NESTED}{}", "line\n".repeat(300));
    let (_dir, _path, mut rt) = open_file(&content);
    run(&mut rt, Command::SplitRight);
    let (left, right) = (0, 1);
    let view = |rt: &Runtime<App>, pane| rt.state.shown_in(pane).unwrap().view;
    let own = view(&rt, right);
    click(&mut rt, "fold-0");
    let folds = |rt: &Runtime<App>, pane| rt.state.shown_in(pane).unwrap().folds.lines().len();
    assert_eq!(folds(&rt, left) + folds(&rt, right), 1);
    let scroll =
        |rt: &Runtime<App>, pane: usize| rt.state.shown_in(pane).unwrap().layout.scroll_offset()[1];
    rt.update(|_, tx| tx.scroll_to_instant(crate::app::scroll_key(own), 0.0, 700.0));
    let draw = |rt: &mut Runtime<App>| {
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
    };
    draw(&mut rt);
    assert_eq!((scroll(&rt, left), scroll(&rt, right)), (0.0, 700.0));
    // Changing sides moves nothing.
    for command in [Command::GoToPane1, Command::GoToPane2, Command::GoToPane1] {
        run(&mut rt, command);
        draw(&mut rt);
        assert_eq!((scroll(&rt, left), scroll(&rt, right)), (0.0, 700.0));
        assert_eq!(view(&rt, right), own);
        assert_eq!(folds(&rt, left) + folds(&rt, right), 1);
    }
}

#[test]
fn a_moved_tab_keeps_the_focus() {
    use kod_core::command::Command;
    // Files are read at the same time, so they can come in any order.
    for order in [[0, 1, 2], [0, 2, 1], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let dir = tempfile::tempdir().unwrap();
        let mut rt = open(&[]);
        for (count, index) in order.into_iter().enumerate() {
            let path = dir.path().join(format!("{index}.txt"));
            fs::write(&path, "a").unwrap();
            rt.update(|app, _| app.open_file(path, None));
            wait(&mut rt, "the file", |app| app.docs.len() > count);
        }
        rt.update(|app, tx| {
            let id = app.docs.iter().find(|doc| doc.name() == "1.txt");
            app.select(id.unwrap().id, tx);
        });
        rt.settle_all();
        run(&mut rt, Command::MoveTab);
        assert_eq!(rt.state.panes.active, 1, "{order:?}");
        type_text(&mut rt, "x");
        let doc = rt.state.active_doc().unwrap();
        assert_eq!((doc.name(), &*doc.edit.text), ("1.txt".into(), "xa"));
    }
}

#[test]
fn tabs_have_a_side() {
    use kod_core::command::Command;
    let (_dir, mut rt) = open_files(&["a", "b", "c"]);
    let select = |rt: &mut Runtime<App>, name: &str| {
        rt.update(|app, tx| {
            let id = app.docs.iter().find(|doc| doc.name() == name).unwrap().id;
            app.select(id, tx);
        });
        rt.settle_all();
    };
    let sorted = |rt: &Runtime<App>| {
        tabs(&rt.state).map(|mut names| {
            names.sort();
            names.join(" ")
        })
    };
    select(&mut rt, "1.txt");
    run(&mut rt, Command::MoveTab);
    assert_eq!(sorted(&rt), ["0.txt 2.txt", "1.txt"]);
    assert_eq!(rt.state.panes.active, 1);
    // Going through the tabs stays on the side.
    run(&mut rt, Command::NextTab);
    assert_eq!(rt.state.active_doc().unwrap().name(), "1.txt");
    select(&mut rt, "0.txt");
    assert_eq!(rt.state.panes.active, 0);
    run(&mut rt, Command::NextTab);
    assert_eq!(rt.state.active_doc().unwrap().name(), "2.txt");
    // Closing all tabs of the left side leaves the right one as the only one.
    run(&mut rt, Command::CloseAllTabs);
    assert_eq!(all_tabs(&rt.state), ["1.txt"]);
    assert!(!rt.state.is_split());
    assert_eq!(rt.state.active_doc().unwrap().name(), "1.txt");
    type_text(&mut rt, "x");
    assert_eq!(rt.state.docs[0].edit.text, "xb");

    run(&mut rt, Command::SplitRight);
    run(&mut rt, Command::JoinPanes);
    assert!(!rt.state.is_split());
    type_text(&mut rt, "y");
    assert_eq!(rt.state.docs[0].edit.text, "xyb");
}

#[test]
fn both_sides_come_back() {
    use kod_core::command::Command;
    let (config, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let paths = ["a.txt", "b.txt", "c.txt"].map(|name| dir.path().join(name));
    for path in &paths {
        fs::write(path, "one\ntwo\n").unwrap();
    }
    let mut rt = window(
        config.path(),
        &[dir.path(), &paths[0], &paths[1], &paths[2]],
    );
    wait(&mut rt, "the files", |app| app.docs.len() == 3);
    let select = |rt: &mut Runtime<App>, name: &str| {
        rt.update(|app, tx| {
            let id = app.docs.iter().find(|doc| doc.name() == name).unwrap().id;
            app.select(id, tx);
        });
        rt.settle_all();
    };
    select(&mut rt, "b.txt");
    run(&mut rt, Command::MoveTab);
    select(&mut rt, "a.txt");
    let id = rt.state.active.unwrap();
    rt.update(|app, _| {
        let view = app.take_id();
        app.docs
            .iter_mut()
            .find(|doc| doc.id == id)
            .unwrap()
            .add_twin(view, 1);
        app.activate_pane(1);
    });
    let view = rt.state.doc(id).unwrap().view_in(1).unwrap().view;
    rt.update(|app, tx| {
        app.activate_view(view);
        app.show_bytes(id, 5..5, tx);
    });
    rt.settle_all();
    // The right side has a.txt too, but shows another tab.
    select(&mut rt, "b.txt");
    let before = tabs(&rt.state);
    assert_eq!(rt.request_close(), rune::CloseResponse::Close);
    drop(rt);
    wait_for_end(config.path());

    let mut rt = window(config.path(), &[]);
    wait(&mut rt, "the tabs", |app| app.docs.len() == 3);
    rt.settle_all();
    assert_eq!(tabs(&rt.state), before);
    assert_eq!(rt.state.panes.active, 1);
    let shown = [0, 1].map(|pane| {
        let doc = rt.state.shown_in(pane).unwrap();
        (doc.name(), doc.edit.focus)
    });
    assert_eq!(shown, [("a.txt".into(), 0), ("b.txt".into(), 0)]);
    select(&mut rt, "a.txt");
    let doc = rt.state.shown_in(1).unwrap();
    assert_eq!((doc.name(), doc.edit.focus), ("a.txt".into(), 5));
}

#[cfg(unix)]
#[test]
fn servers_know_a_text_on_both_sides_once() {
    use kod_core::command::Command;
    let (_dir, _path, mut rt) = open_with_server("Bad one\nbad two\n");
    run(&mut rt, Command::SplitRight);
    let marks = |app: &App, pane| {
        let marks = app.shown_in(pane).unwrap().marks.iter();
        marks.map(|mark| mark.range.clone()).collect::<Vec<_>>()
    };
    type_text(&mut rt, "bad ");
    let wanted = [0..3, 12..15];
    wait(&mut rt, "the problems", |app| {
        [0, 1].iter().all(|pane| marks(app, *pane) == wanted)
    });
    wait(&mut rt, "the colors", |app| {
        [0, 1].iter().all(|pane| {
            let words = &app.shown_in(*pane).unwrap().words;
            words
                .colors()
                .first()
                .is_some_and(|(range, _)| *range == (4..7))
        })
    });
}

#[test]
fn both_sides_stay_the_same_whatever_happens() {
    use kod_core::command::Command::*;
    let content = format!("{NESTED}{}\n{NESTED}", "long words ".repeat(60));
    let (_dir, path, mut rt) = open_file(&content);
    rt.update(|app, _| app.config.settings.wrap_lines = true);
    run(&mut rt, SplitRight);
    let commands = [
        GoToPane1,
        GoToPane2,
        Undo,
        Redo,
        FoldAll,
        UnfoldAll,
        ToggleFold,
        DeleteLine,
        MoveLineDown,
        CopyLineUp,
        SelectNext,
        AddCaretBelow,
        Undo,
        GoToPane1,
        GoToPane2,
    ];
    // The same numbers each time.
    let mut seed = 7_u64;
    let mut next = |most: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % most
    };
    for step in 0..400 {
        match next(4) {
            0 => {
                let at = next(rt.state.docs[0].edit.text.len() + 1);
                rt.update(|app, tx| app.show_bytes(app.docs[0].id, at..at, tx));
            }
            1 => type_text(&mut rt, ["x", "ğ", "}", "\t"][next(4)]),
            2 => press(
                &mut rt,
                [Key::Enter, Key::Backspace, Key::Down][next(3)].clone(),
                Mods::NONE,
            ),
            _ => rt.update(|app, tx| app.run(commands[next(commands.len())], tx)),
        }
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let [left, right] = [0, 1].map(|pane| rt.state.shown_in(pane).unwrap());
        assert_eq!(left.edit.text, right.edit.text, "step {step}");
        for doc in [left, right] {
            let text = &doc.edit.text;
            for caret in doc.edit.carets() {
                assert!(text.is_char_boundary(caret.anchor) && text.is_char_boundary(caret.focus));
            }
        }
        assert!(!(left.edit.focused && right.edit.focused), "step {step}");
    }
    // What another program writes comes to both.
    let id = rt.state.docs[0].id;
    rt.update(|app, tx| app.save(id, tx));
    wait(&mut rt, "the save", |app| !app.docs[0].dirty);
    fs::write(&path, "new\n").unwrap();
    rt.update(|app, _| app.reload(id));
    wait(&mut rt, "the text", |app| {
        [0, 1]
            .iter()
            .all(|pane| app.shown_in(*pane).unwrap().edit.text == "new\n")
    });
    assert!(!rt.state.docs[0].dirty);
}

#[test]
fn vim_works_on_both_sides() {
    use kod_core::command::Command;
    let (_dir, _path, mut rt) = open_file("one two\nthree\n");
    rt.state.modes.set_style(kod_core::modal::Style::Vim);
    run(&mut rt, Command::SplitRight);
    type_text(&mut rt, "cwx");
    press(&mut rt, Key::Escape, Mods::NONE);
    rt.settle_all();
    run(&mut rt, Command::GoToPane1);
    type_text(&mut rt, "jx");
    rt.settle_all();
    let text = |rt: &Runtime<App>| rt.state.docs[0].edit.text.clone();
    assert_eq!(text(&rt), "x two\nhree\n");
    type_text(&mut rt, "uu");
    assert_eq!(text(&rt), "one two\nthree\n");
    type_text(&mut rt, ":q");
    rt.settle_all();
    press(&mut rt, Key::Enter, Mods::NONE);
    rt.settle_all();
    assert_eq!(all_tabs(&rt.state), ["main.rs"]);
}

/// The panes from the left to the right and from the top to the bottom, with their tabs.
fn all_tabs(app: &App) -> Vec<String> {
    let panes = app.panes.layout.panes().into_iter();
    let names = panes.map(|pane| {
        let names: Vec<_> = app.tabs_in(pane).map(|doc| doc.name()).collect();
        names.join(" ")
    });
    names.collect()
}

fn select_name(rt: &mut Runtime<App>, name: &str) {
    rt.update(|app, tx| {
        let id = app.docs.iter().find(|doc| doc.name() == name).unwrap().id;
        app.select(id, tx);
    });
    rt.settle_all();
}

#[test]
fn panes_can_be_divided_again() {
    use kod_core::command::Command::*;
    let (_dir, mut rt) = open_files(&["one\n", "two\n"]);
    select_name(&mut rt, "0.txt");
    run(&mut rt, SplitRight);
    run(&mut rt, SplitDown);
    let name = "0.txt 1.txt";
    assert_eq!(all_tabs(&rt.state), [name, "0.txt", "0.txt"]);
    let rect = |rt: &Runtime<App>, key: &str| rt.presented(key).unwrap().0;
    let (right, under) = (rect(&rt, "pane-1"), rect(&rt, "pane-2"));
    assert!(under[1] > right[1] + 100.0 && under[0] == right[0]);
    // All three follow what is typed in one.
    type_text(&mut rt, "x");
    rt.settle_all();
    for doc in rt.state.all_shown() {
        assert_eq!(doc.edit.text, "xone\n");
    }
    run(&mut rt, GoToPane2);
    type_text(&mut rt, "y");
    rt.settle_all();
    let texts: Vec<_> = rt
        .state
        .all_shown()
        .map(|doc| doc.edit.text.clone())
        .collect();
    assert_eq!(texts, ["yxone\n"; 3]);
    let focused: Vec<_> = rt.state.all_shown().map(|doc| doc.edit.focused).collect();
    assert_eq!(focused, [false, true, false]);
    run(&mut rt, GoToPane9);
    assert_eq!(rt.state.panes.active, 1);

    // The line between two of them can be dragged.
    let [x, y, width, _] = rect(&rt, "panes-resize-3");
    let from = (x + width / 2.0, y + 3.0);
    rt.pointer_down(from.0, from.1);
    rt.pointer_move(from.0, from.1 + 60.0);
    rt.pointer_up(from.0, from.1 + 60.0);
    run(&mut rt, GoToPane2);
    assert!((rect(&rt, "pane-2")[1] - under[1] - 60.0).abs() < 2.0);

    // A moved tab goes to one that has the file already, without a second one of it.
    run(&mut rt, MoveTab);
    assert_eq!(all_tabs(&rt.state), [name, "0.txt"]);
    run(&mut rt, CloseTab);
    assert_eq!(all_tabs(&rt.state), [name]);
    assert!(!rt.state.is_split() && rt.state.prompt.is_none());
    type_text(&mut rt, "z");
    assert!(rt.state.docs.iter().any(|doc| doc.edit.text.contains('z')));
}

#[test]
fn tabs_can_be_dragged_to_other_panes() {
    use kod_core::command::Command::*;
    let (_dir, mut rt) = open_files(&["a", "b", "c"]);
    let drag = |rt: &mut Runtime<App>, name: &str, to: [f32; 2], drop: bool| {
        let id = rt
            .state
            .docs
            .iter()
            .find(|doc| doc.name() == name)
            .unwrap()
            .id;
        let (x, y) = rt.find(&format!("t-{id}")).unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        for part in 1..=10 {
            let part = part as f32 / 10.0;
            rt.pointer_move(x + (to[0] - x) * part, y + (to[1] - y) * part);
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_move(to[0] + 1.0, to[1]);
        rt.frame(1.0 / 60.0);
        if drop {
            rt.pointer_up(to[0] + 1.0, to[1]);
        }
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
    };
    let [x, y, width, height] = rt.presented("panes").unwrap().0;
    let sorted = |rt: &Runtime<App>| {
        let mut all = all_tabs(&rt.state);
        for names in &mut all {
            let mut own: Vec<_> = names.split(' ').collect();
            own.sort_unstable();
            *names = own.join(" ");
        }
        all
    };
    // To the right edge, which makes a new pane.
    let edge = [x + width - 20.0, y + height / 2.0];
    drag(&mut rt, "1.txt", edge, false);
    assert!(rt.find("panes-target").is_some());
    rt.pointer_up(edge[0], edge[1]);
    run(&mut rt, GoToPane2);
    assert!(rt.find("panes-target").is_none());
    assert_eq!(sorted(&rt), ["0.txt 2.txt", "1.txt"]);
    // To the middle of the other one.
    let middle = [x + width * 0.75, y + height / 2.0];
    drag(&mut rt, "0.txt", middle, true);
    assert_eq!(sorted(&rt), ["2.txt", "0.txt 1.txt"]);
    assert_eq!(rt.state.active_doc().unwrap().name(), "0.txt");
    // Straight along the tabs, to before those of the other one.
    let tabs = [x + width / 2.0 + 10.0, y + 16.0];
    drag(&mut rt, "2.txt", tabs, true);
    assert_eq!(rt.state.panes.layout.panes().len(), 1);
    assert_eq!(all_tabs(&rt.state)[0].split(' ').next(), Some("2.txt"));
    // Dropping it where it was changes nothing.
    drag(&mut rt, "0.txt", [x + width / 2.0, y + height / 2.0], true);
    assert_eq!(sorted(&rt), ["0.txt 1.txt 2.txt"]);
}

#[test]
fn divided_panes_come_back() {
    use kod_core::command::Command::*;
    let (config, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let paths = ["a.txt", "b.txt"].map(|name| dir.path().join(name));
    for path in &paths {
        fs::write(path, "one\ntwo\n").unwrap();
    }
    // Pictures come later than the others.
    let picture = dir.path().join("p.png");
    fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icon/kod.png"),
        &picture,
    )
    .unwrap();
    let mut rt = window(config.path(), &[dir.path(), &paths[0], &paths[1], &picture]);
    wait(&mut rt, "the files", |app| app.docs.len() == 3);
    select_name(&mut rt, "p.png");
    run(&mut rt, SplitRight);
    select_name(&mut rt, "a.txt");
    run(&mut rt, SplitDown);
    run(&mut rt, SplitDown);
    rt.update(|app, tx| app.show_bytes(app.active.unwrap(), 5..5, tx));
    rt.settle_all();
    let mut before = all_tabs(&rt.state);
    let layout = rt.state.panes.layout.numbered();
    assert_eq!(before.len(), 4);
    assert_eq!(rt.request_close(), rune::CloseResponse::Close);
    drop(rt);
    wait_for_end(config.path());

    let mut rt = window(config.path(), &[]);
    wait(&mut rt, "the tabs", |app| app.docs.len() == 3);
    rt.settle_all();
    let mut after = all_tabs(&rt.state);
    for names in before.iter_mut().chain(&mut after) {
        let mut own: Vec<_> = names.split(' ').collect();
        own.sort_unstable();
        *names = own.join(" ");
    }
    assert_eq!(after, before);
    assert_eq!(rt.state.panes.layout, layout);
    let active = rt.state.active_doc().unwrap();
    assert_eq!((active.name(), active.edit.focus), ("a.txt".into(), 5));
}

/// Runs a tool for an agent and returns what it is told.
fn ask_agent(rt: &mut Runtime<App>, tool: &str, arguments: serde_json::Value) -> kod_mcp::Answer {
    let (reply, answer) = kod_mcp::Reply::new();
    let (sender, _) = rt.state.outside();
    let call = kod_mcp::Call {
        agent: "Bot".into(),
        tool: tool.into(),
        arguments,
        reply,
    };
    sender.send(crate::app::Message::Agent(call)).unwrap();
    for _ in 0..3000 {
        rt.frame(1.0 / 60.0);
        if let Ok(answer) = answer.try_recv() {
            return answer;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no answer from {tool}");
}

#[test]
fn an_agent_edits_files_that_are_open() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.txt"), "one two\n").unwrap();
    fs::write(root.join("b.txt"), "other\n").unwrap();
    fs::create_dir(root.join(".git")).unwrap();
    fs::write(root.join(".git/config"), "").unwrap();
    let mut rt = open(&[&root, &root.join("a.txt")]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    let user = rt.state.active;
    type_text(&mut rt, "x");

    let read = ask_agent(&mut rt, "read_file", json!({ "path": "a.txt" })).unwrap();
    assert!(
        read.contains("unsaved") && read.contains("1\txone two\n"),
        "{read}"
    );
    let version = read.lines().next().unwrap().rsplit(' ').next().unwrap();
    let edits = json!([{ "old_text": "two", "new_text": "three" }]);
    let edit = json!({ "path": "a.txt", "version": version, "edits": edits });
    ask_agent(&mut rt, "edit_file", edit.clone()).unwrap();
    assert_eq!(rt.state.docs[0].edit.text, "xone three\n");
    assert_eq!(rt.state.docs[0].edit.focus, 1, "the caret stays");
    let again = ask_agent(&mut rt, "edit_file", edit).unwrap_err();
    assert!(again.contains("has changed"), "{again}");
    command(&mut rt, 'z');
    assert_eq!(rt.state.docs[0].edit.text, "one three\n");

    // Reading opens no tab, and editing opens one behind the others.
    ask_agent(&mut rt, "read_file", json!({ "path": root.join("b.txt") })).unwrap();
    assert_eq!(rt.state.docs.len(), 1);
    let edits = json!([{ "old_text": "other", "new_text": "new" }]);
    ask_agent(
        &mut rt,
        "edit_file",
        json!({ "path": "b.txt", "edits": edits }),
    )
    .unwrap();
    assert_eq!((rt.state.docs.len(), rt.state.active), (2, user));
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "other\n");
    let close = ask_agent(&mut rt, "close_file", json!({ "path": "b.txt" }));
    assert!(close.unwrap_err().contains("unsaved"));

    let new = json!({ "path": "c/d.txt", "text": "hi\n" });
    ask_agent(&mut rt, "create_file", new.clone()).unwrap();
    assert!(ask_agent(&mut rt, "create_file", new).is_err());
    let paths = json!({ "paths": ["b.txt", "c/d.txt"] });
    let saved = ask_agent(&mut rt, "save_files", paths).unwrap();
    assert_eq!(saved, "Saved b.txt\nSaved c/d.txt\n");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "new\n");
    assert_eq!(fs::read_to_string(root.join("c/d.txt")).unwrap(), "hi\n");
    ask_agent(&mut rt, "close_file", json!({ "path": "b.txt" })).unwrap();
    let show = json!({ "path": "c/d.txt", "line": 2, "show": true });
    ask_agent(&mut rt, "open_file", show).unwrap();
    assert_eq!(rt.state.active_doc().unwrap().edit.focus, 3);
    let list = ask_agent(&mut rt, "open_files", json!({})).unwrap();
    assert!(list.contains("a.txt, unsaved changes\n"), "{list}");
    assert!(
        list.contains("c/d.txt, the user is here at line 2"),
        "{list}"
    );

    for path in [
        "../x",
        "/etc/passwd",
        ".git/config",
        "a/../../x",
        ".",
        "no.txt",
    ] {
        let answer = ask_agent(&mut rt, "read_file", json!({ "path": path }));
        assert!(answer.is_err(), "{path}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc", root.join("out")).unwrap();
        let answer = ask_agent(&mut rt, "read_file", json!({ "path": "out/hosts" }));
        assert!(answer.unwrap_err().contains("not in the folder"));
    }
    assert!(ask_agent(&mut rt, "nonsense", json!({})).is_err());
}

#[cfg(unix)]
#[test]
fn an_agent_asks_language_servers() {
    use serde_json::json;
    let (dir, _path, mut rt) = open_with_server("bad\n target");
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("other.fake"), "bad there\n").unwrap();
    rt.state.open_folder(root);
    let at = |line: u32, symbol: &str| json!({ "path": "a.fake", "line": line, "symbol": symbol });
    let with = |mut to: serde_json::Value, key: &str, value: &str| {
        to[key] = value.into();
        to
    };
    let problems = ask_agent(&mut rt, "problems", json!({ "path": "a.fake" })).unwrap();
    assert_eq!(problems, "a.fake:1\terror: this is bad\n");
    let about = ask_agent(&mut rt, "describe_symbol", at(1, "bad")).unwrap();
    assert_eq!(about, "**about** this");
    let find = with(at(2, "target"), "what", "definition");
    let found = ask_agent(&mut rt, "find_places", find).unwrap();
    assert_eq!(found, "a.fake:2:2\ttarget\n");
    let find = with(at(1, "bad"), "what", "references");
    let found = ask_agent(&mut rt, "find_places", find).unwrap();
    assert_eq!(found, "a.fake:1:1\tbad\nother.fake:1:1\tbad there\n");
    let find = with(at(1, "bad"), "what", "callers");
    let found = ask_agent(&mut rt, "find_places", find).unwrap();
    assert_eq!(found, "a.fake:1:1\tbad\n");
    let find = with(at(1, "bad"), "what", "subtypes");
    assert!(ask_agent(&mut rt, "find_places", find).is_err());
    assert!(ask_agent(&mut rt, "describe_symbol", at(1, "ba")).is_err());
    let symbols = ask_agent(&mut rt, "file_symbols", json!({ "path": "a.fake" })).unwrap();
    assert_eq!(symbols, "1-2\tclass Everything\n");
    let symbols = ask_agent(&mut rt, "find_symbols", json!({ "query": "Some" })).unwrap();
    assert!(symbols.ends_with("other.fake:1\tSomeThing\n"), "{symbols}");
    let rename = with(at(1, "bad"), "new_name", "good");
    let renamed = ask_agent(&mut rt, "rename_symbol", rename).unwrap();
    assert!(
        renamed.contains("a.fake: 1 changes, not saved yet"),
        "{renamed}"
    );
    assert_eq!(rt.state.docs[0].edit.text, "good\n target");
    let problems = ask_agent(&mut rt, "problems", json!({})).unwrap();
    assert_eq!(problems, "No problems\n");
}

#[test]
fn the_settings_have_a_prompt_for_agents() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::new(vec![], None);
    app.load_settings(dir.path().into());
    let mut rt = start(app);
    rt.update(|app, tx| app.open_settings(tx));
    rt.settle_all();
    click(&mut rt, "section-Agents");
    rt.settle_all();
    assert!(rt.find("agents-copy").is_none());
    click(&mut rt, "setting-agents");
    wait(&mut rt, "the setting", |app| app.config.settings.agents);
    rt.settle_all();
    assert!(rt.find("agents-copy").is_some());
}

#[test]
fn the_setting_for_updates_is_on_the_about_page() {
    let mut rt = start(App::new(vec![], None));
    rt.update(|app, tx| app.open_about(tx));
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    assert!(rt.find("about-update").is_some());
    assert!(rt.find("setting-check_updates").is_some());
    assert!(rt.find("section-Updates").is_none());
}

/// Has an agent replace a text that is in `a.txt` once.
fn agent_edits(rt: &mut Runtime<App>, old: &str, new: &str) {
    let edits = serde_json::json!([{ "old_text": old, "new_text": new }]);
    let edit = serde_json::json!({ "path": "a.txt", "edits": edits });
    ask_agent(rt, "edit_file", edit).unwrap();
}

fn folder_with(text: &str) -> (tempfile::TempDir, Runtime<App>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.txt"), text).unwrap();
    fs::write(root.join("b.txt"), "other two\n").unwrap();
    let mut rt = open(&[&root, &root.join("a.txt")]);
    wait(&mut rt, "the file", |app| app.active.is_some());
    (dir, rt)
}

#[test]
fn the_user_and_agents_undo_their_own_changes() {
    use serde_json::json;
    let (_dir, mut rt) = folder_with("one\ntwo\nthree\n");
    let text = |rt: &Runtime<App>| rt.state.docs[0].edit.text.clone();
    type_text(&mut rt, "A");
    press(&mut rt, Key::Down, Mods::NONE);
    type_text(&mut rt, "B");
    assert_eq!(text(&rt), "Aone\ntBwo\nthree\n");
    agent_edits(&mut rt, "three", "3");
    agent_edits(&mut rt, "one", "1");
    assert_eq!(text(&rt), "A1\ntBwo\n3\n");
    assert_eq!(selected(&rt), (5, 5), "the caret stays on its text");
    type_text(&mut rt, "C");
    // Also what was typed before the agent came.
    command(&mut rt, 'z');
    assert_eq!(text(&rt), "A1\ntBwo\n3\n");
    command(&mut rt, 'z');
    assert_eq!(text(&rt), "A1\ntwo\n3\n");
    command(&mut rt, 'z');
    assert_eq!(text(&rt), "1\ntwo\n3\n");
    command(&mut rt, 'z');
    assert_eq!(text(&rt), "1\ntwo\n3\n");
    press(
        &mut rt,
        Key::Command('z'),
        Mods {
            shift: true,
            ..Mods::CMD
        },
    );
    assert_eq!(text(&rt), "A1\ntwo\n3\n");

    let run = |rt: &mut Runtime<App>, what| {
        rt.update(|app, tx| app.run(what, tx));
        rt.frame(1.0 / 60.0);
    };
    use kod_core::command::Command::{RedoAgent, UndoAgent};
    run(&mut rt, UndoAgent);
    assert_eq!(text(&rt), "Aone\ntwo\n3\n");
    run(&mut rt, UndoAgent);
    assert_eq!(text(&rt), "Aone\ntwo\nthree\n");
    assert!(!rt.state.can_run(UndoAgent));
    run(&mut rt, RedoAgent);
    assert_eq!(text(&rt), "Aone\ntwo\n3\n");
    let undo = ask_agent(&mut rt, "undo_edit", json!({ "path": "a.txt" }));
    assert!(undo.unwrap().contains("undone"));
    assert_eq!(text(&rt), "Aone\ntwo\nthree\n");
    let undo = ask_agent(&mut rt, "undo_edit", json!({ "path": "a.txt" }));
    assert!(undo.is_err());
}

#[cfg(not(target_os = "macos"))]
#[test]
fn undoing_in_vim_leaves_out_what_agents_did() {
    let (_dir, mut rt) = folder_with("one two\nthree\n");
    rt.state.modes.set_style(kod_core::modal::Style::Vim);
    let text = |rt: &Runtime<App>| rt.state.docs[0].edit.text.clone();
    type_text(&mut rt, "dw");
    agent_edits(&mut rt, "three", "3");
    type_text(&mut rt, "x");
    assert_eq!(text(&rt), "wo\n3\n");
    type_text(&mut rt, "u");
    assert_eq!(text(&rt), "two\n3\n");
    type_text(&mut rt, "u");
    assert_eq!(text(&rt), "one two\n3\n");
    press(&mut rt, Key::Command('r'), Mods::CMD);
    assert_eq!(text(&rt), "two\n3\n");
}

#[test]
fn an_agent_changes_a_file_in_two_panes() {
    let (_dir, mut rt) = folder_with("one\ntwo\n");
    rt.update(|app, tx| app.run(kod_core::command::Command::SplitRight, tx));
    rt.settle_all();
    agent_edits(&mut rt, "one", "1");
    rt.settle_all();
    let doc = &rt.state.docs[0];
    assert_eq!(doc.twins.len(), 1);
    assert_eq!(doc.twins[0].edit.text, "1\ntwo\n");
    assert_eq!(doc.edit.text, "1\ntwo\n");
}

#[test]
fn an_agent_shows_things_to_the_user() {
    use serde_json::json;
    let (_dir, mut rt) = folder_with("one two\n  three\ntwo\n");
    let select = json!({ "path": "a.txt", "line": 2 });
    ask_agent(&mut rt, "select_text", select).unwrap();
    assert_eq!(rt.state.docs[0].edit.selected(), "three");
    let list = ask_agent(&mut rt, "open_files", json!({})).unwrap();
    assert!(list.ends_with("The selected text:\nthree\n"), "{list}");
    let select = json!({ "path": "b.txt", "line": 1, "text": "two" });
    ask_agent(&mut rt, "select_text", select).unwrap();
    assert_eq!(rt.state.active_doc().unwrap().edit.selected(), "two");
    let select = json!({ "path": "b.txt", "line": 1, "text": "2" });
    assert!(ask_agent(&mut rt, "select_text", select).is_err());

    let find = json!({ "path": "a.txt", "query": "TWO" });
    let found = ask_agent(&mut rt, "find_in_file", find).unwrap();
    assert_eq!(
        found,
        "2 matches, which the user sees now\n1\tone two\n3\ttwo\n"
    );
    assert!(rt.state.find.open);
    assert_eq!(rt.state.active_doc().unwrap().name(), "a.txt");
    let search = json!({ "query": "tw.", "regex": true, "show": true });
    let found = ask_agent(&mut rt, "search_folder", search).unwrap();
    assert_eq!(
        found,
        "a.txt:1\tone two\na.txt:3\ttwo\nb.txt:1\tother two\n"
    );
    assert!(rt.state.is_searching_folder());

    // The search that the agent has opened makes way.
    let parts = json!([
        { "line": 1, "text": "two", "background": "#ffcc0055", "note": "here" },
        { "line": 2, "color": "#ff0000" },
    ]);
    let mark = json!({ "path": "a.txt", "parts": parts, "show": true });
    ask_agent(&mut rt, "highlight", mark).unwrap();
    assert!(rt.state.picker.is_none());
    let notes = |rt: &Runtime<App>| {
        let doc = &rt.state.docs[0];
        let notes = doc.paints.notes(doc);
        notes
            .map(|(line, note, _)| (line, note))
            .collect::<Vec<_>>()
    };
    assert_eq!(notes(&rt), [(0, "here".into())]);
    agent_edits(&mut rt, "one", "0\n1");
    // The name of who made a change is there for a moment.
    assert_eq!(notes(&rt), [(1, "here".into()), (0, "Bot".into())]);
    let bad = json!({ "path": "a.txt", "parts": [{ "line": 1, "color": "red" }] });
    assert!(ask_agent(&mut rt, "highlight", bad).is_err());
    ask_agent(&mut rt, "clear_highlights", json!({})).unwrap();
    assert!(rt.state.docs[0].paints.is_empty());
}

#[test]
fn an_agent_arranges_the_window() {
    use serde_json::json;
    let (dir, mut rt) = folder_with("one\n");
    for name in ["c.txt", "d.txt", "e.txt"] {
        fs::write(dir.path().join(name), name).unwrap();
    }
    let paths = json!({ "paths": ["b.txt", "a.txt", "c.txt", "d.txt"] });
    ask_agent(&mut rt, "show_files", paths).unwrap();
    rt.settle_all();
    let shown = |rt: &Runtime<App>| {
        let mut names: Vec<_> = rt.state.all_shown().map(|doc| doc.name()).collect();
        names.sort();
        names
    };
    assert_eq!(shown(&rt), ["a.txt", "b.txt", "c.txt", "d.txt"]);
    assert_eq!(rt.state.active_doc().unwrap().name(), "b.txt");
    let paths = json!({ "paths": ["e.txt", "a.txt"] });
    ask_agent(&mut rt, "show_files", paths).unwrap();
    assert_eq!(shown(&rt), ["a.txt", "e.txt"]);
    let many = json!({ "paths": ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] });
    assert!(ask_agent(&mut rt, "show_files", many).is_err());

    ask_agent(&mut rt, "zoom", json!({ "percent": 150 })).unwrap();
    assert_eq!(rt.state.zoom.percent, 150);
    ask_agent(&mut rt, "zoom", json!({ "percent": 9000 })).unwrap();
    assert_eq!(rt.state.zoom.percent, 300);
    ask_agent(&mut rt, "run_command", json!({ "command": "pane.join" })).unwrap();
    assert!(!rt.state.is_split());
    for command in ["app.quit", "git.push", "nonsense"] {
        assert!(ask_agent(&mut rt, "run_command", json!({ "command": command })).is_err());
    }
}

#[test]
fn agents_that_an_agent_starts_have_their_own_steps() {
    use serde_json::json;
    let (_dir, mut rt) = folder_with("one\ntwo\n");
    for (name, old, new) in [("x", "one", "1"), ("y", "two", "2")] {
        let edits = json!([{ "old_text": old, "new_text": new }]);
        let edit = json!({ "path": "a.txt", "edits": edits, "as": name });
        ask_agent(&mut rt, "edit_file", edit).unwrap();
    }
    assert_eq!(rt.state.agents.last.as_ref().unwrap().0, "Bot / y");
    let undo = json!({ "path": "a.txt", "as": "x" });
    ask_agent(&mut rt, "undo_edit", undo.clone()).unwrap();
    assert_eq!(
        rt.state
            .docs
            .iter()
            .find(|doc| doc.name() == "a.txt")
            .unwrap()
            .edit
            .text,
        "one\n2\n"
    );
    assert!(ask_agent(&mut rt, "undo_edit", undo).is_err());
}

#[test]
fn a_shared_text_stays_the_same_whatever_happens() {
    let (_dir, mut rt) = folder_with("one\ntwo ğ\nthree\n");
    let mut seed = 12345_usize;
    let mut next = move |most: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % most.max(1)
    };
    for _ in 0..400 {
        let doc = &mut rt.state.docs[0];
        let text = doc.edit.text.clone();
        let mut place = || text.floor_char_boundary(next(text.len() + 1));
        let (a, b) = (place(), place());
        let (start, end) = (
            a.min(b),
            a.max(b).min(text.floor_char_boundary(a.min(b) + 5)),
        );
        match next(8) {
            0 => {
                doc.undo_own(true);
                doc.changed();
            }
            1 => {
                doc.undo_own(false);
                doc.changed();
            }
            2 => drop(doc.step_agent(None, true)),
            3 => drop(doc.step_agent(None, false)),
            4 | 5 => {
                let name = ["x", "y"][next(2)];
                doc.apply_for_agent(name, vec![(start..end.max(start), "ağ".into())]);
            }
            _ => {
                doc.edit.set_selection(start, end.max(start));
                doc.edit.insert(["q", "\n", "", "ş"][next(4)]);
                doc.changed();
            }
        }
        let len = doc.edit.text.len();
        for caret in doc.edit.carets() {
            assert!(caret.focus <= len && doc.edit.text.is_char_boundary(caret.focus));
        }
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn the_panel_shows_who_is_in_the_room() {
    let mut room = meet("one\n", true);
    room.open("a.txt");
    room.wait("the place", |owner, _| !owner.docs[0].seen.is_empty());
    room.owner.settle_all();
    assert!(room.owner.find("room-1").is_some(), "it opens by itself");
    click(&mut room.owner, "room-write");
    room.wait("the rights", |_, guest| {
        !guest.online.room.as_ref().unwrap().writes
    });
    click(&mut room.owner, "online");
    room.owner.settle_all();
    assert!(!room.owner.state.online.pane.is_open());
    click(&mut room.owner, "online");
    click(&mut room.owner, "room-remove-1");
    room.wait("the guest to go", |_, guest| guest.online.room.is_none());
}

/// Runs git in a folder.
fn git_in(folder: &Path, args: &[&str]) {
    let own = ["-c", "user.name=Ada", "-c", "user.email=a@b.c"];
    let done = std::process::Command::new("git")
        .args(own)
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
}

#[test]
fn guests_see_what_git_says() {
    use kod_core::command::Command;
    let (dir, mut owner) = folder_with("one\n");
    // The room is a part of the repository, and the rest is not for guests.
    fs::write(dir.path().join(".env"), "SECRET=0\n").unwrap();
    git_in(dir.path(), &["init", "-q", "-b", "main"]);
    git_in(dir.path(), &["add", "-A"]);
    git_in(dir.path(), &["commit", "-q", "-m", "First"]);
    fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
    git_in(dir.path(), &["commit", "-q", "-a", "-m", "Second"]);
    owner.update(|app, _| app.refresh_git());
    let mut room = meet_with(dir, owner, open(&[]), true);
    room.wait("the branch", |_, guest| guest.git.head == "main");
    room.open("a.txt");
    room.wait("the base", |_, guest| guest.can_use_git());
    type_text(&mut room.guest, "x");
    command(&mut room.guest, 's');
    let changed = |guest: &App| -> Vec<String> {
        let repo = guest.git.repo.as_ref().unwrap();
        let changes = repo.changes.changed.iter();
        changes.map(|entry| entry.path.clone()).collect()
    };
    room.wait("the change", |_, guest| {
        changed(guest) == ["a.txt"] && !guest.docs[0].changes.is_empty()
    });

    room.guest
        .update(|app, tx| app.run(Command::OpenChanges, tx));
    let shows = |guest: &App, old: &str, new: &str| {
        guest
            .shown_texts()
            .is_some_and(|texts| *texts == [old.to_owned(), new.to_owned()])
    };
    room.wait("the comparison", |_, guest| {
        shows(guest, "one\ntwo\n", "xone\ntwo\n")
    });
    room.guest.update(|app, _| app.step_change(true));
    room.wait("the commit", |_, guest| shows(guest, "one\n", "one\ntwo\n"));
    // Nothing can be changed from here.
    for own in [Command::Commit, Command::StageAll, Command::GitPush] {
        assert!(!room.guest.state.can_run(own));
    }
    room.guest.update(|app, tx| app.run(Command::ShowGit, tx));
    for _ in 0..60 {
        room.guest.frame(1.0 / 60.0);
    }
    assert!(room.guest.find("commit-message").is_none());
    assert!(room.guest.find("scm-open-Changed-a.txt").is_some());
}

#[test]
fn commits_name_those_who_have_helped() {
    use kod_core::command::Command;
    let (dir, mut owner) = folder_with("one\n");
    let state = tempfile::tempdir().unwrap();
    let state = state.path().join("state.json");
    owner.state.load_state(state.clone());
    let root = dir.path().canonicalize().unwrap();
    git_in(&root, &["init", "-q", "-b", "main"]);
    git_in(&root, &["config", "user.name", "Ada"]);
    git_in(&root, &["config", "user.email", "ada@x.y"]);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-q", "-m", "First"]);
    owner.update(|app, _| app.refresh_git());
    let mut room = meet_with(dir, owner, open(&[]), true);
    room.open("b.txt");
    type_text(&mut room.guest, "x");
    command(&mut room.guest, 's');
    let named = |app: &App| -> Vec<[String; 2]> {
        let people = app.next_co_authors().into_iter();
        people.map(|own| [own.name, own.email]).collect()
    };
    let bob = |email: &str| [["Bob".to_owned(), email.to_owned()]];
    room.wait("the helper", |owner, _| named(owner) == bob(""));
    room.owner.update(|app, tx| app.run(Command::ShowGit, tx));
    for _ in 0..60 {
        room.owner.frame(1.0 / 60.0);
    }
    assert!(room.owner.find("not-named").is_some());
    assert!(room.owner.find("co-authors").is_none());

    // The address also counts for what was written before.
    room.guest
        .update(|app, _| app.config.settings.commit_email = "bob@x.y".into());
    room.wait("the address", |owner, _| named(owner) == bob("bob@x.y"));
    for _ in 0..60 {
        room.owner.frame(1.0 / 60.0);
    }
    assert!(room.owner.find("co-authors").is_some());
    // Another window, or the next start, knows it too.
    let mut later = open(&[&root]);
    later.state.load_state(state.clone());
    wait(&mut later, "the helper", |app| named(app) == bob("bob@x.y"));

    // A commit of another file has nothing to do with it.
    fs::write(root.join("a.txt"), "two\n").unwrap();
    git_in(&root, &["add", "a.txt"]);
    let commit = |room: &mut Meeting, title: &str| -> String {
        room.owner.update(|app, tx| {
            app.scm.message = rune::TextEdit::new(title);
            app.commit(tx);
        });
        room.wait("the commit", |owner, _| owner.scm.message.text.is_empty());
        kod_core::git::repo::last_message(&root).unwrap()
    };
    assert_eq!(commit(&mut room, "Second"), "Second");
    room.wait("the status", |owner, _| named(owner) == bob("bob@x.y"));
    assert_eq!(
        commit(&mut room, "Third"),
        "Third\n\nCo-authored-by: Bob <bob@x.y>"
    );
    room.wait("the end", |owner, _| owner.helpers.is_empty());
    let kept: serde_json::Value = serde_json::from_slice(&fs::read(state).unwrap()).unwrap();
    assert_eq!(kept["co_authors"], serde_json::json!({}));

    // What nobody has saved when the room closes is still from the guest.
    type_text(&mut room.guest, "y");
    for _ in 0..40 {
        room.wait("the change", |_, _| true);
        std::thread::sleep(Duration::from_millis(5));
    }
    room.owner.update(|app, tx| app.run(Command::LeaveRoom, tx));
    room.wait("the end", |owner, _| owner.online.room.is_none());
    room.wait("the file", |owner, _| {
        let doc = owner.docs.iter().find(|doc| doc.name() == "b.txt");
        doc.is_some_and(|doc| doc.dirty)
    });
    room.owner.update(|app, tx| {
        let id = app
            .docs
            .iter()
            .find(|doc| doc.name() == "b.txt")
            .unwrap()
            .id;
        app.save(id, tx);
    });
    room.wait("the helper", |owner, _| named(owner) == bob("bob@x.y"));
    assert!(commit(&mut room, "Fourth").ends_with("<bob@x.y>"));
}

#[test]
fn guests_save_a_copy() {
    use kod_core::command::Command;
    let (dir, owner) = folder_with("one\n");
    fs::create_dir(dir.path().join("in")).unwrap();
    fs::write(dir.path().join("in/raw.bin"), [0, 255, 1]).unwrap();
    for number in 0..20 {
        fs::write(dir.path().join(format!("in/{number}.txt")), "text\n").unwrap();
    }
    let large: Vec<u8> = (0..12 << 20).map(|at: u32| (at % 251) as u8).collect();
    fs::write(dir.path().join("in/large.bin"), &large).unwrap();
    let mut room = meet_with(dir, owner, open(&[]), true);
    room.wait("the right", |_, guest| {
        guest.can_run_room(Command::SaveCopy)
    });
    assert!(!room.owner.state.can_run_room(Command::SaveCopy));
    room.open("a.txt");
    // It is in the copy without being saved.
    type_text(&mut room.guest, "x");
    room.wait_text("xone\n");
    let to = tempfile::tempdir().unwrap();
    let parent = to.path().to_owned();
    room.guest.update(|app, _| app.save_copy(parent));
    let told = |app: &App| app.notice.as_ref().is_some_and(|own| own.contains("copy"));
    // Others can go on in the meantime.
    room.wait("some of it", |_, guest| {
        let room = guest.online.room.as_ref().unwrap();
        room.copying.as_ref().is_some_and(|own| own.bytes > 1 << 20)
    });
    type_text(&mut room.owner, "y");
    room.wait("the text", |owner, guest| {
        guest.docs[0].edit.text == owner.docs[0].edit.text
    });
    assert!(!told(&room.guest.state), "the copy was not done yet");
    room.wait("the copy", |_, guest| told(guest));
    let copy = to
        .path()
        .join(room.guest.state.root.as_ref().unwrap().file_name().unwrap());
    let notice = room.guest.state.notice.take().unwrap();
    assert_eq!(notice, format!("The copy is in {}", copy.display()));
    assert_eq!(fs::read_to_string(copy.join("a.txt")).unwrap(), "xone\n");
    assert!(fs::read(copy.join("in/large.bin")).unwrap() == large);
    assert_eq!(fs::read(copy.join("in/raw.bin")).unwrap(), [0, 255, 1]);
    assert_eq!(fs::read_dir(copy.join("in")).unwrap().count(), 22);
    assert!(!copy.join(".env").exists());

    room.owner.update(|app, _| app.set_copies(false));
    room.wait("the change", |_, guest| {
        !guest.can_run_room(Command::SaveCopy)
    });
    // The owner's side also refuses it.
    let answer = Rc::new(RefCell::new(None));
    let own = Rc::clone(&answer);
    room.guest.update(|app, _| {
        let path = app.root.as_ref().unwrap().join("a.txt");
        let ask = |path| kod_room::Question::Copy {
            path,
            from: 0,
            length: 9,
        };
        app.ask_room(&path, ask, move |_, came| {
            *own.borrow_mut() = Some(came);
        });
    });
    room.wait("the answer", |_, _| answer.borrow().is_some());
    let answer = answer.take();
    assert!(matches!(answer, Some(kod_room::Answer::Copied(Err(_)))));
}

#[test]
fn a_room_keeps_what_other_programs_have_changed() {
    for typed in [false, true] {
        let (dir, mut owner) = folder_with("one\ntwo\n");
        if typed {
            type_text(&mut owner, "x");
        }
        // Such as with `git pull`, which the window doesn't notice.
        fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let mut room = meet_with(dir, owner, open(&[]), true);
        room.open("a.txt");
        type_text(&mut room.guest, "y");
        let text = match typed {
            true => ["xyone\ntwo\nthree\n", "yxone\ntwo\nthree\n"],
            false => ["yone\ntwo\nthree\n"; 2],
        };
        room.wait("the merged text", |owner, guest| {
            let own = &owner.docs[0].edit.text;
            text.contains(&own.as_str()) && *own == guest.docs[0].edit.text
        });
        assert_eq!(room.owner.state.prompt, None);
        command(&mut room.guest, 's');
        room.wait("the save", |owner, guest| {
            !owner.docs[0].dirty && !guest.docs[0].dirty
        });
        let saved = fs::read_to_string(room.dir.path().join("a.txt")).unwrap();
        assert!(text.contains(&saved.as_str()), "{saved}");
    }
}

/// A gray image without compression.
fn huge_png(width: u32, height: u32) -> Vec<u8> {
    let crc = |bytes: &[u8]| {
        !bytes.iter().fold(!0_u32, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xedb8_8320 & (!(crc & 1)).wrapping_add(1))
            })
        })
    };
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        let body = [kind, data].concat();
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    };
    // Eight bits for each of red, green, blue and alpha.
    let head = [
        &width.to_be_bytes()[..],
        &height.to_be_bytes(),
        &[8, 6, 0, 0, 0],
    ]
    .concat();
    chunk(b"IHDR", &head);
    let mut line = vec![0];
    line.resize(1 + width as usize * 4, 127);
    let pixels = line.repeat(height as usize);
    let mut data = vec![0x78, 0x01];
    let mut blocks = pixels.chunks(65_535).peekable();
    while let Some(block) = blocks.next() {
        let len = block.len() as u16;
        data.push(u8::from(blocks.peek().is_none()));
        data.extend(len.to_le_bytes());
        data.extend((!len).to_le_bytes());
        data.extend(block);
    }
    let (a, b) = pixels.iter().fold((1_u32, 0_u32), |(a, b), byte| {
        let a = (a + u32::from(*byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    data.extend((b << 16 | a).to_be_bytes());
    chunk(b"IDAT", &data);
    chunk(b"IEND", &[]);
    out
}

#[test]
fn large_pdfs_and_images_can_be_opened() {
    use crate::viewer::Viewer;
    let (dir, owner) = folder_with("one\n");
    let pdf = dir.path().join("large.pdf");
    fs::write(&pdf, padded_pdf(30, 40 << 20)).unwrap();
    // More than the 8192 pixels that can be drawn.
    fs::write(dir.path().join("wide.png"), huge_png(9000, 10)).unwrap();
    let mut room = meet_with(dir, owner, open(&[]), true);
    room.wait("the files", |_, guest| guest.paths.len() == 4);
    let sees = |app: &App, name: &str| {
        app.active_doc().is_some_and(|doc| match &doc.viewer {
            Some(Viewer::Image { size, .. }) => doc.name() == name && *size == [9000.0, 10.0],
            Some(viewer @ Viewer::Pdf(_)) => {
                doc.name() == name && viewer.details() == "Page 1 of 30"
            }
            _ => false,
        })
    };
    for name in ["wide.png", "large.pdf"] {
        room.owner.update(|app, tx| app.open_entry(name, None, tx));
        room.guest.update(|app, tx| app.open_entry(name, None, tx));
        room.wait(name, |owner, guest| sees(owner, name) && sees(guest, name));
    }
    // Such as LaTeX does it when it writes the file again.
    fs::write(&pdf, "").unwrap();
    for rt in [&mut room.owner, &mut room.guest] {
        rt.wheel_event(rune::WheelEvent::new(0.0, -2000.0).at(500.0, 400.0));
        wait(rt, "another page", |app| {
            let doc = app.active_doc().unwrap();
            matches!(&doc.viewer, Some(Viewer::Pdf(pages)) if pages.shows_later_page())
        });
    }
}

#[test]
fn guests_see_images() {
    let (dir, owner) = folder_with("one\n");
    let icon = include_bytes!("../../../assets/icon/kod.png");
    fs::write(dir.path().join("icon.png"), icon).unwrap();
    fs::write(dir.path().join("broken.png"), "x").unwrap();
    let large: Vec<u8> = (0..10 << 20).map(|at: u32| (at % 251) as u8).collect();
    fs::write(dir.path().join("large.png"), &large).unwrap();
    // Its pixels are not packed, so it comes in many pieces.
    let huge = huge_png(2000, 1800);
    assert!(huge.len() > 10 << 20);
    fs::write(dir.path().join("huge.png"), huge).unwrap();
    let limit = fs::File::create(dir.path().join("larger.png")).unwrap();
    limit.set_len((256 << 20) + 1).unwrap();
    let mut room = meet_with(dir, owner, open(&[]), true);
    room.wait("the files", |_, guest| guest.paths.len() == 7);
    for (name, wanted) in [("icon.png", None), ("huge.png", Some([2000.0, 1800.0]))] {
        room.guest.update(|app, tx| app.open_entry(name, None, tx));
        room.wait("the image", |_, guest| {
            guest.active_doc().is_some_and(|doc| match doc.viewer {
                Some(crate::viewer::Viewer::Image { size, .. }) => {
                    doc.name() == name && wanted.is_none_or(|wanted| wanted == size)
                }
                _ => false,
            })
        });
    }
    // As a guest with an older kod asks.
    let came = Rc::new(RefCell::new(None));
    let own = Rc::clone(&came);
    room.guest.update(|app, _| {
        let path = app.root.as_ref().unwrap().join("large.png");
        app.ask_room(&path, kod_room::Question::Bytes, move |_, answer| {
            *own.borrow_mut() = Some(answer);
        });
    });
    room.wait("the large file", |_, _| came.borrow().is_some());
    let came = came.take();
    assert!(matches!(came, Some(kod_room::Answer::Bytes(bytes)) if bytes == large));
    for name in ["broken.png", "larger.png"] {
        room.guest.update(|app, tx| {
            app.notice = None;
            app.open_entry(name, None, tx);
        });
        room.wait("the reason", |_, guest| {
            guest.notice.as_ref().is_some_and(|own| own.contains(name))
        });
    }
    room.guest
        .update(|app, tx| app.run(kod_core::command::Command::LeaveRoom, tx));
    room.wait("the end", |_, guest| {
        guest.online.room.is_none() && guest.docs.is_empty()
    });
}

/// A server for rooms, which stops when it is dropped.
struct RoomServer {
    at: std::net::SocketAddr,
    _runtime: tokio::runtime::Runtime,
}

impl RoomServer {
    fn start(at: std::net::SocketAddr) -> Self {
        Self::start_with(at, |_| kod_server::Entry::Anyone)
    }

    /// `entry` gets the address of the server.
    fn start_with(at: std::net::SocketAddr, entry: impl FnOnce(&str) -> kod_server::Entry) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime.block_on(async {
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            socket.set_reuseaddr(true).unwrap();
            socket.bind(at).unwrap();
            socket.listen(16).unwrap()
        });
        let at = listener.local_addr().unwrap();
        let config = kod_server::Config {
            entry: entry(&format!("http://{at}")),
            ..Default::default()
        };
        runtime.spawn(kod_server::serve(listener, config));
        Self {
            at,
            _runtime: runtime,
        }
    }
}

/// Runs both windows until something is there.
fn wait_both(
    one: &mut Runtime<App>,
    two: &mut Runtime<App>,
    what: &str,
    ready: impl Fn(&App, &App) -> bool,
) {
    for _ in 0..2000 {
        one.frame(1.0 / 60.0);
        two.frame(1.0 / 60.0);
        if ready(&one.state, &two.state) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!(
        "timed out waiting for {what}: {:?} {:?}",
        one.state.notice, two.state.notice
    );
}

struct Meeting {
    dir: tempfile::TempDir,
    owner: Runtime<App>,
    guest: Runtime<App>,
    server: Option<RoomServer>,
}

/// A window with a room for a folder that has `a.txt` and `b.txt`, and one of a guest.
fn meet(text: &str, write: bool) -> Meeting {
    let (dir, owner) = folder_with(text);
    let guest = open(&[]);
    meet_with(dir, owner, guest, write)
}

fn meet_with(
    dir: tempfile::TempDir,
    mut owner: Runtime<App>,
    mut guest: Runtime<App>,
    write: bool,
) -> Meeting {
    fs::write(dir.path().join(".env"), "SECRET=1\n").unwrap();
    let running = RoomServer::start("127.0.0.1:0".parse().unwrap());
    let server = format!("http://{}", running.at);
    for (rt, name) in [(&mut owner, "Ada"), (&mut guest, "Bob")] {
        let settings = &mut rt.state.config.settings;
        settings.online = true;
        settings.online_server = server.clone();
        settings.online_name = name.into();
    }
    owner.update(|app, _| app.create_room(write));
    let link = owner.state.invitation().unwrap();
    wait(&mut owner, "the server", |app| {
        app.online.room.as_ref().is_some_and(|room| room.online)
    });
    guest.update(|app, _| app.ask_join(&link));
    assert_eq!(guest.state.prompt, Some(Prompt::JoinRoom));
    click(&mut guest, "prompt-accept");
    wait_both(&mut owner, &mut guest, "the guest", |owner, guest| {
        let count = |app: &App| app.online.room.as_ref().map_or(0, |room| room.people.len());
        count(owner) == 2 && count(guest) == 2 && !guest.paths.is_empty()
    });
    Meeting {
        dir,
        owner,
        guest,
        server: Some(running),
    }
}

impl Meeting {
    fn wait(&mut self, what: &str, ready: impl Fn(&App, &App) -> bool) {
        wait_both(&mut self.owner, &mut self.guest, what, ready);
    }

    fn open(&mut self, name: &str) {
        self.guest.update(|app, tx| app.open_entry(name, None, tx));
        self.wait("the file", |_, guest| {
            guest.active_doc().is_some_and(|doc| doc.name() == name)
        });
    }

    fn wait_text(&mut self, text: &str) {
        self.wait(text, |owner, guest| {
            let has = |app: &App| app.active_doc().is_some_and(|doc| doc.edit.text == text);
            has(owner) && has(guest)
        });
    }
}

#[test]
fn people_edit_a_file_together() {
    let mut room = meet("one\ntwo\n", true);
    assert_eq!(room.guest.state.paths, ["a.txt", "b.txt"]);
    room.open("a.txt");
    // At the same time, before either has seen the other.
    type_text(&mut room.owner, "A");
    press(&mut room.guest, Key::Down, Mods::NONE);
    type_text(&mut room.guest, "B");
    room.wait_text("Aone\nBtwo\n");
    room.wait("the carets", |owner, guest| {
        let focus = |app: &App| app.docs[0].seen.first().map(|seen| seen.focus);
        focus(owner) == Some(6) && focus(guest) == Some(1)
    });
    assert!(room.guest.find("person-0").is_some(), "the name is shown");

    command(&mut room.owner, 'z');
    room.wait_text("one\nBtwo\n");
    // Agents of the owner work in the same text.
    agent_edits(&mut room.owner, "one", "1");
    room.wait_text("1\nBtwo\n");

    room.wait("the state", |owner, guest| {
        owner.docs[0].dirty && guest.docs[0].dirty
    });
    command(&mut room.guest, 's');
    room.wait("the save", |owner, guest| {
        !owner.docs[0].dirty && !guest.docs[0].dirty
    });
    let path = room.dir.path().join("a.txt");
    assert_eq!(fs::read_to_string(&path).unwrap(), "1\nBtwo\n");

    // Nobody has to save before leaving: the owner has the text.
    type_text(&mut room.guest, "C");
    room.wait_text("1\nBCtwo\n");
    room.guest
        .update(|app, tx| app.run(kod_core::command::Command::LeaveRoom, tx));
    room.wait("the guest to leave", |owner, guest| {
        let people = owner.online.room.as_ref().unwrap().people.len();
        guest.online.room.is_none() && guest.docs.is_empty() && guest.root.is_none() && people == 1
    });
    room.owner
        .update(|app, tx| app.run(kod_core::command::Command::LeaveRoom, tx));
    wait(&mut room.owner, "the end", |app| app.online.room.is_none());
    let doc = &room.owner.state.docs[0];
    assert!(doc.dirty && doc.linked.is_none());
    assert_eq!(doc.edit.text, "1\nBCtwo\n");
    command(&mut room.owner, 's');
    wait(&mut room.owner, "the save", |app| !app.docs[0].dirty);
    assert_eq!(fs::read_to_string(&path).unwrap(), "1\nBCtwo\n");
}

#[test]
fn a_guest_uses_files_that_the_owner_has_not_opened() {
    let mut room = meet("one\n", true);
    room.open("b.txt");
    type_text(&mut room.guest, "x");
    room.wait("the change", |_, guest| guest.docs[0].dirty);
    // The owner opens it after that.
    room.owner
        .update(|app, tx| app.open_entry("b.txt", None, tx));
    room.wait_text("xother two\n");

    room.guest.update(|app, tx| {
        app.find.options = Default::default();
        app.open_picker_with(
            crate::picker::PickerKind::Search,
            crate::picker::Source::None,
            "xother",
            tx,
        );
    });
    room.wait("the search", |_, guest| {
        guest
            .picker
            .as_ref()
            .is_some_and(|picker| picker.choices.len() == 1)
    });
    press(&mut room.guest, Key::Escape, Mods::NONE);

    let new = room.guest.state.root.clone().unwrap().join("sub/c.txt");
    room.guest.state.create_in_room(&new);
    room.wait("the new file", |owner, guest| {
        let is_new = guest.active_doc().is_some_and(|doc| doc.name() == "c.txt");
        is_new && guest.paths.len() == 3 && owner.online.room.is_some()
    });
    assert!(room.dir.path().join("sub/c.txt").exists());
    type_text(&mut room.guest, "text");

    // The room ends with text that the owner has never seen.
    room.wait("the change", |_, guest| guest.active_doc().unwrap().dirty);
    for _ in 0..20 {
        room.wait("a moment", |_, _| true);
        std::thread::sleep(Duration::from_millis(5));
    }
    room.owner
        .update(|app, tx| app.run(kod_core::command::Command::LeaveRoom, tx));
    room.wait("the end", |owner, guest| {
        owner.online.room.is_none() && guest.online.room.is_none()
    });
    let docs = &room.owner.state.docs;
    let new = docs.iter().find(|doc| doc.name() == "c.txt").unwrap();
    assert!(new.dirty && new.edit.text == "text");
    assert!(room.guest.state.docs.is_empty());
}

#[test]
fn guests_who_only_read_change_nothing() {
    let mut room = meet("one\n", false);
    room.open("a.txt");
    type_text(&mut room.guest, "x");
    room.guest
        .update(|app, tx| app.edit_active(tx, |edit| edit.insert("y")));
    for _ in 0..50 {
        room.wait("a moment", |_, _| true);
        std::thread::sleep(Duration::from_millis(2));
    }
    room.wait_text("one\n");
    type_text(&mut room.owner, "z");
    room.wait_text("zone\n");
}

#[test]
fn quitting_closes_the_room_first() {
    let mut room = meet("one\n", true);
    room.open("a.txt");
    type_text(&mut room.guest, "x");
    room.wait_text("xone\n");
    assert_eq!(room.owner.request_close(), rune::CloseResponse::Defer);
    wait(&mut room.owner, "the question", |app| {
        app.prompt == Some(Prompt::Quit)
    });
    assert!(room.owner.state.online.room.is_none());
    wait(&mut room.guest, "the end", |app| app.online.room.is_none());
    assert!(room.guest.state.notice.as_ref().unwrap().contains("closed"));
}

#[test]
fn a_break_in_the_connection_loses_nothing() {
    let mut room = meet("one\ntwo\n", true);
    room.open("a.txt");
    assert!(!room.owner.state.docs[0].dirty);
    type_text(&mut room.guest, "x");
    room.wait_text("xone\ntwo\n");
    let online = |app: &App| app.online.room.as_ref().is_some_and(|room| room.online);
    let at = room.server.take().unwrap().at;
    // This goes out while the connection is already gone.
    type_text(&mut room.guest, "w");
    command(&mut room.guest, 's');
    room.wait("the break", |owner, guest| !online(owner) && !online(guest));
    type_text(&mut room.guest, "y");
    press(&mut room.owner, Key::Down, Mods::NONE);
    type_text(&mut room.owner, "z");
    assert_ne!(
        room.owner.state.docs[0].edit.text,
        room.guest.state.docs[0].edit.text
    );
    room.server = Some(RoomServer::start(at));
    room.wait_text("xwyone\nztwo\n");
    assert!(!room.guest.state.docs[0].is_saving(), "it can save again");
    // Undoing still only takes back what is one's own.
    command(&mut room.guest, 'z');
    room.wait_text("one\nztwo\n");
}

/// Asks the agent of a guest to do something while both windows run.
fn ask_guest(room: &mut Meeting, tool: &str, arguments: serde_json::Value) -> kod_mcp::Answer {
    let (reply, answer) = kod_mcp::Reply::new();
    let (sender, _) = room.guest.state.outside();
    let call = kod_mcp::Call {
        agent: "Bot".into(),
        tool: tool.into(),
        arguments,
        reply,
    };
    sender.send(crate::app::Message::Agent(call)).unwrap();
    let found = std::cell::RefCell::new(None);
    room.wait(tool, |_, _| {
        if let Ok(answer) = answer.try_recv() {
            *found.borrow_mut() = Some(answer);
        }
        found.borrow().is_some()
    });
    found.into_inner().unwrap()
}

#[test]
fn an_agent_of_a_guest_works_in_the_room() {
    use serde_json::json;
    let mut room = meet("one\ntwo\n", true);
    let list = ask_guest(&mut room, "open_files", json!({})).unwrap();
    assert!(list.contains("of Ada, on another computer"), "{list}");
    let read = ask_guest(&mut room, "read_file", json!({ "path": "a.txt" })).unwrap();
    assert!(read.ends_with("1\tone\n2\ttwo\n3\t\n"), "{read}");
    assert!(room.guest.state.docs.is_empty(), "reading opens no tab");
    for path in [".env", "../x", "/etc/passwd", "nothing.txt"] {
        assert!(ask_guest(&mut room, "read_file", json!({ "path": path })).is_err());
    }
    let search = json!({ "query": "two" });
    let found = ask_guest(&mut room, "search_folder", search).unwrap();
    assert_eq!(found, "a.txt:2\ttwo\nb.txt:1\tother two\n");

    let edits = json!([{ "old_text": "two", "new_text": "2" }]);
    let edit = json!({ "path": "a.txt", "edits": edits, "as": "tests" });
    ask_guest(&mut room, "edit_file", edit).unwrap();
    room.wait_text("one\n2\n");
    let bot = (1, Some("Bot / tests".to_owned()));
    room.wait("the agent", |owner, _| {
        owner.docs[0]
            .seen
            .iter()
            .any(|seen| seen.who == bot && seen.focus == 5)
    });
    // The owner's undo leaves it alone, and the agent takes it back itself.
    command(&mut room.owner, 'z');
    let undo = json!({ "path": "a.txt", "as": "tests" });
    ask_guest(&mut room, "undo_edit", undo).unwrap();
    room.wait_text("one\ntwo\n");

    let new = json!({ "path": "new/c.txt", "text": "hi" });
    ask_guest(&mut room, "create_file", new.clone()).unwrap();
    assert!(ask_guest(&mut room, "create_file", new).is_err());
    let save = json!({ "paths": ["new/c.txt"] });
    let saved = ask_guest(&mut room, "save_files", save).unwrap();
    assert!(saved.contains("Saved"), "{saved}");
    let path = room.dir.path().join("new/c.txt");
    assert_eq!(fs::read_to_string(path).unwrap(), "hi");
}

#[test]
fn the_owner_changes_what_guests_may_do() {
    use kod_room::{Access, Rights};
    use serde_json::json;
    let mut room = meet("one\n", true);
    room.open("a.txt");
    let edit = |old: &str, new: &str| {
        let edits = json!([{ "old_text": old, "new_text": new }]);
        json!({ "path": "a.txt", "edits": edits })
    };
    let set = |room: &mut Meeting, write, agents| {
        let rights = Rights { write, agents };
        room.owner.update(|app, _| app.set_rights(rights));
        room.wait("the rights", |_, guest| {
            guest.online.room.as_ref().unwrap().rights == rights
        });
    };
    set(&mut room, true, Access::Read);
    assert!(ask_guest(&mut room, "edit_file", edit("one", "1")).is_err());
    ask_guest(&mut room, "read_file", json!({ "path": "a.txt" })).unwrap();
    type_text(&mut room.guest, "x");
    room.wait_text("xone\n");
    set(&mut room, true, Access::Off);
    assert!(ask_guest(&mut room, "read_file", json!({ "path": "a.txt" })).is_err());

    // What is typed before the guest knows does not stay there.
    let rights = Rights {
        write: false,
        agents: Access::Write,
    };
    room.owner.update(|app, _| app.set_rights(rights));
    std::thread::sleep(Duration::from_millis(100));
    room.guest
        .update(|app, tx| app.edit_active(tx, |edit| edit.insert("y")));
    room.wait("the text", |_, guest| {
        !guest.online.room.as_ref().unwrap().writes && guest.docs[0].edit.text == "xone\n"
    });
    assert!(ask_guest(&mut room, "edit_file", edit("one", "1")).is_err());
    set(&mut room, true, Access::Write);
    ask_guest(&mut room, "edit_file", edit("one", "1")).unwrap();
    room.wait_text("x1\n");
}

#[test]
fn a_room_without_a_window_can_start_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    fs::write(&path, "one\ntwo\nthree\n").unwrap();
    let server = RoomServer::start("127.0.0.1:0".parse().unwrap());
    let at = format!("http://{}", server.at);
    let identity = kod_room::Identity::new().unwrap();
    let start = || {
        let rights = kod_room::Rights {
            write: true,
            agents: kod_room::Access::Write,
        };
        let own = identity.clone();
        let languages = kod_lang::Registry::builtin();
        let access = std::sync::Arc::new(kod_room::NoAccess);
        kod_room::host_alone(
            dir.path().into(),
            rights,
            &at,
            languages,
            own,
            access,
            |_| {},
        )
        .unwrap()
    };
    let (room, invite) = start();
    let mut guest = open(&[]);
    guest.state.config.settings.online = true;
    guest.update(|app, _| app.ask_join(&invite.to_string()));
    click(&mut guest, "prompt-accept");
    wait(&mut guest, "the room", |app| !app.paths.is_empty());
    guest.update(|app, tx| app.open_entry("a.txt", None, tx));
    wait(&mut guest, "the file", |app| app.active.is_some());
    type_text(&mut guest, "x");
    // It saves by itself.
    let saved = |text: &str| fs::read_to_string(&path).unwrap() == text;
    wait(&mut guest, "the save", |app| {
        saved("xone\ntwo\nthree\n") && !app.docs[0].dirty
    });

    drop(room);
    let online = |app: &App| app.online.room.as_ref().unwrap().online;
    wait(&mut guest, "the break", |app| !online(app));
    type_text(&mut guest, "y");
    press(&mut guest, Key::Down, Mods::NONE);
    press(&mut guest, Key::Down, Mods::NONE);
    press(&mut guest, Key::End, Mods::NONE);
    type_text(&mut guest, "!");
    // Somebody pulls in the meantime.
    fs::write(&path, "xone\n2\nthree\nfour\n").unwrap();
    let (room, again) = start();
    assert_eq!(again, invite);
    wait(&mut guest, "the merged text", |app| {
        app.docs[0].edit.text == "xyone\n2\nthree!\nfour\n" && saved("xyone\n2\nthree!\nfour\n")
    });
    // What was typed last is not lost either.
    type_text(&mut guest, "z");
    for _ in 0..20 {
        guest.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(room);
    assert_eq!(guest.state.docs[0].edit.text, "xyone\n2\nthree!z\nfour\n");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "xyone\n2\nthree!z\nfour\n"
    );
}

/// Both windows with `a.checked`, for which the owner has programs. There, where `bad` is a problem and formatting makes small letters large.
#[cfg(unix)]
fn meet_with_programs(text: &str) -> (Meeting, tempfile::TempDir) {
    let packs = tempfile::tempdir().unwrap();
    let pack = r#"
name = "Checked"
extensions = ["checked"]
formatter = { command = "tr", args = ["a-z", "A-Z"] }
[[linter]]
command = "grep"
args = ["-Hn", "bad", "${file}"]
pattern = '^(?P<file>.+?):(?P<line>\d+):(?P<message>.+)$'
[[linter]]
command = "ls"
args = ["${file}/x"]
pattern = '^(?P<line>)(?P<message>)$'
"#;
    fs::write(packs.path().join("checked.toml"), pack).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.checked"), text).unwrap();
    let mut owner = App::new(vec![root], Some(packs.path()));
    owner.trust.folders.push("/".into());
    // The guest doesn't know the language.
    let mut room = meet_with(dir, start(owner), open(&[]), true);
    room.open("a.checked");
    (room, packs)
}

#[cfg(unix)]
#[test]
fn guests_use_the_linters_and_formatters_of_the_room() {
    use kod_core::command::Command;
    let (mut room, _packs) = meet_with_programs("x\n  bad one\n");
    let marks = |app: &App| -> Vec<_> {
        let marks = app.docs[0].marks.iter();
        marks.map(|own| (own.range.start, own.range.end)).collect()
    };
    let is = |app: &App, wanted: &[(usize, usize)]| marks(app) == wanted;
    room.wait("the problem", |_, guest| is(guest, &[(4, 11)]));
    room.wait("the reason", |_, guest| {
        let linked = guest.docs[0].linked.as_ref().unwrap();
        linked.failed.len() == 1
    });
    let linked = room.guest.state.docs[0].linked.as_ref().unwrap();
    let (name, reason) = &linked.failed[0];
    let root = room.dir.path().display().to_string();
    assert!(name == "ls" && reason.contains("a.checked/x") && !reason.contains(&root));

    type_text(&mut room.guest, "bad");
    command(&mut room.guest, 's');
    room.wait("the new problem", |_, guest| is(guest, &[(0, 4), (7, 14)]));

    assert!(room.guest.state.can_format());
    room.guest.update(|app, tx| app.run(Command::Format, tx));
    room.wait("the format", |_, guest| {
        guest.docs[0].edit.text == "BADX\n  BAD ONE\n"
    });
    command(&mut room.guest, 's');
    room.wait("no problem", |_, guest| is(guest, &[]));
    // Also before it is saved.
    room.guest.state.config.settings.format_on_save = true;
    type_text(&mut room.guest, "b");
    command(&mut room.guest, 's');
    let file = room.dir.path().join("a.checked");
    room.wait("the save", |_, _| {
        fs::read_to_string(&file).unwrap() == "BADBX\n  BAD ONE\n"
    });

    type_text(&mut room.guest, "bad");
    room.guest.state.config.settings.format_on_save = false;
    command(&mut room.guest, 's');
    room.wait("a problem", |_, guest| marks(guest).len() == 1);
    room.owner
        .update(|app, _| app.config.settings.room_servers = false);
    room.wait("the end of it", |_, guest| {
        is(guest, &[]) && !guest.can_format()
    });
}

/// Both windows with `a.fake` and `other.fake`, for which `fake_server.py` runs in the room.
#[cfg(unix)]
fn meet_with_server(text: &str) -> Meeting {
    let dir = tempfile::tempdir().unwrap();
    let packs = tempfile::tempdir().unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/src/fake_server.py");
    let pack = format!(
        "name = \"Fake\"\nextensions = [\"fake\"]\n[[lsp]]\ncommand = \"python3\"\nargs = [{script:?}]\n"
    );
    fs::write(packs.path().join("fake.toml"), pack).unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.fake"), text).unwrap();
    fs::write(root.join("other.fake"), "bad other\n").unwrap();
    let mut owner = App::new(vec![root], Some(packs.path()));
    owner.trust.folders.push("/".into());
    let owner = start(owner);
    let guest = start(App::new(Vec::new(), Some(packs.path())));
    let mut room = meet_with(dir, owner, guest, true);
    room.open("a.fake");
    room.wait("the server", |_, guest| !guest.docs[0].marks.is_empty());
    room
}

#[cfg(unix)]
#[test]
fn guests_use_the_language_servers_of_the_room() {
    use crate::lsp::{Show, What};
    let mut room = meet_with_server("ğ bad\n target\n");
    assert!(
        room.owner.state.lsp.servers.is_empty(),
        "it has nothing open"
    );
    let marks = |app: &App| -> Vec<_> {
        let marks = app.docs[0].marks.iter();
        marks
            .map(|mark| (mark.range.start, mark.range.end))
            .collect()
    };
    assert_eq!(marks(&room.guest.state), [(3, 6)]);
    type_text(&mut room.guest, "a");
    room.wait("the menu", |_, guest| guest.lsp.menu.is_some());
    press(&mut room.guest, Key::Enter, Mods::NONE);
    assert_eq!(
        room.guest.state.docs[0].edit.text,
        "import apple\nappleğ bad\n target\n"
    );
    room.wait("the problem to move", |_, guest| marks(guest) == [(21, 24)]);
    press(&mut room.guest, Key::Function(12), Mods::NONE);
    room.wait("the jump", |_, guest| guest.docs[0].edit.focus == 26);

    // The uses of a name are also in a file that is not open.
    room.guest
        .update(|app, _| app.find_places_at_caret(What::References, Show::List));
    room.wait("the uses", |_, guest| guest.picker.is_some());
    let picker = room.guest.state.picker.as_ref().unwrap();
    let crate::picker::Source::References(_, found) = &picker.source else {
        panic!("no uses");
    };
    let found: Vec<_> = found.iter().map(|one| one.line.as_str()).collect();
    assert_eq!(found, ["appleğ bad", "bad other"]);
    press(&mut room.guest, Key::Escape, Mods::NONE);

    room.guest.update(|app, _| app.rename("good".into()));
    room.wait("the new name", |_, guest| {
        guest.docs[0].edit.text == "import apple\nappleğ good\n target\n"
    });
    let other = room.dir.path().join("other.fake");
    room.wait("the other file", |_, _| {
        fs::read_to_string(&other).unwrap() == "good other\n"
    });
}

#[cfg(unix)]
#[test]
fn a_rename_in_a_room_does_not_undo_others() {
    let mut room = meet_with_server("bad\n");
    let other = room.dir.path().join("other.fake");
    // The answer comes for a text that has changed since.
    room.guest.update(|app, _| app.rename("good".into()));
    room.guest
        .update(|app, tx| app.edit_active(tx, |edit| edit.insert("x")));
    room.wait("the answer", |_, guest| guest.notice.is_some());
    assert_eq!(room.guest.state.docs[0].edit.text, "xbad\n");
    assert_eq!(fs::read_to_string(other).unwrap(), "bad other\n");
}

#[cfg(unix)]
#[test]
fn agents_of_guests_ask_language_servers() {
    use serde_json::json;
    let mut room = meet_with_server("bad\n");
    let problems = ask_guest(&mut room, "problems", json!({ "path": "a.fake" })).unwrap();
    assert_eq!(problems, "a.fake:1\terror: this is bad\n");
    let find = json!({ "path": "a.fake", "line": 1, "symbol": "bad", "what": "references" });
    let found = ask_guest(&mut room, "find_places", find).unwrap();
    assert_eq!(found, "a.fake:1:1\tbad\nother.fake:1:1\tbad other\n");
}

#[cfg(unix)]
#[test]
fn the_owner_decides_whether_servers_run_for_guests() {
    let mut room = meet_with_server("bad\n");
    room.owner
        .update(|app, _| app.config.settings.room_servers = false);
    room.wait("the servers to stop", |_, guest| {
        guest.lsp.servers.is_empty() && guest.docs[0].marks.is_empty()
    });
}

/// A window with its own folder for settings that uses a server for rooms.
fn window_for(
    mut rt: Runtime<App>,
    server: &RoomServer,
    name: &str,
) -> (tempfile::TempDir, Runtime<App>) {
    let dir = tempfile::tempdir().unwrap();
    rt.state.load_settings(dir.path().into());
    let settings = &mut rt.state.config.settings;
    settings.online = true;
    settings.online_server = format!("http://{}", server.at);
    settings.online_name = name.into();
    (dir, rt)
}

fn in_room(app: &App) -> Option<usize> {
    let room = app.online.room.as_ref().filter(|room| room.online)?;
    Some(room.people.len())
}

fn settle(rt: &mut Runtime<App>) {
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn a_server_can_want_a_password() {
    let server = RoomServer::start_with("127.0.0.1:0".parse().unwrap(), |_| {
        kod_server::Entry::password("open sesame now").unwrap()
    });
    let (_dir, owner) = folder_with("one\n");
    let (config, mut owner) = window_for(owner, &server, "Ada");
    owner.update(|app, _| app.create_room(true));
    let asks = |app: &App| app.online.needs();
    use crate::accounts::Need;
    wait(&mut owner, "the question", |app| {
        asks(app) == Some(Need::Password { wrong: false })
    });
    settle(&mut owner);
    for (password, wrong) in [("wrong", true), ("open sesame now", false)] {
        click(&mut owner, "room-password");
        type_text(&mut owner, password);
        click(&mut owner, "use-password");
        match wrong {
            true => wait(&mut owner, "no", |app| {
                asks(app) == Some(Need::Password { wrong: true })
            }),
            false => wait(&mut owner, "the room", |app| in_room(app) == Some(1)),
        }
        settle(&mut owner);
    }
    assert!(owner.find("room-password").is_none());
    // Guests only need the link.
    let (_guest_dir, mut guest) = window_for(open(&[]), &server, "Bob");
    let link = owner.state.invitation().unwrap();
    guest.update(|app, _| app.ask_join(&link));
    click(&mut guest, "prompt-accept");
    wait_both(&mut owner, &mut guest, "the guest", |a, b| {
        in_room(a) == Some(2) && in_room(b) == Some(2)
    });
    let kept = fs::read_to_string(config.path().join("online/servers.json")).unwrap();
    assert!(kept.contains("open sesame now") && !kept.contains("wrong"));
}

#[test]
fn friends_can_be_found_without_the_web_page() {
    use crate::accounts::{Accounts, tests::Fake};
    let fake = Fake::start();
    let server = RoomServer::start_with("127.0.0.1:0".parse().unwrap(), |at| fake.entry(at));
    let (ada, mut one) = window_for(open(&[]), &server, "Ada");
    let (bob, mut two) = window_for(open(&[]), &server, "Bob");
    for (rt, dir, name) in [(&mut one, &ada, "ada"), (&mut two, &bob, "bob")] {
        fake.sign_in(&Accounts::new(dir.path()), name);
        rt.update(|app, _| {
            app.has_signed_in(Ok(()));
            app.online.pane.set_open(true);
        });
    }
    let first = |app: &App| app.online.friends.values().next().cloned();
    wait_both(&mut one, &mut two, "both", |a, b| {
        let has = |app: &App| first(app).is_some_and(|own| own.friends.len() == 1);
        has(a) && has(b)
    });
    // As if they didn't know each other.
    for (name, known) in [("nobody", false), ("bob", true)] {
        settle(&mut one);
        click(&mut one, "room-typed");
        type_text(&mut one, name);
        press(&mut one, Key::Enter, Mods::NONE);
        match known {
            false => wait(&mut one, "the mistake", |app| {
                app.notice
                    .as_ref()
                    .is_some_and(|own| own.contains("no such user"))
            }),
            true => wait_both(&mut one, &mut two, "the question", |a, b| {
                first(a).is_some_and(|own| own.waiting.len() == 1) && b.friend_requests() == 1
            }),
        }
    }
    let notice = two.state.notice.clone().unwrap();
    assert_eq!(notice, "ada wants to be your friend");
    settle(&mut two);
    click(&mut two, "PUT-id-ada");
    wait_both(&mut one, &mut two, "friends", |a, b| {
        let are = |app: &App| first(app).is_some_and(|own| own.friends.len() == 1);
        are(a) && are(b) && b.friend_requests() == 0
    });
}

#[test]
fn a_server_can_have_accounts() {
    use crate::accounts::{Accounts, Joining, Need, tests::Fake};
    let fake = Fake::start();
    let server = RoomServer::start_with("127.0.0.1:0".parse().unwrap(), |at| fake.entry(at));
    let (_dir, owner) = folder_with("one\n");
    let (ada, mut owner) = window_for(owner, &server, "Ada");
    owner.update(|app, _| app.create_room(true));
    let wants = Some(Need::SignIn(fake.address.clone()));
    wait(&mut owner, "the question", |app| {
        app.online.needs() == wants
    });
    settle(&mut owner);
    assert!(owner.find("sign-in").is_some());
    let signs_in = |rt: &mut Runtime<App>, dir: &tempfile::TempDir, name: &str| {
        fake.sign_in(&Accounts::new(dir.path()), name);
        rt.update(|app, _| app.has_signed_in(Ok(())));
    };
    signs_in(&mut owner, &ada, "ada");
    wait(&mut owner, "the room", |app| in_room(app) == Some(1));
    let joining = |app: &App| app.online.joining();
    wait(&mut owner, "who can join", |app| {
        joining(app) == Some(Joining::Accounts)
    });

    let (bob, mut guest) = window_for(open(&[]), &server, "Ada");
    let link = owner.state.invitation().unwrap();
    guest.update(|app, _| app.ask_join(&link));
    click(&mut guest, "prompt-accept");
    wait(&mut guest, "the question", |app| {
        app.online.needs() == wants && in_room(app).is_none()
    });
    signs_in(&mut guest, &bob, "bob");
    wait_both(&mut owner, &mut guest, "the guest", |a, b| {
        in_room(a) == Some(2) && in_room(b) == Some(2)
    });
    // The name says something else, but the account doesn't.
    wait_both(&mut owner, &mut guest, "the account", |a, _| {
        a.online.account_names() == ["bob"]
    });

    // One account can be limited to reading, which is kept for the folder.
    let writes = |app: &App| app.online.room.as_ref().unwrap().writes;
    assert!(writes(&guest.state));
    settle(&mut owner);
    click(&mut owner, "room-writes-1");
    wait_both(&mut owner, &mut guest, "only reading", |_, b| !writes(b));
    let kept = || fs::read_to_string(ada.path().join("online/writers.json")).unwrap();
    assert!(kept().contains(r#""id-bob": false"#));
    settle(&mut owner);
    click(&mut owner, "room-writes-1");
    wait_both(&mut owner, &mut guest, "writing", |_, b| writes(b));
    assert!(!kept().contains("bob"), "the same as for everybody");

    // The owner can also choose on the web page who may enter.
    fake.set_access("friends");
    wait(&mut owner, "the change there", |app| {
        joining(app) == Some(Joining::Friends)
    });
    settle(&mut owner);
    click(&mut owner, "joining-1");
    wait(&mut owner, "the change back", |app| {
        joining(app) == Some(Joining::Accounts)
    });

    // Friends get an invitation that only their computers can read.
    let (eve, mut friend) = window_for(open(&[]), &server, "Eve");
    signs_in(&mut friend, &eve, "eve");
    wait_both(&mut owner, &mut friend, "the friend", |a, _| {
        let mut friends = a.online.friends.values().flat_map(|own| &own.friends);
        friends.any(|own| own.username == "eve")
    });
    settle(&mut owner);
    assert!(owner.find("invite-id-bob").is_none(), "bob is here already");
    click(&mut owner, "invite-id-eve");
    wait(&mut owner, "the question", |app| {
        app.prompt == Some(Prompt::InviteFriend)
    });
    let about = owner.state.online.inviting.as_ref().unwrap().about();
    let codes: Vec<_> = friend.state.online.codes.values().cloned().collect();
    assert!(codes.len() == 1 && about.contains(&codes[0]), "{about}");
    settle(&mut owner);
    click(&mut owner, "prompt-accept");
    wait_both(&mut owner, &mut friend, "the invitation", |_, b| {
        b.online.invitations.len() == 1
    });
    assert_eq!(friend.state.online.invitations[0].from.username, "ada");
    friend.update(|app, _| app.online.pane.set_open(true));
    settle(&mut friend);
    let room = friend.state.online.invitations[0].invite.room.clone();
    click(&mut friend, &format!("take-{room}"));
    assert!(friend.state.online.invited_by.is_some());
    settle(&mut friend);
    click(&mut friend, "prompt-accept");
    wait_both(&mut owner, &mut friend, "the friend in the room", |a, b| {
        in_room(a) == Some(3) && in_room(b) == Some(3)
    });
    // They know each other now, so nobody is asked again.
    let kept = |dir: &tempfile::TempDir, id: &str| {
        let kept = fs::read_to_string(dir.path().join("online/computers.json")).unwrap();
        kept.contains(id)
    };
    wait(&mut friend, "the key", |_| kept(&eve, "id-ada"));
    assert!(kept(&ada, "id-eve"));
    owner.update(|app, _| app.notice = None);
    let again = owner.state.online.room.as_ref().unwrap().invited["id-eve"].clone();
    owner.update(|app, _| app.invite_friend(again));
    wait(&mut owner, "the second one", |app| {
        assert!(app.prompt.is_none());
        app.notice
            .as_ref()
            .is_some_and(|own| own.contains("eve has"))
    });
    drop(friend);
    wait_both(&mut owner, &mut guest, "two again", |a, _| {
        in_room(a) == Some(2)
    });

    // Another person without an account only gets in if the owner says so.
    let (_eve, mut other) = window_for(open(&[]), &server, "Eve");
    other.update(|app, _| app.ask_join(&link));
    click(&mut other, "prompt-accept");
    wait_both(&mut owner, &mut other, "the refusal", |_, b| {
        b.online.needs() == wants && b.online.why().contains("account")
    });
    owner.update(|app, _| app.set_joining(Joining::Anyone));
    wait(&mut owner, "the change", |app| {
        joining(app) == Some(Joining::Anyone)
    });
    // It would try again by itself, but only after a while.
    for _ in 0..50 {
        other.update(|app, _| app.has_signed_in(Ok(())));
        for _ in 0..40 {
            owner.frame(1.0 / 60.0);
            other.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(5));
        }
        if in_room(&other.state).is_some_and(|count| count >= 2) {
            break;
        }
    }
    assert!(in_room(&other.state).is_some_and(|count| count >= 2));

    // Closing the room makes the accounts forget it.
    assert_eq!(fake.count_rooms(), 1);
    owner.update(|app, tx| app.run(kod_core::command::Command::LeaveRoom, tx));
    wait(&mut owner, "the end", |app| {
        app.online.room.is_none() && fake.count_rooms() == 0
    });
}
