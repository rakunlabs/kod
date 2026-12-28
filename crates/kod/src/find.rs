//! Finding text in the active document.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use kod_core::command::Command;
use kod_core::search::{self, Options, Query, Replacement};
use rune::{El, Icon, Key, KeyEvent, Mods, TextDecoration, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    ControlSize, FindBar, FindBarAppearance, IconButton, IconButtonVariant, Kit, TextInput,
};

use crate::app::{App, Doc, DocId, Message, Prompt, START_KEY, editor_key};
use crate::modes::Search;
use crate::view::shortcut;

/// The key of what holds the find bar.
pub const PLACE: &str = "find-place";
const FIND_KEY: &str = "find";
const REPLACE_KEY: &str = "replace";
/// The same for the whole folder.
pub const FOLDER_REPLACE_KEY: &str = "folder-replace";
const WIDTH: f32 = 460.0;

static REPLACE: Icon = Icon {
    name: "kod-replace",
    view: 16.0,
    body: r#"<path d="M2.5 2.5H7.5V7.5H2.5ZM9 5H11.5V8M9.5 6.5L11.5 8.5L13.5 6.5M8.5 10.5H13.5V13.5H8.5Z" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};
static REPLACE_ALL: Icon = Icon {
    name: "kod-replace-all",
    view: 16.0,
    body: r#"<path d="M1.5 1.5H5.5V5.5H1.5ZM1.5 8.5H5.5V12.5H1.5ZM7.5 3.5H11.5V7M9.5 5.5L11.5 7.5L13.5 5.5M9.5 9.5H14.5V14.5H9.5Z" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};
static CLOSED: Icon = Icon {
    name: "kod-replace-closed",
    view: 16.0,
    body: r#"<path d="M6 4L10 8L6 12" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};
static OPEN: Icon = Icon {
    name: "kod-replace-open",
    view: 16.0,
    body: r#"<path d="M4 6L8 10L12 6" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};

#[derive(Default)]
pub struct Find {
    pub open: bool,
    pub query: TextEdit,
    /// Also for searching the folder.
    pub options: Options,
    pub replacing: bool,
    pub replacement: TextEdit,
    /// Set while searching with `/` in Vim or Helix.
    pub search: Option<Search>,
    /// The direction of the last such search.
    pub backward: bool,
    /// What replacing in the folder would do, while kod asks about it.
    pub plan: Vec<Replacement>,
    /// The query is not a regular expression.
    mistake: bool,
    /// Matches in the active document, up to date after [`App::sync_find`].
    pub matches: Vec<Range<usize>>,
    /// What `matches` was computed from.
    source: Option<(DocId, u64, String, Options)>,
}

impl App {
    pub fn open_find(&mut self, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let selected = doc.edit.selected();
        if !selected.is_empty() && !selected.contains('\n') {
            self.find.query = TextEdit::new(selected);
        }
        let end = self.find.query.text.len();
        self.find.query.set_selection(0, end);
        self.show_find(tx);
    }

    pub fn show_find(&mut self, tx: &mut Tx) {
        self.find.open = true;
        tx.focus_when_shown(FIND_KEY, false);
    }

    pub fn open_replace(&mut self, tx: &mut Tx) {
        self.open_find(tx);
        self.find.replacing = self.find.open;
    }

    pub fn run_find(&mut self, command: Command, tx: &mut Tx) {
        let options = &mut self.find.options;
        match command {
            Command::FindCase => options.case = !options.case,
            Command::FindWord => options.word = !options.word,
            Command::FindRegex => options.regex = !options.regex,
            Command::ReplaceAll if self.is_searching_folder() => return self.plan_replace(),
            Command::ReplaceAll => return self.replace_all(),
            _ => return,
        }
        if self.is_searching_folder() {
            self.update_picker();
        } else {
            self.find_typed(tx);
        }
    }

    /// Replaces the selected match and goes to the next one. If none is selected, only goes there.
    fn replace_one(&mut self, tx: &mut Tx) {
        self.sync_find();
        let Some(index) = self.current_match() else {
            return self.step_find(true, tx);
        };
        let found = self.find.matches[index].clone();
        let query = Query::new(&self.find.query.text, self.find.options);
        let (Ok(Some(query)), Some(doc)) = (query, self.active_doc()) else {
            return;
        };
        let with = &self.find.replacement.text;
        let new = query.replacement(&doc.edit.text, &found, with);
        let id = doc.id;
        if let Some(doc) = self.doc_mut(id) {
            doc.show_long_lines();
            doc.edit.insert(&new);
            doc.changed();
        }
        self.sync_find();
        let after = found.start + new.len() + usize::from(found.is_empty());
        self.show_match_from(after, tx);
    }

    fn replace_all(&mut self) {
        self.sync_find();
        let query = Query::new(&self.find.query.text, self.find.options);
        let (Ok(Some(query)), Some(doc)) = (query, self.active_doc()) else {
            return;
        };
        let (id, old, focus) = (doc.id, &doc.edit.text, doc.edit.focus);
        let (mut new, mut done, mut caret) = (String::with_capacity(old.len()), 0, None);
        for found in &self.find.matches {
            if caret.is_none() && focus < found.end {
                caret = Some(new.len() + focus.min(found.start) - done);
            }
            new.push_str(&old[done..found.start]);
            new.push_str(&query.replacement(old, found, &self.find.replacement.text));
            done = found.end;
        }
        let caret = caret.unwrap_or(new.len() + focus - done);
        new.push_str(&old[done..]);
        if new == *old {
            return;
        }
        if let Some(doc) = self.doc_mut(id) {
            doc.set_text(&new, caret);
        }
    }

    /// Finds what replacing in the folder would do, to ask about it.
    pub fn plan_replace(&mut self) {
        let Some(picker) = &self.picker else { return };
        let query = Query::new(&picker.query.text, self.find.options);
        let (Ok(Some(query)), Some(root)) = (query, self.root.clone()) else {
            return;
        };
        let docs = self.docs.iter().filter(|doc| doc.viewer.is_none());
        let open = docs.filter_map(|doc| Some((doc.path.clone()?, doc.edit.text.clone())));
        let open = open.collect();
        let with = self.find.replacement.text.clone();
        // Another search, or closing the window, makes this one outdated.
        let current = Arc::clone(&self.search_generation);
        let generation = current.load(Ordering::Relaxed);
        self.spawn(move || {
            let cancelled = || current.load(Ordering::Relaxed) != generation;
            let plan = search::plan_replace(&root, &query, &with, &open, cancelled);
            Message::ReplacePlanned { generation, plan }
        });
    }

    pub fn replace_planned(&mut self, generation: u64, plan: Vec<Replacement>) {
        let current = self.search_generation.load(Ordering::Relaxed) == generation;
        if current && self.prompt.is_none() && !plan.is_empty() {
            self.find.plan = plan;
            self.prompt = Some(Prompt::Replace);
        }
    }

    /// Replaces in the open files in the editor, and in the others on disk.
    pub fn replace_planned_files(&mut self, tx: &mut Tx) {
        let (mut closed, mut errors) = (Vec::new(), Vec::new());
        for change in std::mem::take(&mut self.find.plan) {
            let mut docs = self.docs.iter_mut();
            let is_same =
                |doc: &&mut Doc| doc.viewer.is_none() && doc.path.as_ref() == Some(&change.path);
            match docs.find(is_same) {
                Some(doc) if doc.edit.text == change.old => {
                    doc.set_text(&change.new, doc.edit.focus);
                }
                Some(doc) => errors.push(format!("{} has changed, so try again", doc.name())),
                None => closed.push(change),
            }
        }
        self.close_picker(tx);
        self.spawn(move || {
            let mut written = Vec::new();
            for change in closed {
                match search::replace_in_file(&change) {
                    Ok(()) => written.push(change.path),
                    Err(e) => errors.push(e),
                }
            }
            Message::Replaced { written, errors }
        });
    }

    pub fn replaced(&mut self, written: &[PathBuf], errors: &[String]) {
        self.tell_changed(written);
        if !errors.is_empty() {
            self.notice = Some(errors.join("\n"));
        }
        self.refresh_git();
    }

    pub fn close_find(&mut self, tx: &mut Tx) {
        if self.find.search.is_some() {
            return self.end_search(false, tx);
        }
        self.find.open = false;
        self.focus_editor(tx);
    }

    /// Finds the matches again if the query or the document changed. Returns whether they did.
    pub fn sync_find(&mut self) -> bool {
        let Some(doc) = self.active_doc() else {
            return self.find.source.take().is_some();
        };
        let (id, revision, query) = (doc.id, doc.edit.content_revision(), &self.find.query.text);
        let options = self.find.options;
        if let Some((old_id, old_revision, old_query, old_options)) = &self.find.source
            && (*old_id, *old_revision, *old_options) == (id, revision, options)
            && old_query == query
        {
            return false;
        }
        let found = Query::new(query, options);
        let mistake = found.is_err();
        let found = found.ok().flatten();
        let matches = found.map(|query| query.find_all(&doc.edit.text));
        self.find.source = Some((id, revision, query.clone(), options));
        self.find.mistake = mistake;
        self.find.matches = matches.unwrap_or_default();
        true
    }

    /// As [`Self::sync_find`], but only while the matches are shown.
    pub fn sync_shown_find(&mut self) -> bool {
        self.find.open && self.sync_find()
    }

    /// The index of the match that is selected in the document.
    pub fn current_match(&self) -> Option<usize> {
        let (start, end) = self.active_doc()?.edit.range();
        let index = self
            .find
            .matches
            .binary_search_by_key(&start, |found| found.start)
            .ok()?;
        (self.find.matches[index].end == end).then_some(index)
    }

    /// Shows the first match from the start of the selection on, as the query is typed.
    pub fn find_typed(&mut self, tx: &mut Tx) {
        self.sync_find();
        if let Some(doc) = self.active_doc() {
            self.show_match_from(doc.edit.range().0, tx);
        }
    }

    pub fn step_find(&mut self, forward: bool, tx: &mut Tx) {
        self.sync_find();
        let Some(doc) = self.active_doc() else { return };
        let (start, end) = doc.edit.range();
        if forward {
            // A pattern can match nothing at all, as `^` does.
            let stuck = start == end && self.current_match().is_some();
            self.show_match_from(end + usize::from(stuck), tx);
        } else {
            let before = self
                .find
                .matches
                .iter()
                .rev()
                .find(|found| found.end <= start && found.start < start);
            self.show_match(before.or(self.find.matches.last()).cloned(), tx);
        }
    }

    fn show_match_from(&mut self, from: usize, tx: &mut Tx) {
        let next = self.find.matches.iter().find(|found| found.start >= from);
        self.show_match(next.or(self.find.matches.first()).cloned(), tx);
    }

    fn show_match(&mut self, found: Option<Range<usize>>, tx: &mut Tx) {
        let (Some(found), Some(id)) = (found, self.active) else {
            return;
        };
        if let Some(doc) = self.doc_mut(id) {
            doc.show_long_lines();
            doc.edit.clear_extra_carets();
            doc.edit.set_selection(found.start, found.end);
            doc.hide_long_lines();
            // The caret is at the end, so showing that could leave the start out of view.
            tx.scroll_center_unless_visible_in_instant(editor_key(id), START_KEY);
        }
    }
}

fn with_shortcut(command: Command) -> String {
    format!("{} ({})", command.title(), shortcut(command))
}

/// The buttons for how to search.
pub fn option_buttons(options: Options, k: &Kit) -> [El; 3] {
    let button = |label: &'static str, on: bool, command: Command| {
        let color = if on { k.c.text_accent } else { k.c.text_muted };
        let mut label = text(label).font(k.ty.small_medium).color(color);
        if command == Command::FindWord {
            label = label.text_decorations(vec![TextDecoration::underline(0..2)]);
        }
        let button = row()
            .key(command.id())
            .role("button")
            .label(command.title())
            .help(with_shortcut(command))
            .checked(on)
            .size(24.0, 22.0)
            .center()
            .hover(k.c.hover)
            .preserve_focus_on_press(true)
            .on_press(move |app: &mut App, tx: &mut Tx| app.run_find(command, tx))
            .child(label);
        if on { button.fill(k.c.pressed) } else { button }
    };
    [
        button("Aa", options.case, Command::FindCase),
        button("ab", options.word, Command::FindWord),
        button(".*", options.regex, Command::FindRegex),
    ]
}

fn icon(glyph: &'static Icon, label: String) -> IconButton {
    IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(label)
}

pub fn replace_toggle(open: bool, k: &Kit) -> El {
    icon(
        if open { &OPEN } else { &CLOSED },
        "Show or Hide Replace".into(),
    )
    .on_press(|app: &mut App| app.find.replacing = !app.find.replacing)
    .build(k)
}

/// The replacement for the whole folder.
pub fn folder_replace(app: &App, any: bool, k: &Kit) -> El {
    let input = TextInput::new(&app.find.replacement)
        .label("Replace")
        .placeholder("Replace")
        .width(None)
        .on_edit(|app: &mut App| &mut app.find.replacement)
        .build(k)
        .key(FOLDER_REPLACE_KEY);
    let all = icon(&REPLACE_ALL, with_shortcut(Command::ReplaceAll))
        .disabled(!any)
        .on_press(|app: &mut App, _: &mut Tx| app.plan_replace())
        .build(k)
        .key("folder-replace-all");
    row()
        .w_full()
        .gap(6.0)
        .center_y()
        // As wide as the button that shows this.
        .child(el().w(24.0))
        .child(row().grow(1.0).min_w(0.0).child(input))
        .child(all)
}

pub fn bar(app: &App, k: &Kit) -> El {
    let find = &app.find;
    let mut bar = FindBar::new(&find.query)
        .appearance(FindBarAppearance::Inline)
        .placeholder("Find")
        .show_search_icon(false)
        .options(option_buttons(find.options, k))
        .matches(app.current_match(), find.matches.len())
        .on_edit(|app: &mut App| &mut app.find.query)
        .on_change(|app: &mut App, tx| app.find_typed(tx))
        .on_step(|app: &mut App, forward, tx| app.step_find(forward, tx))
        .on_key(|app: &mut App, event: &KeyEvent, tx| {
            if app.find.search.is_some() && event.key == Key::Enter {
                app.end_search(true, tx);
                return true;
            }
            let to_replacement =
                app.find.replacing && event.key == Key::Tab && event.mods == Mods::NONE;
            if to_replacement {
                tx.focus(REPLACE_KEY, false);
            }
            to_replacement
        })
        .on_close(|app: &mut App, tx| app.close_find(tx));
    if find.mistake {
        bar = bar.status_text("Not a valid pattern");
    }
    let toggle = replace_toggle(find.replacing, k).key("find-toggle");
    let mut rows = col().grow(1.0).min_w(0.0).child(bar.build(k).key(FIND_KEY));
    if find.replacing {
        let none = find.matches.is_empty();
        let input = TextInput::new(&find.replacement)
            .label("Replace")
            .placeholder("Replace")
            .plain()
            .width(None)
            .on_edit(|app: &mut App| &mut app.find.replacement)
            .on_key(|app: &mut App, event: &KeyEvent, tx| {
                match (&event.key, event.mods) {
                    (Key::Enter, Mods::NONE) => app.replace_one(tx),
                    (Key::Escape, Mods::NONE) => app.close_find(tx),
                    (Key::Tab, Mods::SHIFT) => tx.focus(FIND_KEY, false),
                    _ => return false,
                }
                true
            })
            .build(k)
            .key(REPLACE_KEY);
        let one = icon(&REPLACE, "Replace (Enter)".into())
            .disabled(none)
            .on_press(|app: &mut App, tx: &mut Tx| app.replace_one(tx))
            .build(k)
            .key("replace-one");
        let all = icon(&REPLACE_ALL, with_shortcut(Command::ReplaceAll))
            .disabled(none)
            .on_press(|app: &mut App, _: &mut Tx| app.replace_all())
            .build(k)
            .key("replace-all");
        rows = rows.child(
            row()
                .w_full()
                .px(8.0)
                .py(4.0)
                .gap(4.0)
                .center_y()
                .child(row().grow(1.0).min_w(0.0).child(input))
                .child(one)
                .child(all),
        );
    }
    row()
        .key(PLACE)
        .pin(None, Some(8.0), Some(20.0), None)
        .w(WIDTH)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_base)
        .child(row().py(6.0).px(2.0).child(toggle))
        .child(rows)
}
