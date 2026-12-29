//! The path above the text: the folders, the file, and what the caret is in.

use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{Kit, file_icon};

use crate::app::{App, Doc, Place};
use crate::view::completion_kind;

const HEIGHT: f32 = 24.0;

pub fn bar(app: &App, doc: &Doc, k: &Kit) -> Option<El> {
    let path = doc
        .path
        .as_deref()
        .filter(|_| app.config.settings.breadcrumbs)?;
    let root = app.root.as_deref();
    let inside = root.and_then(|root| path.strip_prefix(root).ok());
    let folders = inside.unwrap_or(path).parent()?;
    let label = |name: String| text(name).font(k.ty.small).color(k.c.text_muted).nowrap();
    let mut crumbs = Vec::new();
    let mut id = String::new();
    for (index, folder) in folders.components().enumerate() {
        let name = folder.as_os_str().to_string_lossy().into_owned();
        if !id.is_empty() {
            id.push('/');
        }
        id += &name;
        let crumb = row().key(format!("crumb-{index}")).child(label(name));
        crumbs.push(match inside {
            Some(_) => {
                let id = id.clone();
                crumb
                    .role("button")
                    .on_press(move |app: &mut App, tx: &mut Tx| {
                        app.files.set_expanded(&id, true);
                        app.files.reveal(&id, tx);
                    })
            }
            None => crumb,
        });
    }
    let name = doc.name();
    crumbs.push(
        row()
            .key("crumb-file")
            .gap(5.0)
            .center_y()
            .child(icon(file_icon(&name), 14.0))
            .child(label(name)),
    );
    let encoding = doc.symbols.encoding;
    for symbol in doc.symbols.around(&doc.edit.text, doc.edit.focus) {
        let at = symbol.at;
        // The protocol numbers symbols and completions differently.
        let kind = match symbol.kind {
            6 | 9 | 12 => 3,
            7 | 8 => 5,
            13 => 6,
            2..=4 => 9,
            14 | 22 => 21,
            5 | 10 | 11 | 23 | 26 => 7,
            _ => 0,
        };
        let crumb = row()
            .key(format!("symbol-{}-{}", at.line, at.character))
            .role("button")
            .gap(3.0)
            .center_y()
            .on_press(move |app: &mut App, tx: &mut Tx| {
                let Some(id) = app.active else { return };
                app.remember_place();
                let range = kod_lsp::Range { start: at, end: at };
                app.show(id, Some(Place { range, encoding }), tx);
            })
            .child(completion_kind(kind, k))
            .child(label(symbol.name.clone()));
        crumbs.push(crumb);
    }
    let mut bar = row().key("crumbs").h_full().gap(6.0).center_y();
    for (index, crumb) in crumbs.into_iter().enumerate() {
        if index > 0 {
            let arrow = icon(k.glyph.caret_right, 12.0).color(k.c.text_faint);
            bar = bar.child(arrow.key(format!("arrow-{index}")));
        }
        bar = bar.child(crumb.shrink_by(0.0));
    }
    Some(
        col()
            .key("crumb-bar")
            .w_full()
            .h(HEIGHT)
            .px(12.0)
            .clip_rounded(0.0)
            .fill(k.c.page)
            .child(bar)
            .child(el().a11y_hidden()),
    )
}
