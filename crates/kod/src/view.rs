use std::path::Path;

use kod_core::command::Command;
use kod_core::wsl;
use kod_lang::{Indent, IndentStyle, Language};
use rune::{Cx, El, Keybind, Tx, col, row, text};
use rune_kit::code_editor::IndentStyle as EditorIndent;
use rune_kit::shell::{SplitView, TabItem, TabOrientation, TabStrip};
use rune_kit::{
    Button, ButtonVariant, CodeEditor, Dialog, FileNode, IconButton, IconButtonVariant, Kit, Tree,
    TreeItem, file_icon, root,
};

use crate::app::{App, Doc, Prompt, editor_key};

const TAB_BAR_HEIGHT: f32 = 40.0;
const STATUS_BAR_HEIGHT: f32 = 26.0;

pub fn view(app: &App, cx: &mut Cx<App>) -> El {
    let k = Kit::neutral(true);
    let mut layer = Vec::new();

    let mut main = col().key("main").w_full().h_full().fill(k.c.page);
    main = match app.active_doc() {
        Some(doc) => main
            .child(tabs(app, cx, &k, &mut layer))
            .child(editor(doc, cx, &k)),
        None => main.child(welcome(&k)),
    };

    let mut body = SplitView::new(main)
        .titlebar(false)
        .flat_main(true)
        .hide_sidebar_toggle();
    if app.root.is_some() {
        body = body.sidebar(
            &app.sidebar,
            |app: &mut App| &mut app.sidebar,
            sidebar(app, &k),
        );
    }

    let mut window = col()
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(col().w_full().grow(1.0).min_h(0.0).child(body.build(&k)));
    if let Some(notice) = &app.notice {
        window = window.child(notice_bar(notice, &k));
    }
    window = window.child(status_bar(app, &k));

    if let Some(prompt) = app.prompt {
        prompt_dialog(app, prompt, &k, &mut layer);
    }
    root(window, layer)
}

fn sidebar(app: &App, k: &Kit) -> El {
    let name = app.root.as_deref().map(folder_name).unwrap_or_default();
    let tree = Tree::new(
        |app: &App| &app.files,
        |app: &mut App| &mut app.files,
        FileNode::label,
    )
    .name("Files")
    .row(TreeItem::file)
    .on_open(|app: &mut App, id, tx| app.open_entry(id, tx))
    .open_on_click(true)
    .scroll_bar(true)
    .build(app, k)
    .grow(1.0)
    .min_h(0.0);
    col()
        .key("sidebar")
        .w_full()
        .h_full()
        .px(8.0)
        .py(8.0)
        .gap(6.0)
        .child(
            text(name)
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .px(8.0),
        )
        .child(tree)
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn tabs(app: &App, cx: &mut Cx<App>, k: &Kit, layer: &mut Vec<El>) -> El {
    let items = app.docs.iter().map(|doc| {
        let name = doc.name();
        let title = if doc.dirty {
            format!("● {name}")
        } else {
            name
        };
        let item = TabItem::new(doc.id.to_string(), title).icon(file_icon(&doc.name()));
        match &doc.path {
            Some(path) => item.help(path.display().to_string()),
            None => item,
        }
    });
    let active = app.active.map(|id| id.to_string());
    let strip = TabStrip::new("tabs", TabOrientation::Horizontal)
        .tabs(items)
        .active(active.as_deref())
        .viewport_width(cx.layout_size("tabs").map(|size| size[0]))
        .drag_state(&app.tab_drag, |app: &mut App| &mut app.tab_drag)
        .fill(k.c.bg_base)
        .on_select(|app: &mut App, id, tx| {
            if let Ok(id) = id.parse() {
                app.select(id, tx);
            }
        })
        .on_close(|app: &mut App, id, tx| {
            if let Ok(id) = id.parse() {
                app.close(id, tx);
            }
        })
        .on_reorder(|app: &mut App, reorder, _| app.reorder_tab(reorder))
        .build_layered(k, layer);
    row()
        .w_full()
        .h(TAB_BAR_HEIGHT)
        .px(6.0)
        .center_y()
        .fill(k.c.bg_base)
        .child(strip)
}

fn editor(doc: &Doc, cx: &mut Cx<App>, k: &Kit) -> El {
    let id = doc.id;
    let height = cx.layout_size("editor-area").map_or(600.0, |size| size[1]);
    let indent = doc
        .language
        .as_ref()
        .map(|language| language.indent)
        .unwrap_or_default();
    let editor = CodeEditor::new(&doc.edit)
        .key(editor_key(id))
        .label(doc.name())
        .language_opt(
            doc.language
                .as_ref()
                .and_then(|language| language.highlight.clone()),
        )
        .plain()
        .height(height)
        .scroll_bar(true)
        .indent(match indent.style {
            IndentStyle::Space => EditorIndent::Spaces(indent.width.into()),
            IndentStyle::Tab => EditorIndent::Tabs,
        })
        .tab_width(indent.width.into())
        .auto_close_pairs(true)
        .reveal_caret_on_focus(false)
        .layout_handle(&doc.layout)
        .on_edit_opt(move |app: &mut App| app.doc_mut(id).map(|doc| &mut doc.edit))
        .on_change(move |app: &mut App, _| {
            if let Some(doc) = app.doc_mut(id) {
                doc.update_dirty();
            }
        })
        .build(k);
    col()
        .key("editor-area")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(editor)
}

fn welcome(k: &Kit) -> El {
    let button = |command: Command| {
        let keys = command
            .keys()
            .first()
            .map(|key| Keybind::new(key).label())
            .unwrap_or_default();
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                Button::new(command.title())
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
                    .build(k)
                    .key(command.id()),
            )
            .child(text(keys).font(k.ty.small).color(k.c.text_faint))
    };
    col().w_full().grow(1.0).center().child(
        col()
            .w(280.0)
            .gap(6.0)
            .child(
                text("kod")
                    .font(k.ty.body_medium)
                    .color(k.c.text_base)
                    .px(12.0)
                    .py(6.0),
            )
            .child(button(Command::OpenFolder))
            .child(button(Command::OpenFile))
            .child(button(Command::NewFile)),
    )
}

fn notice_bar(notice: &str, k: &Kit) -> El {
    let close = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .label("Dismiss")
        .on_press(|app: &mut App| app.notice = None)
        .build(k);
    row()
        .key("notice")
        .role("alert")
        .w_full()
        .px(12.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.danger.bg)
        .child(
            text(notice.to_owned())
                .font(k.ty.small)
                .color(k.c.text_base)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(close)
}

fn status_bar(app: &App, k: &Kit) -> El {
    let label = |label: String| text(label).font(k.ty.small).color(k.c.text_muted);
    let mut left = row().gap(16.0).center_y();
    let mut right = row().gap(16.0).center_y();

    let doc = app.active_doc();
    let place = app
        .root
        .as_deref()
        .or(doc.and_then(|doc| doc.path.as_deref()));
    if let Some(distro) = place.and_then(wsl::distro) {
        left = left.child(label(format!("WSL: {distro}")).color(k.c.text_accent));
    }
    if let Some(doc) = doc {
        if let Some(path) = &doc.path {
            let shown = app
                .root
                .as_deref()
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path);
            left = left.child(label(shown.display().to_string()));
        }
        let (line, column) = caret(doc);
        let indent = doc
            .language
            .as_ref()
            .map(|language| language.indent)
            .unwrap_or_default();
        right = right
            .child(label(format!("Ln {line}, Col {column}")).key("caret"))
            .child(label(indent_label(indent)))
            .child(label(if doc.format.crlf { "CRLF" } else { "LF" }.into()))
            .child(label(language_name(doc.language.as_ref())));
    }
    row()
        .key("status")
        .w_full()
        .h(STATUS_BAR_HEIGHT)
        .px(12.0)
        .center_y()
        .justify_between()
        .fill(k.c.bg_base)
        .child(left)
        .child(right)
}

fn caret(doc: &Doc) -> (usize, usize) {
    let focus = doc.edit.focus;
    let line = doc.edit.line_of_byte(focus);
    let start = doc.edit.line_range(line).start;
    (line + 1, doc.edit.text[start..focus].chars().count() + 1)
}

fn indent_label(indent: Indent) -> String {
    match indent.style {
        IndentStyle::Space => format!("Spaces: {}", indent.width),
        IndentStyle::Tab => format!("Tabs: {}", indent.width),
    }
}

fn language_name(language: Option<&Language>) -> String {
    language.map_or_else(|| "Plain Text".into(), |language| language.name.clone())
}

fn prompt_dialog(app: &App, prompt: Prompt, k: &Kit, layer: &mut Vec<El>) {
    let name = |id| app.doc(id).map(Doc::name).unwrap_or_default();
    let (title, description, discard, accept) = match prompt {
        Prompt::CloseTab(id) => (
            format!("Save changes to {}?", name(id)),
            "Your changes will be lost if you don't save them.",
            "Don't Save",
            "Save",
        ),
        Prompt::Quit => {
            let count = app.docs.iter().filter(|doc| doc.dirty).count();
            let files = if count == 1 {
                "1 file".into()
            } else {
                format!("{count} files")
            };
            (
                format!("Save changes to {files}?"),
                "Your changes will be lost if you don't save them.",
                "Don't Save",
                "Save All",
            )
        }
        Prompt::Overwrite(id) => (
            format!("{} changed on disk", name(id)),
            "Another program changed the file since you opened it.",
            "Reload From Disk",
            "Overwrite",
        ),
    };
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|app: &mut App, tx: &mut Tx| app.dismiss_prompt(tx))
                .build(k)
                .key("prompt-cancel"),
        )
        .child(
            Button::new(discard)
                .variant(ButtonVariant::Danger)
                .on_press(|app: &mut App, tx: &mut Tx| app.discard_prompt(tx))
                .build(k)
                .key("prompt-discard"),
        )
        .child(
            Button::new(accept)
                .variant(ButtonVariant::Contrast)
                .on_press(|app: &mut App, tx: &mut Tx| app.accept_prompt(tx))
                .build(k)
                .key("prompt-accept")
                .autofocus(),
        );
    Dialog::alert("prompt", title)
        .description(description)
        .width(440.0)
        .fit()
        .open(true)
        .on_close_tx(|app: &mut App, tx| app.dismiss_prompt(tx))
        .child(actions)
        .build(k, layer);
}
