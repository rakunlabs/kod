use std::fs;
use std::path::Path;
use std::time::Duration;

use rune::{Env, Key, KeyEvent, Mods, Runtime};

use crate::app::{App, Prompt};
use crate::build;

fn open(paths: &[&Path]) -> Runtime<App> {
    let app = App::new(paths.iter().map(|path| path.to_path_buf()).collect(), None);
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
    for _ in 0..500 {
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
    press(&mut rt, Key::Function(5), Mods::NONE);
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
            .clone()
            .unwrap();
        assert!(
            rune_highlights::Lang::from_name(&highlight).is_some(),
            "{highlight}"
        );
    }
}
