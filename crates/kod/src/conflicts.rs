//! Choosing between two versions where git could not put them together: colors and buttons in the
//! text, and both versions side by side above it.

use std::rc::Rc;

use kod_core::command::Command;
use kod_core::conflict::{self, Conflict, Line, Row, Take, Versions, take_all};
use rune::{El, LineFill, Tx, col, el, row, text};
use rune_kit::syntax::{Highlight, SyntaxTheme};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit};

use crate::app::{App, Doc, DocId};
use crate::colors;
use crate::guides::{PAD_X, PAD_Y};
use crate::history::{NEWER, OLDER};
use crate::keys;

/// Larger texts are not shown side by side.
const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Longer lines are cut there. The text itself has all of them.
const MAX_LINE: usize = 1000;
const BAR: f32 = 32.0;
const TITLE_GAP: f32 = 24.0;
const LIST: &str = "versions-list";

/// The conflicts in a document.
#[derive(Default)]
pub struct Conflicts {
    revision: Option<u64>,
    found: Vec<Conflict>,
    shown: Option<Rc<Shown>>,
    /// The first one was shown when the file was opened.
    visited: bool,
}

struct Shown {
    revision: u64,
    versions: Versions,
    colors: [Rc<[Highlight]>; 2],
}

impl Conflicts {
    pub fn copy(&mut self, from: &Self) -> bool {
        let other = self.revision != from.revision;
        if other {
            self.revision = from.revision;
            self.found.clone_from(&from.found);
        }
        other
    }

    pub fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.found.len()
    }

    #[cfg(test)]
    pub fn has_versions(&self) -> bool {
        self.shown.is_some()
    }
}

impl App {
    /// Looks for conflicts in the active document when its text is new.
    pub fn sync_conflicts(&mut self, tx: &mut Tx) -> bool {
        let staged = self.stage_resolved();
        let wanted = self.config.settings.merge_versions;
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return staged;
        };
        let revision = doc.edit.content_revision();
        let is_new = doc.conflicts.revision != Some(revision);
        if is_new {
            doc.conflicts.revision = Some(revision);
            doc.conflicts.found = conflict::find(&doc.edit.text);
        }
        if doc.conflicts.is_empty() {
            return doc.conflicts.shown.take().is_some() || staged || is_new;
        }
        let wanted = wanted && doc.edit.text.len() <= MAX_BYTES;
        let known = doc.conflicts.shown.as_ref().map(|shown| shown.revision);
        // Coloring both for each letter that is typed would slow typing down.
        let ready = doc.rest.1 == Some(revision);
        if wanted && known != Some(revision) && ready {
            let versions = conflict::versions(&doc.edit.text, &doc.conflicts.found);
            let color = |at: usize| colors::highlight(doc.language.as_ref(), &versions.texts[at]);
            let colors = [color(0), color(1)];
            doc.conflicts.shown = Some(Rc::new(Shown {
                revision,
                versions,
                colors,
            }));
        } else if !is_new {
            return staged;
        }
        if !doc.conflicts.visited && (ready || !wanted) {
            doc.conflicts.visited = true;
            if doc.edit.focus == 0 {
                self.show_conflict(0, tx);
            }
        }
        true
    }

    /// Whether git still waits for a file, although nothing in it is left to choose.
    fn is_resolved(&self, doc: &Doc) -> bool {
        doc.viewer.is_none() && doc.conflicts.is_empty() && self.git_waits_for(doc)
    }

    /// Saves the file and tells git that its conflicts are resolved.
    fn resolve(&mut self, tx: &mut Tx) {
        if let Some(id) = self.active {
            self.save(id, tx);
            self.scm.resolving = Some(id);
        }
    }

    fn stage_resolved(&mut self) -> bool {
        let Some(id) = self.scm.resolving else {
            return false;
        };
        if self.doc(id).is_some_and(Doc::is_saving) {
            return false;
        }
        self.scm.resolving = None;
        // Saving may have failed, or something was typed since.
        let doc = self.doc(id);
        if doc.is_some_and(|doc| !doc.dirty && doc.conflicts.is_empty()) {
            self.stage_doc(id);
        }
        true
    }

    pub fn can_run_conflicts(&self) -> bool {
        let doc = self.active_doc();
        doc.is_some_and(|doc| doc.viewer.is_none() && !doc.conflicts.is_empty())
    }

    pub fn run_conflicts(&mut self, command: Command, tx: &mut Tx) {
        let Some(doc) = self.active_doc().filter(|_| self.can_run_conflicts()) else {
            self.notice = Some("There are no conflicts in this file".into());
            return;
        };
        let (caret, found) = (doc.edit.focus, &doc.conflicts.found);
        let here = found
            .iter()
            .position(|c| c.range.contains(&caret))
            .or_else(|| found.iter().position(|c| c.range.start > caret))
            .unwrap_or(0);
        match command {
            Command::NextConflict => {
                let next = found.iter().position(|c| c.range.start > caret);
                self.show_conflict(next.unwrap_or(0), tx);
            }
            Command::PreviousConflict => {
                let last = found.len() - 1;
                let before = found.iter().rposition(|c| c.range.start < caret);
                self.show_conflict(before.unwrap_or(last), tx);
            }
            Command::TakeCurrent => self.take_version(here, Take::Current, None, tx),
            Command::TakeIncoming => self.take_version(here, Take::Incoming, None, tx),
            Command::TakeBoth => self.take_version(here, Take::Both, None, tx),
            Command::ToggleVersions => {
                self.change_setting("merge_versions", !self.config.settings.merge_versions);
            }
            _ => {}
        }
    }

    fn show_conflict(&mut self, index: usize, tx: &mut Tx) {
        let Some(doc) = self.active_doc() else { return };
        let Some(start) = doc.conflicts.found.get(index).map(|c| c.range.start) else {
            return;
        };
        let rows = doc.conflicts.shown.iter();
        let mut rows = rows.flat_map(|shown| &shown.versions.rows);
        if let Some(at) = rows.position(|row| *row == Row::Title(index)) {
            // Some lines above it stay in view.
            let y = at.saturating_sub(2) as f32 * self.config.style.line_height;
            tx.scroll_to_instant(LIST, 0.0, y);
        }
        self.show_bytes(doc.id, start..start, tx);
    }

    /// `revision` is the text that the button was for. In another one, the conflict with the same
    /// index can be the next.
    fn take_version(&mut self, index: usize, take: Take, revision: Option<u64>, tx: &mut Tx) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        if revision.is_some_and(|revision| revision != doc.edit.content_revision()) {
            return;
        }
        let found = conflict::find(&doc.edit.text);
        let Some(conflict) = found.get(index) else {
            return;
        };
        let new = conflict.taken(&doc.edit.text, take);
        let start = conflict.range.start;
        doc.show_long_lines();
        doc.edit.clear_extra_carets();
        doc.edit.set_selection(start, conflict.range.end);
        doc.edit.insert(&new);
        doc.edit.set_caret(start);
        doc.changed();
        self.focus_editor(tx);
    }

    fn take_versions(&mut self, take: Take, tx: &mut Tx) {
        let Some(doc) = self.active.and_then(|id| self.doc_mut(id)) else {
            return;
        };
        let found = conflict::find(&doc.edit.text);
        let new = take_all(&doc.edit.text, &found, take);
        let start = found.first().map_or(0, |conflict| conflict.range.start);
        doc.set_text(&new, start);
        self.focus_editor(tx);
    }
}

fn button(label: &str, key: String, k: &Kit, act: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(move |app: &mut App, tx: &mut Tx| act(app, tx))
        .build(k)
        .key(key)
}

/// The colors of both versions in the text.
pub fn fills(doc: &Doc, k: &Kit) -> Vec<LineFill> {
    if doc.conflicts.revision != Some(doc.edit.content_revision()) {
        return Vec::new();
    }
    let found = doc.conflicts.found.iter();
    let fills = found.flat_map(|conflict| {
        let [current, incoming] = conflict.sides.clone();
        let parts = [
            // The marks belong to the version next to them.
            (conflict.range.start..current.end, k.c.success.fg),
            (incoming.start..conflict.range.end, k.c.info.fg),
        ];
        parts.map(|(range, color)| {
            // The start of the next line is not a part of it.
            let end = range.end.saturating_sub(1).max(range.start);
            LineFill::new(range.start, end)
                .bg(color.alpha(0.13))
                .radius(0.0)
        })
    });
    fills.collect()
}

/// The buttons at the start of each conflict.
pub fn buttons(app: &App, doc: &Doc, lines: &[usize], k: &Kit) -> Vec<El> {
    if doc.conflicts.revision != Some(doc.edit.content_revision()) {
        return Vec::new();
    }
    let (style, revision) = (app.config.style, doc.conflicts.revision);
    let found = doc.conflicts.found.iter().enumerate();
    let buttons = found.filter_map(|(index, conflict)| {
        let start = conflict.range.start;
        if !lines.contains(&doc.line_at(start)) {
            return None;
        }
        let end = conflict.sides[0].start;
        let end = doc.edit.text[..end].trim_end_matches(['\n', '\r']).len();
        let [x, y] = doc.position(end, style)?;
        let button = |take: Take, label: &'static str| {
            row()
                .key(format!("take-{take:?}-{index}"))
                .role("button")
                .label(label)
                .h_full()
                .px(6.0)
                .center_y()
                .cursor(rune::Cursor::Pointer)
                .hover(k.c.hover)
                .on_press(move |app: &mut App, tx: &mut Tx| {
                    app.take_version(index, take, revision, tx)
                })
                .child(text(label).font(k.ty.small).color(k.c.text_base).nowrap())
        };
        Some(
            row()
                .key(format!("conflict-{index}"))
                .pin(Some(PAD_X + x + TITLE_GAP), Some(PAD_Y + y), None, None)
                .h(style.line_height)
                .child(button(Take::Current, "Take Current"))
                .child(button(Take::Incoming, "Take Incoming"))
                .child(button(Take::Both, "Take Both")),
        )
    });
    buttons.collect()
}

/// What is above the text of a file with conflicts. `room` is the height of the window's middle.
pub fn panel(app: &App, doc: &Doc, room: f32, syntax: SyntaxTheme, k: &Kit) -> Option<El> {
    let resolved = app.is_resolved(doc);
    if doc.viewer.is_some() || (doc.conflicts.is_empty() && !resolved) {
        return None;
    }
    let line = || el().w_full().h(1.0).fill(k.c.border_base).a11y_hidden();
    let label = |label: String| {
        text(label)
            .font(k.ty.small)
            .color(k.c.text_base)
            .truncate()
            .min_w(0.0)
    };
    let bar = row()
        .key("conflict-bar")
        .w_full()
        .h(BAR)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .fill(k.c.bg_deep);
    if resolved {
        let bar = bar
            .child(label("No conflicts are left in this file".into()).px(4.0))
            .child(el().grow(1.0))
            .child(button("Save and Stage", "resolve".into(), k, App::resolve));
        return Some(col().key("conflicts").w_full().child(bar).child(line()));
    }
    let step = |glyph, command: Command| {
        IconButton::new(glyph)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help(keys::title(command))
            .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
            .build(k)
            .key(command.id())
    };
    let count = match doc.conflicts.found.len() {
        1 => "1 conflict".to_owned(),
        count => format!("{count} conflicts"),
    };
    let wanted = app.config.settings.merge_versions;
    let toggle = if wanted {
        "Hide Versions"
    } else {
        "Show Versions"
    };
    let all = |label, key: &str, take| {
        button(label, key.to_owned(), k, move |app, tx| {
            app.take_versions(take, tx);
        })
    };
    let bar = bar
        .child(step(&OLDER, Command::PreviousConflict))
        .child(step(&NEWER, Command::NextConflict))
        .child(label(count).color(k.c.warning.fg).px(4.0))
        .child(el().grow(1.0))
        .child(all("Take All Current", "all-current", Take::Current))
        .child(all("Take All Incoming", "all-incoming", Take::Incoming))
        .child(button(toggle, "versions-toggle".into(), k, |app, tx| {
            app.run(Command::ToggleVersions, tx);
        }));
    let shown = doc.conflicts.shown.as_ref().filter(|_| wanted);
    let versions = shown.map(|shown| {
        let height = (room * 0.38).max(120.0);
        col()
            .key("versions")
            .w_full()
            .child(line())
            .child(list(app, doc.id, shown, height, syntax, k))
    });
    Some(
        col()
            .key("conflicts")
            .w_full()
            .child(bar)
            .children(versions)
            .child(line().key("conflicts-line")),
    )
}

/// Both versions, line by line.
fn list(app: &App, id: DocId, shown: &Rc<Shown>, height: f32, syntax: SyntaxTheme, k: &Kit) -> El {
    let doc = app.doc(id);
    let names: Vec<_> = doc
        .into_iter()
        .flat_map(|doc| &doc.conflicts.found)
        .map(|conflict| conflict.names.clone())
        .collect();
    let (own, kit, style) = (Rc::clone(shown), k.clone(), app.config.style);
    let rows = col()
        .key("versions-rows")
        .w_full()
        .virtual_rows(
            shown.versions.rows.len(),
            style.line_height,
            |_: &App, at| format!("version-{at}").into(),
            move |_: &App, at| match &own.versions.rows[at] {
                Row::Title(index) => title(
                    *index,
                    names.get(*index),
                    own.revision,
                    style.line_height,
                    &kit,
                ),
                Row::Lines { conflict, sides } => {
                    let half = |side: usize| {
                        let line = sides[side].as_ref();
                        half(&own, side, line, conflict.is_some(), style, &syntax, &kit)
                    };
                    let line = row().w_full().h(style.line_height);
                    let line = line.child(half(0)).child(edge(&kit)).child(half(1));
                    match *conflict {
                        Some(index) => line.on_press(move |app: &mut App, tx: &mut Tx| {
                            app.show_conflict(index, tx);
                        }),
                        None => line,
                    }
                }
            },
        )
        .virtual_rows_version(shown.revision);
    let list = col()
        .key(LIST)
        .w_full()
        .h(height)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(rows);
    k.scroll_bar(list)
}

fn edge(k: &Kit) -> El {
    el().w(1.0).h_full().fill(k.c.border_base).a11y_hidden()
}

fn title(index: usize, names: Option<&[String; 2]>, revision: u64, height: f32, k: &Kit) -> El {
    let half = |side: usize, what: &str, ink: rune::Color| {
        let name = names.map_or("", |names| &names[side]);
        let label = text(format!("{what}: {name}")).font(k.ty.small).color(ink);
        row()
            .grow(1.0)
            .flex_basis(0.0)
            .min_w(0.0)
            .h_full()
            .pl(12.0)
            .gap(4.0)
            .center_y()
            .fill(ink.alpha(0.2))
            .child(label.truncate().grow(1.0).min_w(0.0))
    };
    let take = |label: &'static str, take: Take| {
        row()
            .key(format!("version-{take:?}-{index}"))
            .role("button")
            .h_full()
            .px(8.0)
            .center_y()
            .hover(k.c.hover)
            .on_press(move |app: &mut App, tx: &mut Tx| {
                app.take_version(index, take, Some(revision), tx)
            })
            .child(text(label).font(k.ty.small).color(k.c.text_base).nowrap())
    };
    row()
        .w_full()
        .h(height)
        .child(half(0, "Current", k.c.success.fg).child(take("Take", Take::Current)))
        .child(edge(k))
        .child(
            half(1, "Incoming", k.c.info.fg)
                .child(take("Take", Take::Incoming))
                .child(take("Take Both", Take::Both)),
        )
}

fn half(
    shown: &Shown,
    side: usize,
    line: Option<&Line>,
    differs: bool,
    style: rune::TextStyle,
    syntax: &SyntaxTheme,
    k: &Kit,
) -> El {
    let half = row()
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .h_full()
        .clip_rounded(0.0);
    let Some(line) = line else {
        return half.fill(k.c.bg_deep);
    };
    let whole = &shown.versions.texts[side][line.range.clone()];
    let part = &whole[..whole.floor_char_boundary(MAX_LINE)];
    let (start, end) = (line.range.start, line.range.start + part.len());
    let colors = &shown.colors[side];
    let first = colors.partition_point(|(range, _)| range.end <= start);
    let near = colors[first..].iter();
    let near = near.take_while(|(range, _)| range.start < end);
    let near = near.map(|(range, paint)| {
        let range = range.start.max(start) - start..range.end.min(end) - start;
        (range, *paint)
    });
    let spans = syntax.spans(&near.collect::<Vec<_>>(), 0);
    let number = text((line.number + 1).to_string())
        .font(style)
        .color(k.c.text_faint)
        .nowrap();
    let color = [k.c.success.fg, k.c.info.fg][side];
    let half = if differs {
        half.fill(color.alpha(0.13))
    } else {
        half
    };
    half.child(
        row()
            .w(52.0)
            .shrink_by(0.0)
            .pr(12.0)
            .justify_end()
            .child(number),
    )
    .child(
        text(part.to_owned())
            .font(style)
            .color(k.c.text_base)
            .spans(spans)
            .nowrap(),
    )
}
