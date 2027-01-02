use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use kod_core::command::Command;
use kod_core::wsl;
use kod_lang::{IndentStyle, Language};
use kod_lsp::Severity;
use kod_room::linter_key;
use rune::{
    Align, CloseResponse, Color, Cx, El, LineFill, MultiCaretClick, PointerButton, ScrollSpec,
    Side, Span, TextDecoration, TextHighlight, TextStyle, Tx, col, el, icon, row, text,
};
use rune_kit::code_editor::IndentStyle as EditorIndent;
use rune_kit::code_editor::{GutterEvent, GutterLineFill, GutterPhase};
use rune_kit::shell::{SplitView, TabItem, TabOrientation, TabOverflow, TabStrip, TearOutSpec};
use rune_kit::syntax::SyntaxTheme;
use rune_kit::{
    Button, ButtonVariant, CodeEditor, ControlSize, Dialog, FileNode, HoverCard, IconButton,
    IconButtonVariant, Kit, Markdown, MarkdownStyle, Menubar, Placement, PopupItem, PopupList,
    TextInput, TooltipAppearance, TooltipStyle, Tree, TreeItem, file_icon, root,
};

use crate::app::{App, CARET_KEY, Doc, Prompt, START_KEY, editor_key};
use crate::colors;
use crate::columns;
use crate::conflicts;
use crate::crumbs;
use crate::debug;
use crate::files;
use crate::find;
use crate::folds;
use crate::git;
use crate::guides;
use crate::invitations::Inviting;
use crate::keys;
use crate::long;
use crate::lsp::{Origin, Show, What};
use crate::menu;
use crate::minimap;
use crate::modes;
use crate::online;
use crate::paints;
use crate::panes;
use crate::peek;
use crate::picker::{self, Choice, Picker, PickerKind, Source};
use crate::preview;
use crate::scm;
use crate::settings::{self, Appearance};
use crate::status;
use crate::tabs::{self, ContextMenu, Target};
use crate::terminal;
use crate::theme;
use crate::updates;
use crate::viewer::{self, Viewer};

pub const TITLE_BAR_HEIGHT: f32 = 36.0;
/// The buttons that Rune draws on Linux are round. On Windows, its buttons show the layouts that
/// windows can snap to.
pub const OWN_WINDOW_BUTTONS: bool = cfg!(not(any(windows, target_os = "macos")));
pub const TAB_BAR_HEIGHT: f32 = 32.0;
const STATUS_BAR_HEIGHT: f32 = 26.0;
/// The minimap needs an editor at least this wide.
const MINIMAP_FROM: f32 = 400.0;
const TRASH: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "trash"
};
const CARD_HEIGHT: f32 = 320.0;
const CARD_WIDTH: f32 = 600.0;
const CARD_MIN_WIDTH: f32 = 160.0;
/// What a card has at the sides of its text.
const CARD_SPACE: f32 = 44.0;
/// The parameters must not hide much of the text above.
const CALL_HEIGHT: f32 = 120.0;
const PICKER_HEIGHT: f32 = 420.0;
/// Only this many matches around the current one are marked in the text.
const MAX_MARKED: usize = 2000;

pub fn view(app: &App, cx: &mut Cx<App>) -> El {
    let dark = match app.config.settings.appearance {
        Appearance::Dark => true,
        Appearance::Light => false,
        Appearance::System => cx.system_dark(),
    };
    let theme = &theme::all()[app.theme()];
    let k = theme.kit(dark, app.config.style);
    let tooltip = TooltipStyle::from_kit(&k, TooltipAppearance::Compact);
    cx.help_look(tooltip.radius(0.0).help_look());
    cx.zoom(app.zoom.factor());
    cx.titlebar_height(TITLE_BAR_HEIGHT * app.zoom.factor());
    let mut layer = Vec::new();

    let mut main = col().key("main").w_full().h_full().fill(k.c.page);
    let syntax = theme.syntax(dark, &k);
    let room = cx.layout_size("main").map_or(600.0, |size| size[1]);
    main = match app.active_doc() {
        _ if app.terminals.covers_editor() => main,
        Some(_) => {
            let area = cx.window_layout("panes").or(cx.window_layout("main"));
            let area = area.unwrap_or([0.0, 0.0, 0.0, 600.0]);
            main.child(panes::view(app, area, &k, |index, height| {
                pane(app, index, height, syntax, cx, &k, &mut layer)
            }))
        }
        None => main.child(welcome(&k)),
    };
    main = main.children(debug::panel(app, room, cx, &k));
    main = main.children(terminal::panel(app, &syntax, room, cx, &k));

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

    if app.shows_people() {
        body = body.inspector(
            &app.online.pane,
            |app: &mut App| &mut app.online.pane,
            online::panel(app, &k),
        );
    }

    let mut window = col()
        .on_wheel(|app: &mut App, wheel, _| app.zoom_wheel(wheel))
        .on_button(|app: &mut App, button, tx| {
            match button {
                PointerButton::Back => app.run(Command::GoBack, tx),
                PointerButton::Forward => app.run(Command::GoForward, tx),
                _ => return false,
            }
            true
        })
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(title_bar(app, cx, &k, &mut layer))
        .child(col().w_full().grow(1.0).min_h(0.0).child(body.build(&k)));
    if let Some(notice) = &app.notice {
        window = window.child(notice_bar(notice, &k));
    }
    window = window.child(status_bar(app, &k, &mut layer));

    tabs::context_menu(app, &k, &mut layer);
    if let Some(picker) = &app.picker {
        picker_dialog(app, picker, &k, &mut layer);
    }
    if let Some(prompt) = app.prompt {
        prompt_dialog(app, prompt, &k, &mut layer);
    }
    let mut window = root(window, layer);
    square_scroll_bars(&mut window);
    window
}

/// The tabs of a pane, and what they show. `room` is its height.
fn pane(
    app: &App,
    index: usize,
    room: f32,
    syntax: SyntaxTheme,
    cx: &mut Cx<App>,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let pane = col().w_full().h_full().min_h(0.0).grow(1.0);
    let pane = pane.child(tab_bar(app, index, cx, k, layer));
    let Some(doc) = app.shown_in(index) else {
        return pane;
    };
    let conflicts = app.is_main(doc);
    let conflicts = conflicts.then(|| conflicts::panel(app, doc, room, syntax, k));
    pane.children(crumbs::bar(app, doc, k))
        .children(conflicts.flatten())
        .child(editor(app, doc, syntax, cx, k, layer))
}

/// The kit has no setting for the corners of its scroll bars. It adds the bars when the path of
/// their area is known, so this has to change them after that.
fn square_scroll_bars(within: &mut El) {
    for child in &mut within.children {
        let area = child.key_ref();
        if area.is_some_and(|key| key.ends_with("-scroll-area")) {
            let bars = std::mem::replace(child, el());
            *child = bars.bind_path(|_, added| {
                added.children.iter_mut().for_each(square_thumbs);
            });
        }
        square_scroll_bars(child);
    }
}

fn square_thumbs(bar: &mut El) {
    if bar.key_ref() == Some("thumb") {
        *bar = std::mem::replace(bar, el()).radius(0.0);
    }
    bar.children.iter_mut().for_each(square_thumbs);
}

fn title_bar(app: &App, cx: &mut Cx<App>, k: &Kit, layer: &mut Vec<El>) -> El {
    // The window's own buttons would follow the system instead of the theme.
    cx.caption_color(k.c.text_base);
    let insets = cx.chrome_insets();
    let bar = row()
        .key("title-bar")
        .w_full()
        .h(TITLE_BAR_HEIGHT)
        .pl(insets.leading.max(6.0))
        .pr(insets.trailing.max(6.0))
        .gap(8.0)
        .center_y()
        .fill(k.c.bg_deep)
        .child(
            el().key("title-line")
                .pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(1.0)
                .fill(k.c.border_base)
                .a11y_hidden(),
        )
        .window_drag();
    let space = el().grow(1.0);
    if cfg!(target_os = "macos") {
        return bar
            .child(space)
            .children(online::button(app, k))
            .children(updates::button(app, k));
    }
    let items = menu::items(|command| app.can_run(command));
    let menus = Menubar::from_menu_items("menu", &items, &app.menu, |app: &mut App| &mut app.menu)
        .label("Menu")
        .control_size(ControlSize::Small)
        .build(k, layer);
    let logo = row()
        .key("logo")
        .role("button")
        .label("About kod")
        .help("About kod")
        .h_full()
        .px(6.0)
        .center_y()
        .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::About, tx))
        .child(icon(&theme::LOGO, 18.0).color(k.c.text_base));
    let bar = bar.child(logo).child(menus).child(space);
    let bar = bar
        .children(online::button(app, k))
        .children(updates::button(app, k));
    // Without a height, the system draws a title bar of its own.
    if OWN_WINDOW_BUTTONS && insets.height > 0.0 {
        bar.pr(0.0).child(window_buttons(cx.is_maximized(), k))
    } else {
        bar
    }
}

fn window_buttons(maximized: bool, k: &Kit) -> El {
    let button = |key, label, glyph, hover| {
        row()
            .key(key)
            .role("button")
            .label(label)
            .w(46.0)
            .h_full()
            .center()
            .hover(hover)
            .child(icon(glyph, 16.0).color(k.c.text_base))
    };
    let (label, glyph) = if maximized {
        ("Restore", &theme::RESTORE)
    } else {
        ("Maximize", &theme::MAXIMIZE)
    };
    let red = Color::srgb_u8(0xc4, 0x2b, 0x1c);
    row()
        .h_full()
        .child(
            button("minimize", "Minimize", &theme::MINIMIZE, k.c.hover)
                .on_press(|_: &mut App, tx: &mut Tx| tx.minimize()),
        )
        .child(
            button("maximize", label, glyph, k.c.hover)
                .on_press(|_: &mut App, tx: &mut Tx| tx.toggle_maximized()),
        )
        .child(button("close", "Close", &theme::CLOSE, red).on_press(
            |app: &mut App, tx: &mut Tx| {
                if app.on_close_request() == CloseResponse::Close {
                    tx.close_window();
                }
            },
        ))
}

fn sidebar(app: &App, k: &Kit) -> El {
    let name = app.root.as_deref().map(folder_name).unwrap_or_default();
    let (files, kit, row_kit) = (Rc::clone(&app.git.files), k.clone(), k.clone());
    let tree_view = Tree::new(
        |app: &App| &app.files,
        |app: &mut App| &mut app.files,
        FileNode::label,
    )
    .name("Files")
    .row(move |node, row| {
        let item = TreeItem::file(node, row);
        match files.get(&node.path) {
            Some(&state) => {
                let (letter, color) = git::badge(state, &kit);
                let item = item.label_color(color);
                if node.dir {
                    let mark = el().size(5.0, 5.0).mr(3.0).fill(color).a11y_hidden();
                    item.trailing(mark)
                } else {
                    item.trailing(text(letter).font(kit.ty.small_medium).color(color))
                }
            }
            None => item,
        }
    })
    .on_open(|app: &mut App, id, tx| app.open_entry(id, None, tx))
    .open_on_click(true)
    .on_menu(|app: &mut App, id, at, _| app.files_menu(Some(id), at))
    .on_background_menu(|app: &mut App, at, _| app.files_menu(None, at))
    .on_rename(|app: &mut App, id, name, _| app.named(id, name))
    .on_rename_cancel(|app: &mut App, _, _| app.naming_cancelled())
    .on_drag_payload(|app: &App, id| app.drag_files(id))
    .row_el(move |app: &App, node, row, item| files::row(app, node, row, item, &row_kit))
    .scroll_bar(true)
    .build(app, k)
    .grow(1.0)
    .min_h(0.0);
    let button = |glyph, command: Command| {
        IconButton::new(glyph)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help(command.title())
            .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
            .build(k)
            .key(format!("sidebar-{}", command.id()))
    };
    let line = || el().fill(k.c.border_base).a11y_hidden();
    // As high as the tabs, so that the lines under both are one.
    let header = row()
        .key("sidebar-header")
        .w_full()
        .h(TAB_BAR_HEIGHT)
        .px(8.0)
        .center_y()
        .child(scm::switches(app, k))
        .child(
            text(name)
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .px(8.0)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    let header = match app.scm.side {
        scm::Side::Files => header
            .child(button(&files::NEW_FILE, Command::NewFileHere))
            .child(button(&files::NEW_FOLDER, Command::NewFolder)),
        scm::Side::Git => header,
    };
    let header = header.child(
        line()
            .key("sidebar-line")
            .pin(Some(0.0), None, Some(0.0), Some(0.0))
            .h(1.0),
    );
    let tree = col().w_full().grow(1.0).min_h(0.0).px(8.0).py(6.0);
    col()
        .key("sidebar")
        .w_full()
        .h_full()
        .child(header)
        .child(match app.scm.side {
            scm::Side::Files => tree.child(files::drop_target(tree_view, String::new())),
            scm::Side::Git => scm::panel(app, k),
        })
        .child(
            line()
                .key("sidebar-edge")
                .pin(None, Some(0.0), Some(0.0), Some(0.0))
                .w(1.0),
        )
}

pub fn folder_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn tab_bar(app: &App, pane: usize, cx: &mut Cx<App>, k: &Kit, layer: &mut Vec<El>) -> El {
    let (line, unsaved) = (k.c.border_base, k.c.danger.fg);
    let items = app.tabs_in(pane).map(|doc| {
        let (id, dirty) = (doc.id, doc.dirty);
        let item = TabItem::new(doc.id.to_string(), doc.name())
            .italic(doc.temporary)
            .icon(if doc.is_settings() {
                &settings::ICON
            } else if matches!(doc.viewer, Some(Viewer::Graph | Viewer::Rebase)) {
                &scm::GRAPH
            } else if preview::source(doc).is_some() {
                &preview::ICON
            } else {
                file_icon(&doc.name())
            })
            .description(if doc.dirty { "Not saved" } else { "" })
            .on_secondary_press(move |app: &mut App, at, _| {
                app.activate_pane(pane);
                app.context = Some(ContextMenu::new(at, Target::Tab(id)));
            })
            .marked(
                pane == app.panes.active
                    && app.context.is_some_and(|menu| menu.on == Target::Tab(id)),
            )
            .decorate(move |tab, _| {
                let edge = el().pin(None, Some(0.0), Some(0.0), Some(0.0));
                let tab = tab.child(edge.w(1.0).fill(line).key("edge"));
                if !dirty {
                    return tab;
                }
                let mark = el().pin(Some(0.0), None, Some(0.0), Some(0.0));
                tab.child(mark.h(2.0).fill(unsaved).key("unsaved"))
            });
        match &doc.path {
            Some(path) => item.help(online::shown_path(path)),
            None => item,
        }
    });
    let active = app.shown_in(pane).map(|doc| doc.id.to_string());
    // The active tab looks like a part of the editor below it.
    let mut look = k.clone();
    look.c.pressed = k.c.page;
    look.c.layer_02 = Color::TRANSPARENT;
    look.ty.ui_medium.weight = k.ty.small.weight;
    let key = panes::tabs_key(pane);
    let width = cx.layout_size(&key).map(|size| size[0]);
    let area = cx.window_layout("panes").unwrap_or_default();
    let beyond = app.panes.beyond == Some(pane);
    let tear = TearOutSpec {
        detach_distance: if beyond { 0.0 } else { 14.0 },
        reattach_distance: if beyond { -1.0 } else { 12.0 },
        lone: app.is_split(),
    };
    let strip = TabStrip::new(key, TabOrientation::Horizontal)
        .tabs(items)
        .active(active.as_deref())
        .viewport_width(width)
        .drag_state(&app.panes.drag(pane), move |app: &mut App| {
            app.panes.drag_mut(pane)
        })
        .tear_out(Some(tear))
        .on_tear_move(move |app: &mut App, drag, _| {
            if let Ok(id) = drag.id.parse() {
                app.drag_tab(id, pane, area, drag.torn.then_some(drag.window_point));
            }
        })
        .on_tear_out(move |app: &mut App, drag, tx| {
            if let Ok(id) = drag.id.parse() {
                app.drop_tab(id, pane, area, drag.window_point, tx);
            }
        })
        .overflow(TabOverflow::Scroll { fade_width: 16.0 })
        .overflow_chevrons(false)
        .tab_min_width(90.0)
        .tab_max_width(260.0)
        .row_height(TAB_BAR_HEIGHT)
        .tab_radius(0.0)
        .gap(0.0)
        .fill(k.c.bg_deep)
        // Otherwise a press on the active tab would leave the focus where it is.
        .select_on_drag_start(false)
        .on_select(move |app: &mut App, id, tx| {
            if let Ok(id) = id.parse() {
                app.activate_pane(pane);
                app.select(id, tx);
            }
        })
        .on_double_click(|app: &mut App, id, _| {
            if let Ok(id) = id.parse() {
                app.keep_tab(id);
            }
        })
        .on_close(move |app: &mut App, id, tx| {
            if let Ok(id) = id.parse() {
                app.activate_pane(pane);
                app.close(id, tx);
            }
        })
        .on_reorder(move |app: &mut App, reorder, _| app.reorder_tab(pane, reorder))
        .build_layered(&look, layer);
    // The line is under the tabs, so the active one covers it.
    let bottom = el().pin(Some(0.0), None, Some(0.0), Some(0.0));
    row()
        .key("tab-bar")
        .on_double_press(move |app: &mut App, tx: &mut Tx| {
            app.activate_pane(pane);
            app.run(Command::NewFile, tx);
        })
        .w_full()
        .h(TAB_BAR_HEIGHT)
        .fill(k.c.bg_deep)
        .child(bottom.h(1.0).fill(line).key("tab-line"))
        .child(
            row()
                .key("tab-strip")
                .h_full()
                .grow(1.0)
                .min_w(0.0)
                .child(strip),
        )
        .children(preview_button(app, pane, k))
}

/// Shows or hides the preview of the file that the pane shows, if it can have one. A preview has it
/// too, to go back to the file.
fn preview_button(app: &App, pane: usize, k: &Kit) -> Option<El> {
    let doc = app.shown_in(pane)?;
    let is_preview = preview::source(doc).is_some();
    if !is_preview && !preview::has_preview(doc) {
        return None;
    }
    let shown = app.preview_of(doc.id).map(|doc| doc.id);
    let open = is_preview || app.all_shown().any(|doc| Some(doc.id) == shown);
    let button = IconButton::new(&preview::ICON)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help(keys::title(Command::TogglePreview))
        .on_press(move |app: &mut App, tx: &mut Tx| {
            app.activate_pane(pane);
            app.run(Command::TogglePreview, tx);
            app.focus_editor(tx);
        })
        .build(k)
        .key(format!("preview-toggle-{pane}"))
        .checked(open);
    let button = if open {
        button.fill(k.c.pressed)
    } else {
        button
    };
    let place = row()
        .key("tab-buttons")
        .h_full()
        .px(6.0)
        .center_y()
        .child(button);
    // Two quick clicks must not open a new file, as they do beside the tabs.
    Some(place.on_double_press(|_: &mut App, _: &mut Tx| {}))
}

fn editor(
    app: &App,
    doc: &Doc,
    syntax: SyntaxTheme,
    cx: &mut Cx<App>,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let (id, view) = (doc.id, doc.view);
    let main = app.is_main(doc);
    let active = app.active_view() == Some(view);
    let area_key = panes::area_key(doc.pane);
    let [width, height] = cx.layout_size(&area_key).unwrap_or([0.0, 600.0]);
    if let Some(viewer) = &doc.viewer {
        let area = col().key(area_key).w_full().grow(1.0).min_h(0.0);
        return area.child(viewer::view(app, doc, viewer, [width, height], &syntax, k));
    }
    if active {
        app.modes.height.set(height);
    }
    let indent = doc.indent();
    // The line numbers are on the same ground as the text.
    let mut look = k.clone();
    look.c.layer_01 = k.c.page;
    let debugs = doc.has_debugger();
    let session = app.debug.session.as_ref();
    let here = doc
        .path
        .as_ref()
        .and_then(|path| session?.line_in(path))
        .map(|(line, last)| {
            let line = doc.edit.line_range(line);
            let color = if last {
                k.c.warning.icon
            } else {
                k.c.text_muted
            };
            LineFill::new(line.start, line.end)
                .bg(color.alpha(0.18))
                .radius(0.0)
        });
    let char_width = rune::text::advance("0", app.config.style);
    let wraps = app.config.settings.wrap_lines;
    doc.shape.wraps.set(wraps);
    let scroll = minimap::scrolled(doc, cx);
    let near = guides::rows_near(scroll, height, app.config.style.line_height);
    let near = doc.rows(app.config.style).lines(near);
    let near = near.first().copied().unwrap_or(0)..near.last().map_or(0, |last| last + 1);
    let last = near.end.min(doc.line_count()).saturating_sub(1);
    let colored = doc.line(near.start.min(last)).start..doc.line(last).end;
    let mut editor = CodeEditor::new(&doc.edit)
        .key(editor_key(view))
        .label(doc.name())
        .language_opt(
            doc.language
                .as_ref()
                .and_then(|language| language.highlight.clone()),
        )
        .syntax_theme(syntax)
        .plain()
        .style(doc.style(app.config.style))
        .height(height)
        .wrap(wraps)
        .wrap_anywhere(wraps)
        .folds(&doc.folds_near(near))
        .on_fold_toggle(move |app: &mut App, line, _| {
            app.activate_view(view);
            app.toggle_fold(id, line);
        })
        .scroll_bar(true)
        .indent(match indent.style {
            IndentStyle::Space => EditorIndent::Spaces(indent.width.into()),
            IndentStyle::Tab => EditorIndent::Tabs,
        })
        .auto_close_pairs(true)
        .read_only(!app.can_write(doc))
        .reveal_caret_on_focus(false)
        .text_highlights(name_colors(doc, colored, syntax))
        .text_highlights(paints::marks(doc, k))
        .text_highlights(online::marks(app, doc))
        .text_highlights(word_highlights(app, doc, k))
        .text_highlights(if active {
            find_highlights(app, k)
        } else {
            Vec::new()
        })
        .text_highlights(stop_highlights(doc, k))
        .text_highlight(TextHighlight::caret(doc.edit.focus, Color::TRANSPARENT).key(CARET_KEY))
        .text_highlight(TextHighlight::caret(doc.edit.range().0, Color::TRANSPARENT).key(START_KEY))
        .text_highlights(app.modes.blocks(doc, char_width, k))
        .on_edit_opt(move |app: &mut App| app.by_view_mut(view).map(|doc| &mut doc.edit))
        .text_decorations(problem_lines(doc, k))
        .text_decorations(
            app.lsp
                .link_in(doc)
                .map(|range| TextDecoration::underline(range).color(k.c.text_accent)),
        )
        .gutter_line_fills(change_marks(doc, k))
        .multi_caret_click(MultiCaretClick::Alt)
        .on_input_press(move |app: &mut App, press, _| {
            let follow = press.mods().primary() && press.clicks() == 1;
            let Some(byte) = press.glyph_offset().filter(|_| follow) else {
                return false;
            };
            // What is underlined is what the user has clicked.
            let byte = app.lsp.links.start().unwrap_or(byte);
            app.activate_view(view);
            // Going back leads to what was clicked.
            if let Some(doc) = app.doc_mut(id) {
                doc.show_long_lines();
                doc.edit.set_caret(byte);
                doc.hide_long_lines();
            }
            app.find_places(What::Definition, Show::Go, byte)
        })
        .without_field_menu()
        .on_secondary_press(move |app: &mut App, at, _| {
            app.close_card();
            app.activate_view(view);
            app.point_at(id, [at.x, at.y]);
            app.context = Some(ContextMenu::new(at, Target::Text(id)));
        })
        .on_focus_change(move |app: &mut App, focused, _| {
            if focused {
                app.activate_view(view);
            }
        })
        .on_change(move |app: &mut App, _| {
            app.activate_view(view);
            app.edited(id);
        })
        .line_fills(here)
        .line_fills(conflicts::fills(doc, k))
        .line_fills_include_gutter(true);
    if let Some(columns) = &doc.columns {
        let separator = columns.separator;
        editor = editor
            .highlight_spans(move |text| columns::spans(text, separator, &syntax))
            .highlight_key((separator, syntax));
    }
    if let Some(language) = doc.language.clone().filter(|l| !l.rule.is_empty()) {
        let key = (format!("{:?}", language.rule), syntax);
        editor = editor
            .highlight_spans(move |text| colors::spans(Some(&language), text, &syntax))
            .highlight_key(key);
    }
    if app.modes.has_blocks() {
        editor = editor.caret_color(modes::HIDDEN);
    }
    if debugs {
        editor = editor
            .markers(debug::marks(app, doc, k))
            .gutter_marker_lanes(1)
            .on_marker_press(move |app: &mut App, marker, _| {
                app.toggle_breakpoint(id, marker.line);
            })
            .on_gutter_press(move |app: &mut App, press: GutterEvent, _| {
                // With Shift, it selects lines.
                if press.mods.shift {
                    return false;
                }
                if press.phase == GutterPhase::Up && press.line == press.anchor_line {
                    app.toggle_breakpoint(id, press.line);
                }
                true
            });
    }
    let mut editor = editor.build(&look);
    folds::keep_focus(&mut editor);
    long::watch(&mut editor, doc);
    guides::draw(&mut editor, app, doc, scroll, height, k);
    let stuck = guides::stuck(app, doc, scroll, height, &syntax, cx, k);
    if let Some((_, height)) = &stuck
        && let Some(viewport) = guides::find(&mut editor, "scroll")
    {
        // So that the caret doesn't go under these lines.
        viewport.set_scroll_padding_sides([*height, 0.0, 0.0, 0.0]);
    }
    if main {
        completion_menu(app, doc, syntax, k, layer);
        call_card(app, doc, syntax, k, layer);
        hover_card(app, doc, syntax, k, layer);
    }
    let mut code = col()
        .key("code")
        .h_full()
        .grow(1.0)
        .min_w(0.0)
        .on_pointer_move_local(move |app: &mut App, at, tx: &mut Tx| {
            if at.pressing || !app.pointer_at(view, [at.window_x, at.window_y]) {
                tx.live_only();
            }
        })
        .on_hover_change(move |app: &mut App, over, _| {
            if !over {
                app.hovered(id, None);
            }
        })
        .child(editor);
    code = code.children(stuck.map(|(bar, _)| bar));
    if main {
        code = code.children(peek::panel(app, doc, scroll, height, syntax, k));
    }
    if app.find.open && active {
        code = code.child(find::bar(app, k));
    }
    let area = row()
        .key(area_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(code);
    if app.config.settings.minimap && width >= MINIMAP_FROM {
        area.child(minimap::view(app, doc, scroll, height, syntax, k))
    } else {
        area
    }
}

/// Colors the line numbers of what differs from git.
fn change_marks(doc: &Doc, k: &Kit) -> Vec<GutterLineFill> {
    let last = doc.line_count() - 1;
    let marks = doc.changes.iter().map(|change| {
        let first = change.lines.start.min(last);
        let end = change.lines.end.saturating_sub(1).clamp(first, last);
        GutterLineFill::new(first, end).left_bar(3.0, minimap::change_color(change.kind, k))
    });
    marks.collect()
}

fn severity_color(severity: Severity, k: &Kit) -> Color {
    match severity {
        Severity::Error => k.c.danger.icon,
        Severity::Warning => k.c.warning.icon,
        Severity::Information | Severity::Hint => k.c.text_faint,
    }
}

fn problem_lines(doc: &Doc, k: &Kit) -> Vec<TextDecoration> {
    let text = &doc.edit.text;
    let lines = doc.marks.iter().map(|mark| {
        let start = text.floor_char_boundary(mark.range.start);
        // An empty range would show nothing.
        let end = text.ceil_char_boundary(mark.range.end.max(start + 1));
        TextDecoration::underline(start..end)
            .wavy()
            .color(severity_color(mark.severity, k))
    });
    lines.collect()
}

/// Where a byte of the text is in the window.
fn byte_rect(app: &App, doc: &Doc, byte: usize) -> Option<[f32; 4]> {
    let [left, top, ..] = doc.text_rect()?;
    let style = app.config.style;
    let [x, y] = doc.position(byte, style)?;
    Some([left + x, top + y, 1.0, style.line_height])
}

fn completion_menu(app: &App, doc: &Doc, syntax: SyntaxTheme, k: &Kit, layer: &mut Vec<El>) {
    let Some(menu) = app.lsp.menu.as_ref().filter(|menu| menu.doc == doc.id) else {
        return;
    };
    let Some(rect) = byte_rect(app, doc, menu.start) else {
        return;
    };
    let (items, shown) = (menu.items.clone(), menu.shown.clone());
    let (font, color, kit) = (k.ty.small, k.c.text_faint, k.clone());
    PopupList::<App>::new("completions", "")
        .label("Completions")
        .anchored_rect(rect, Side::Bottom, Align::Start, 4.0)
        .width(460.0)
        .max_height(260.0)
        .open(true)
        .from_count(shown.len(), move |index| {
            let item = &items[shown[index]];
            let detail = text(item.detail.clone())
                .font(font)
                .color(color)
                .truncate()
                .max_w(220.0);
            PopupItem::new(index.to_string(), item.label.clone())
                .leading(completion_kind(item.kind, &kit))
                .trailing(detail)
        })
        .active(Some(menu.active))
        .on_active(|app: &mut App, index| {
            if let Some(menu) = &mut app.lsp.menu {
                menu.active = index;
            }
        })
        .on_choose(|app: &mut App, id, _| {
            if let Ok(index) = id.parse() {
                app.accept_completion(index);
            }
        })
        .build(k, layer);

    let Some((item, more)) = menu.active_item() else {
        return;
    };
    let detail = more.detail.as_ref().or(item.more.detail.as_ref());
    let Some(about) = more.doc.as_ref().or(item.more.doc.as_ref()) else {
        return;
    };
    let mut body = col().w_full().gap(8.0).padding(10.0);
    if let Some(detail) = detail {
        body = body.child(text(detail.clone()).font(k.ty.mono).wrap().selectable(true));
    }
    body = body.child(card_text(about, doc, syntax, k).key("item-text"));
    HoverCard::new("completion-doc")
        .placement(Placement::RightStart)
        .anchor_key("completions-content")
        .width(400.0)
        .open(true)
        .child(scrolled("completion-doc-content", 260.0, body))
        .build_overlay(k, layer);
    solid(layer);
}

/// A letter for what a completion is. The numbers are the protocol's.
pub fn completion_kind(kind: u64, k: &Kit) -> El {
    let c = &k.c;
    let (letter, color) = match kind {
        2..=4 => ("f", c.text_accent),
        5 | 10 => ("p", c.success.fg),
        6 => ("v", c.success.fg),
        7 | 8 | 13 | 22 | 25 => ("T", c.warning.fg),
        9 => ("M", c.text_muted),
        14 => ("k", c.danger.fg),
        15 => ("s", c.text_muted),
        12 | 20 | 21 => ("c", c.success.fg),
        17 | 19 => ("/", c.text_muted),
        _ => ("·", c.text_faint),
    };
    let letter = text(letter).font(k.ty.mono).color(color);
    row().w(14.0).justify_center().child(letter).a11y_hidden()
}

/// Keeps presses on the card that was added last from reaching the text under it, and lets the user
/// select what it says.
fn solid(layer: &mut Vec<El>) {
    if let Some(card) = layer.pop() {
        layer.push(card.no_window_drag().selection_group(true));
    }
}

fn scrolled(key: &str, height: f32, body: El) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .max_h(height)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(body)
}

/// What a language server says about something, as Markdown. Its code looks like that in the editor.
fn card_text(about: &str, doc: &Doc, syntax: SyntaxTheme, k: &Kit) -> El {
    let id = doc.id;
    let mut style = MarkdownStyle::from_kit(k)
        .body_font(k.ty.body)
        .code_block(Color::TRANSPARENT, Color::TRANSPARENT)
        .code_block_padding(0.0, 0.0)
        .code_block_radius(0.0)
        .code_margin(4.0, 8.0)
        .paragraph_margin(0.0, 8.0)
        .list(18.0, 2.0)
        .syntax_theme(syntax);
    for level in 1..=6 {
        let font = TextStyle {
            weight: 600.0,
            ..k.ty.body
        };
        style = style
            .heading_font(level, font)
            .heading_margin(level, 10.0, 4.0);
    }
    // Lines between the parts would get a lot of space in Markdown. One in code is not such a line.
    let mut parts = vec![String::new()];
    for part in about.split("\n\n---\n") {
        let last = parts.last_mut().expect("there is always a part");
        if last.is_empty() {
            last.push_str(part);
        } else if last.matches("```").count() % 2 == 1 {
            last.push_str("\n\n---\n");
            last.push_str(part);
        } else {
            parts.push(part.to_owned());
        }
    }
    let mut body = col().w_full().gap(8.0);
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            body = body.child(el().w_full().h(1.0).fill(k.c.border_muted));
        }
        let part = Markdown::new(part)
            .style(style.clone())
            .wrap_code(true)
            .selectable(true)
            .on_link_tx(move |app: &mut App, link, tx| app.open_link(id, link, tx))
            .build(k);
        body = body.child(part.key(format!("part-{index}")));
    }
    body
}

/// The parameters of the call at the caret, above it.
fn call_card(app: &App, doc: &Doc, syntax: SyntaxTheme, k: &Kit, layer: &mut Vec<El>) {
    let Some(call) = app.lsp.call.as_ref().filter(|call| call.doc == doc.id) else {
        return;
    };
    let (Some(signature), Some(rect)) = (&call.signature, byte_rect(app, doc, call.at)) else {
        return;
    };
    let mut label = text(signature.label.clone())
        .font(k.ty.mono)
        .color(k.c.text_muted)
        .wrap()
        .selectable(true)
        .key("call-label");
    if let Some(parameter) = &signature.parameter {
        let span = Span::new(parameter.start, parameter.end);
        label = label.spans(vec![span.bold().color(k.c.text_accent)]);
    }
    let mut body = col().w_full().gap(6.0).padding(8.0).child(label);
    if signature.count > 1 {
        let count = format!("{} of {}", signature.number, signature.count);
        body = body.child(text(count).font(k.ty.small).color(k.c.text_faint));
    }
    if let Some(about) = &signature.doc {
        body = body.child(card_text(about, doc, syntax, k).key("call-text"));
    }
    HoverCard::new("call")
        .placement(Placement::TopStart)
        .anchor_rect(rect)
        .width(520.0)
        .open(true)
        .child(scrolled("call-content", CALL_HEIGHT, body))
        .build_overlay(k, layer);
    solid(layer);
}

/// Marks the places of a completion that are still to be filled in.
fn stop_highlights(doc: &Doc, k: &Kit) -> Vec<TextHighlight> {
    let places = doc.stops.iter().flat_map(|stops| stops.left());
    places
        .filter(|place| !place.is_empty())
        .map(|place| TextHighlight::new(place.clone(), k.c.pressed).radius(0.0))
        .collect()
}

/// The width that the longest line needs, so that short answers get a small card.
fn card_width<'a>(messages: impl Iterator<Item = &'a str>, about: Option<&str>, k: &Kit) -> f32 {
    let widest = |text: &str, style| {
        let widths = text.lines().map(|line| {
            // Longer ones wrap anyway.
            let end = line.floor_char_boundary(200);
            rune::text::advance(&line[..end], style)
        });
        widths.fold(0.0, f32::max)
    };
    let mut width = messages
        .map(|message| widest(message, k.ty.body))
        .fold(0.0, f32::max);
    // The parts between the fences are prose and code in turn.
    for (index, part) in about.unwrap_or_default().split("```").enumerate() {
        let style = if index % 2 == 0 { k.ty.body } else { k.ty.mono };
        width = width.max(widest(part, style));
    }
    (width.ceil() + CARD_SPACE).clamp(CARD_MIN_WIDTH, CARD_WIDTH)
}

fn hover_card(app: &App, doc: &Doc, syntax: SyntaxTheme, k: &Kit, layer: &mut Vec<El>) {
    let Some(card) = app.lsp.card.as_ref().filter(|card| card.doc == doc.id) else {
        return;
    };
    let Some(rect) = byte_rect(app, doc, card.range.start) else {
        return;
    };
    let mut problems = doc.marks_at(card.range.start).peekable();
    let both = problems.peek().is_some() && card.text.is_some();
    let mut body = col().w_full().gap(8.0).padding(8.0);
    for mark in problems {
        let source = match &mark.origin {
            Origin::Server(_) => mark.raw["source"].as_str(),
            Origin::Linter(command) => Some(command.as_str()),
            Origin::Columns => None,
        };
        let bar = el()
            .w(2.0)
            .self_stretch()
            .fill(severity_color(mark.severity, k));
        let message = text(mark.message.clone())
            .font(k.ty.body)
            .color(k.c.text_base)
            .wrap()
            .selectable(true);
        let source = source.map(|source| {
            text(source.to_owned())
                .font(k.ty.small)
                .color(k.c.text_faint)
        });
        let words = col().grow(1.0).min_w(0.0).gap(2.0);
        let words = words.child(message).children(source);
        body = body.child(row().w_full().gap(8.0).child(bar).child(words));
    }
    if both {
        body = body.child(el().w_full().h(1.0).fill(k.c.border_muted));
    }
    if let Some(text) = &card.text {
        body = body.child(card_text(text, doc, syntax, k).key("hover-text"));
    }
    let messages = doc.marks_at(card.range.start).map(|mark| &*mark.message);
    let width = card_width(messages, card.text.as_deref(), k);
    let content = scrolled("hover-content", CARD_HEIGHT, body);
    HoverCard::new("hover")
        .placement(Placement::BottomStart)
        .anchor_rect(rect)
        .width(width)
        .open(true)
        .on_hover(|app: &mut App, on_card| app.hovered_card(on_card))
        .child(content)
        .build_overlay(k, layer);
    solid(layer);
}

/// The colors that a server gave. As highlights they change no layout, so that typing in a large
/// file stays fast.
fn name_colors(doc: &Doc, part: Range<usize>, syntax: SyntaxTheme) -> Vec<TextHighlight> {
    let colors = doc.words.colors_in(part).iter();
    let highlight = |range: &Range<usize>| TextHighlight::new(range.clone(), Color::TRANSPARENT);
    colors
        .map(|(range, paint)| highlight(range).color(syntax.paint(*paint)))
        .collect()
}

/// The other places of the name at the caret.
fn word_highlights(app: &App, doc: &Doc, k: &Kit) -> Vec<TextHighlight> {
    let places = doc.words.places(&doc.edit).iter();
    let places = places.filter(|_| app.active_view() == Some(doc.view));
    let marks = places
        .map(|place| TextHighlight::new(place.clone(), k.c.text_muted.alpha(0.2)).radius(0.0));
    marks.collect()
}

fn find_highlights(app: &App, k: &Kit) -> Vec<TextHighlight> {
    if !app.find.open {
        return Vec::new();
    }
    let current = app.current_match();
    let caret = app.active_doc().map_or(0, |doc| doc.edit.focus);
    let near = app
        .find
        .matches
        .partition_point(|found| found.start < caret);
    let first = near.saturating_sub(MAX_MARKED / 2);
    let matches = app
        .find
        .matches
        .iter()
        .enumerate()
        .skip(first)
        .take(MAX_MARKED)
        .filter(|(_, found)| !found.is_empty());
    matches
        .map(|(index, found)| {
            k.find_highlight(found.clone(), current == Some(index))
                .radius(0.0)
        })
        .collect()
}

fn picker_dialog(app: &App, picker: &Picker, k: &Kit, layer: &mut Vec<El>) {
    let (title, placeholder) = match picker.kind {
        PickerKind::Files => ("Go to File", "File name"),
        PickerKind::Symbols => ("Go to Symbol in File", "Name of a function or type"),
        PickerKind::FolderSymbols => ("Go to Symbol in Folder", "Name of a function or type"),
        PickerKind::Folders => ("Open Recent Folder", "Folder"),
        PickerKind::Commands => ("Commands", "Command"),
        PickerKind::Line => ("Go to Line", "Line, or line:column"),
        PickerKind::Search => ("Search in Folder", "Text"),
        PickerKind::Languages => ("Choose Language", "Language"),
        PickerKind::Themes => ("Choose Theme", "Theme"),
        PickerKind::Fonts => ("Choose Font", "Font"),
        PickerKind::TerminalFonts => ("Choose Terminal Font", "Font"),
        PickerKind::References => match &picker.source {
            Source::References(what, _) => (what.title(), "File or text"),
            _ => ("References", "File or text"),
        },
        PickerKind::Branches => ("Switch Branch", "Branch, or the name of a new one"),
        PickerKind::NewBranch => ("New Branch", "Name"),
        PickerKind::Merge => ("Merge Branch", "Branch to merge into the current one"),
        PickerKind::Rebase => ("Rebase onto Branch", "Branch to put the current one on"),
        PickerKind::Stash => ("Stash Changes", "Message, if you like"),
        PickerKind::History => ("File History", "Commit, author or date"),
        PickerKind::Rename => ("Rename", "New name"),
        PickerKind::JoinRoom => ("Join Room", "Invitation, such as https://kod.cafe/r/…"),
        PickerKind::Actions => ("Fix or Change", "Change"),
        PickerKind::Ex => ("Command", "Such as w, q, 12 or %s/old/new/g"),
        PickerKind::Pattern { split: false } => ("Select Matches", "Pattern"),
        PickerKind::Pattern { split: true } => ("Split Selection", "Pattern"),
        PickerKind::Condition => ("Breakpoint Condition", "Such as x > 10"),
    };
    let needs_folder =
        matches!(picker.kind, PickerKind::Files | PickerKind::Search) && app.root.is_none();
    let empty = match picker.kind {
        _ if needs_folder => "Open a folder first",
        PickerKind::Line => "Type a line number, such as 12 or 12:5",
        PickerKind::Rename => "Type the new name",
        PickerKind::JoinRoom if picker.query.text.is_empty() => "Paste the invitation",
        PickerKind::JoinRoom => "Not an invitation, or a part of it is missing",
        PickerKind::NewBranch => "Type the name of the branch",
        PickerKind::Ex if picker.query.text.trim().is_empty() => "Type a command",
        PickerKind::Ex => "Not a command",
        PickerKind::Pattern { .. } => "Type a regular expression",
        PickerKind::Search if picker.query.text.is_empty() => "Type the text to find",
        PickerKind::Search if picker.mistake => "Not a valid pattern",
        PickerKind::Search
        | PickerKind::Fonts
        | PickerKind::TerminalFonts
        | PickerKind::Symbols
        | PickerKind::FolderSymbols
            if picker.searching =>
        {
            "Searching…"
        }
        _ => "No matches",
    };
    let input = TextInput::new(&picker.query)
        .label(title)
        .placeholder(placeholder)
        .leading_icon(k.glyph.search)
        .width(None)
        .autofocus()
        .on_edit_opt(|app: &mut App| app.picker.as_mut().map(|picker| &mut picker.query))
        .on_change(|app: &mut App, _| app.update_picker())
        .build(k)
        .key("picker-query");
    let options = (picker.kind == PickerKind::Search).then(|| {
        let buttons = find::option_buttons(app.find.options, k);
        row().children(buttons)
    });
    let input = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .children(options.is_some().then(|| {
            let toggle = find::replace_toggle(app.find.replacing, k);
            toggle.key("folder-replace-toggle")
        }))
        .child(row().grow(1.0).min_w(0.0).child(input))
        .children(options);
    let replaces = picker.kind == PickerKind::Search && app.find.replacing;
    let replace = replaces.then(|| find::folder_replace(app, !picker.choices.is_empty(), k));

    let choices = picker.choices.clone();
    let (kit, source) = (k.clone(), picker.source.clone());
    let symbols: Vec<_> = match picker.kind {
        PickerKind::Symbols => app.active_doc().map_or_else(Vec::new, |doc| {
            let symbols = doc.symbols.all().iter();
            symbols.map(|s| (s.name.clone(), s.at.line)).collect()
        }),
        _ => Vec::new(),
    };
    let list = PopupList::<App>::new("picker-list", "")
        .label(title)
        .max_height(PICKER_HEIGHT - if replaces { 114.0 } else { 80.0 })
        .from_count(choices.len(), move |index| {
            picker_row(index, &choices[index], &source, &symbols, &kit)
        })
        .active((!picker.choices.is_empty()).then_some(picker.active))
        .empty_message(empty)
        .on_active(|app: &mut App, index| {
            if let Some(picker) = &mut app.picker {
                picker.active = index;
            }
        })
        .on_choose(|app: &mut App, id, tx| {
            if let Ok(index) = id.parse() {
                app.choose(index, tx);
            }
        })
        .build_list(k);

    let mut body = col()
        .w_full()
        .h_full()
        .padding(8.0)
        .gap(6.0)
        .child(input)
        .children(replace)
        .child(list);
    if picker.truncated {
        let note = format!("Showing the first {} matches", picker.choices.len());
        body = body.child(text(note).font(k.ty.small).color(k.c.text_faint).px(8.0));
    }
    Dialog::new("picker", title)
        .header(false)
        .body_padded(false)
        .body_scrollable(false)
        .width(640.0)
        .height(PICKER_HEIGHT)
        .open(true)
        .on_close_tx(|app: &mut App, tx| app.close_picker(tx))
        .child(body)
        .build(k, layer);
}

/// `symbols` are the names and lines of those in the file.
fn picker_row(
    index: usize,
    choice: &Choice,
    source: &Source,
    symbols: &[(String, u32)],
    k: &Kit,
) -> PopupItem {
    let id = index.to_string();
    let detail = |label: String| text(label).font(k.ty.small).color(k.c.text_faint);
    match choice {
        Choice::File(path) => {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            PopupItem::new(id, name).trailing(detail(dir.to_owned()))
        }
        Choice::Command(command) => {
            PopupItem::new(id, command.title()).trailing(detail(shortcut(*command)))
        }
        Choice::Reference(at) => {
            let Source::References(_, list) = source else {
                return PopupItem::new(id, "");
            };
            let found = &list[*at];
            let name = found.path.file_name().unwrap_or_default();
            let line = found.range.start.line + 1;
            let place = format!("{}:{line}", name.to_string_lossy());
            PopupItem::new(id, found.line.clone()).trailing(detail(place))
        }
        Choice::Symbol(at) => match symbols.get(*at) {
            Some((name, line)) => {
                PopupItem::new(id, name.clone()).trailing(detail((line + 1).to_string()))
            }
            None => PopupItem::new(id, ""),
        },
        Choice::FolderSymbol(at) => {
            let Source::Symbols(list) = source else {
                return PopupItem::new(id, "");
            };
            let found = &list[*at].symbol;
            let name = found.place.path.file_name().unwrap_or_default();
            let mut about = name.to_string_lossy().into_owned();
            if !found.container.is_empty() {
                about = format!("{} · {about}", found.container);
            }
            PopupItem::new(id, found.name.clone()).trailing(detail(about))
        }
        Choice::Commit(at) => {
            let Source::Commits(_, list) = source else {
                return PopupItem::new(id, "");
            };
            let commit = &list[*at];
            let who = format!("{}, {}", commit.author, commit.date);
            PopupItem::new(id, commit.title.clone()).trailing(detail(who))
        }
        Choice::Branch(at) => {
            let Source::Branches(list) = source else {
                return PopupItem::new(id, "");
            };
            let branch = &list[*at];
            let about = match (branch.current, branch.remote) {
                (true, _) => "current",
                (_, true) => "remote",
                _ => "",
            };
            PopupItem::new(id, branch.name.clone()).trailing(detail(about.into()))
        }
        Choice::NewBranch(name) => PopupItem::new(id, format!("Create branch {name}")),
        Choice::Stash(message) if message.is_empty() => PopupItem::new(id, "Stash all changes"),
        Choice::Stash(message) => PopupItem::new(id, format!("Stash as {message}")),
        Choice::Condition(condition) if condition.is_empty() => {
            PopupItem::new(id, "Always stop here")
        }
        Choice::Condition(condition) => PopupItem::new(id, format!("Stop when {condition}")),
        Choice::Ex(command) => PopupItem::new(id, command.title()),
        Choice::Pattern(pattern) => PopupItem::new(id, format!("Use {pattern}")),
        Choice::Join(_) => PopupItem::new(id, "Join the room"),
        Choice::Rename(name) => PopupItem::new(id, format!("Rename to {name}")),
        Choice::Action(at) => {
            let Source::Offers(offers) = source else {
                return PopupItem::new(id, "");
            };
            PopupItem::new(id, offers.actions[*at].title.clone())
        }
        Choice::Line(line, _) => PopupItem::new(id, format!("Go to line {}", line + 1)),
        Choice::Language(name) => PopupItem::new(id, picker::language_title(name.as_deref())),
        Choice::Theme(index) => PopupItem::new(id, theme::all()[*index].name.clone()),
        Choice::Font(index) => {
            let Source::Fonts(names) = source else {
                return PopupItem::new(id, "");
            };
            let name = &names[*index];
            let name = if name.is_empty() {
                settings::SAME_FONT
            } else {
                name
            };
            PopupItem::new(id, name)
        }
        Choice::Folder(index) => {
            let Source::Folders(folders) = source else {
                return PopupItem::new(id, "");
            };
            let folder = &folders[*index];
            let name = folder.file_name().unwrap_or(folder.as_os_str());
            let place = folder.parent().unwrap_or(folder).display().to_string();
            PopupItem::new(id, name.to_string_lossy().into_owned()).trailing(detail(place))
        }
        Choice::Match(found) => {
            let name = found.path.rsplit('/').next().unwrap_or_default();
            PopupItem::new(id, found.preview.clone())
                .trailing(detail(format!("{name}:{}", found.line + 1)))
        }
    }
}

pub fn shortcut(command: Command) -> String {
    keys::label(command)
}

fn welcome(k: &Kit) -> El {
    let button = |command: Command| {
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
            .child(
                text(shortcut(command))
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            )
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
            .child(button(Command::OpenRecent))
            .child(button(Command::OpenFile))
            .child(button(Command::NewFile))
            .child(button(Command::JoinRoom))
            .child(button(Command::ShowCommands)),
    )
}

fn notice_bar(notice: &str, k: &Kit) -> El {
    let close = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .help("Dismiss")
        .on_press(App::close_notice)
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

fn status_bar(app: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let label = |label: String| text(label).font(k.ty.small).color(k.c.text_muted);
    let mut left = row().gap(16.0).center_y();
    let mut right = row().gap(16.0).center_y();

    if let Some((mode, pending)) = app.modes.status() {
        let mode = text(mode).font(k.ty.small_medium).color(k.c.text_accent);
        left = left.child(mode.key("mode"));
        if !pending.is_empty() {
            left = left.child(label(pending).key("pending"));
        }
    }
    let doc = app.active_doc();
    let place = app
        .root
        .as_deref()
        .or(doc.and_then(|doc| doc.path.as_deref()));
    if let Some(distro) = place.and_then(wsl::distro) {
        left = left.child(label(format!("WSL: {distro}")).color(k.c.text_accent));
    }
    if app.restricted().is_some() {
        let restricted = label("Restricted".into())
            .color(k.c.warning.fg)
            .key("restricted")
            .role("button")
            .help("Git and language servers are off. Click to trust the folder.")
            .on_press(|app: &mut App| app.ask_trust());
        left = left.child(restricted);
    }
    if !app.git.head.is_empty() {
        let mut head = app.git.head.clone();
        if let Some(repo) = &app.git.repo {
            for (sign, count) in [("↓", repo.behind), ("↑", repo.ahead)] {
                if count > 0 {
                    head += &format!(" {sign}{count}");
                }
            }
        }
        let branch = label(head)
            .key("branch")
            .role("button")
            .help("Switch Branch")
            .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::SwitchBranch, tx));
        left = left.child(branch);
    }
    if let Some(operation) = app.git.repo.as_ref().and_then(|repo| repo.operation) {
        let operation = label(operation.title())
            .color(k.c.warning.fg)
            .key("operation")
            .role("button")
            .help("Show Git")
            .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::ShowGit, tx));
        left = left.child(operation);
    }
    if let Some((agent, last)) = &app.agents.last {
        let agent = label(agent.clone()).color(k.c.text_accent);
        let click = match app.agents.follow {
            true => "You follow its changes. Click to stop that.",
            false => "Click to follow its changes.",
        };
        let agent = agent
            .key("agent")
            .role("button")
            .help(format!("The last thing it did: {last}\n{click}"))
            .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::FollowAgent, tx));
        right = right.child(if app.agents.follow {
            agent.fill(k.c.pressed)
        } else {
            agent
        });
    }
    let count = app.debug.breakpoints.count();
    if count > 0 {
        let plural = if count == 1 { "" } else { "s" };
        let points = label(format!("{count} breakpoint{plural}"))
            .key("breakpoints")
            .role("button")
            .help("Show Breakpoints")
            .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::ShowBreakpoints, tx));
        right = right.child(points);
    }
    if let Some(doc) = doc {
        for server in app
            .lsp
            .servers
            .iter()
            .filter(|server| server.serves(doc.id))
        {
            let name = label(server.name().to_owned());
            right = right.child(match server.stopped() {
                Some(reason) => name.color(k.c.warning.icon).help(reason),
                None => name,
            });
        }
        let linters = doc.language.iter().flat_map(|language| &language.linter);
        for linter in linters {
            if let Some(reason) = app.linters.failed.get(&linter_key(linter)) {
                let name = label(linter.command.clone()).color(k.c.warning.icon);
                right = right.child(name.help(reason));
            }
        }
        let failed = doc.linked.iter().flat_map(|linked| &linked.failed);
        for (name, reason) in failed {
            let name = label(name.clone()).color(k.c.warning.icon);
            right = right.child(name.help(reason));
        }
        let count = |severity| {
            doc.marks
                .iter()
                .filter(|mark| mark.severity == severity)
                .count()
        };
        for (severity, name) in [(Severity::Error, "error"), (Severity::Warning, "warning")] {
            let count = count(severity);
            if count > 0 {
                let plural = if count == 1 { "" } else { "s" };
                let color = severity_color(severity, k);
                right = right.child(
                    label(format!("{count} {name}{plural}"))
                        .color(color)
                        .key(name),
                );
            }
        }
        if let Some(path) = &doc.path {
            let shown = app
                .root
                .as_deref()
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path);
            left = left.child(label(shown.display().to_string()));
        }
        if let Some(viewer) = &doc.viewer {
            right = right.child(label(viewer.details()).key("details"));
        } else {
            let (line, column) = caret(doc);
            let named = doc.columns.as_ref();
            let named = named.and_then(|c| c.name_at(&doc.edit.text, doc.edit.focus));
            if let Some((number, name)) = named {
                let name = label(format!("Column {number}: {name}")).truncate();
                right = right.child(name.max_w(240.0).key("column"));
            }
            right = right
                .child(label(format!("Ln {line}, Col {column}")).key("caret"))
                .child(status::indent_menu(app, doc, k, layer))
                .child(status::ending_menu(app, doc, k, layer))
                .child(
                    label(language_name(doc.language.as_ref()))
                        .key("language")
                        .role("button")
                        .help("Choose the language of this file")
                        .on_press(|app: &mut App, tx: &mut Tx| {
                            app.run(Command::ChooseLanguage, tx)
                        }),
                );
        }
    }
    right = right.child(status::zoom_menu(app, k, layer));
    row()
        .key("status")
        .w_full()
        .h(STATUS_BAR_HEIGHT)
        .px(12.0)
        .center_y()
        .justify_between()
        .fill(k.c.bg_deep)
        .child(left)
        .child(right)
        .child(
            el().key("status-line")
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(1.0)
                .fill(k.c.border_base)
                .a11y_hidden(),
        )
}

fn caret(doc: &Doc) -> (usize, usize) {
    let focus = doc.edit.focus;
    let line = doc.edit.line_of_byte(focus);
    let start = doc.edit.line_range(line).start;
    (line + 1, doc.edit.text[start..focus].chars().count() + 1)
}

fn language_name(language: Option<&Language>) -> String {
    language.map_or_else(|| "Plain Text".into(), |language| language.name.clone())
}

fn prompt_dialog(app: &App, prompt: Prompt, k: &Kit, layer: &mut Vec<El>) {
    let name = |id| app.doc(id).map(Doc::name).unwrap_or_default();
    let (title, description, discard, accept) = match prompt {
        Prompt::CloseTab(id) => (
            format!("Save changes to {}?", name(id)),
            "Your changes will be lost if you don't save them.".into(),
            "Don't Save",
            "Save",
        ),
        Prompt::Quit | Prompt::CloseTabs => {
            let count = match prompt {
                Prompt::CloseTabs => app.unsaved_closing(),
                _ => app.docs.iter().filter(|doc| app.would_lose(doc)).count(),
            };
            let files = if count == 1 {
                "1 file".into()
            } else {
                format!("{count} files")
            };
            (
                format!("Save changes to {files}?"),
                "Your changes will be lost if you don't save them.".into(),
                "Don't Save",
                "Save All",
            )
        }
        Prompt::Delete { permanent } => (
            format!("Delete {}?", app.asked_name()),
            if permanent {
                "This can't be undone.".into()
            } else {
                format!("You can restore it from the {TRASH}.")
            },
            "",
            if permanent {
                "Delete Permanently"
            } else {
                "Delete"
            },
        ),
        Prompt::Move => (
            format!("Move {}?", app.asked_name()),
            format!("It goes to {}.", app.file_ops.goal.display()),
            "",
            "Move",
        ),
        Prompt::Replace => {
            let plan = &app.find.plan;
            let count: usize = plan.iter().map(|change| change.count).sum();
            let matches = if count == 1 { "match" } else { "matches" };
            let files = if plan.len() == 1 { "file" } else { "files" };
            (
                format!("Replace {count} {matches} in {} {files}?", plan.len()),
                "Open files change in the editor, where you can undo it and save them. The others \
                 change on disk, which can't be undone here."
                    .into(),
                "",
                "Replace",
            )
        }
        Prompt::Discard => {
            let asked = &app.scm.asked;
            let what = match &asked[..] {
                [only] => only.path.clone(),
                all => format!("{} files", all.len()),
            };
            (
                format!("Discard the changes in {what}?"),
                "What is not staged will be lost. This can't be undone.".into(),
                "",
                "Discard",
            )
        }
        Prompt::Abort => (
            "Go back to how it was before?".into(),
            "What you have resolved since then will be lost. This can't be undone.".into(),
            "",
            "Abort",
        ),
        Prompt::Skip => (
            "Leave this commit out?".into(),
            "Its changes, and what you have changed or resolved since then, will be lost. This \
             can't be undone."
                .into(),
            "",
            "Skip",
        ),
        Prompt::Rebase => {
            let onto = app.scm.onto.as_deref().unwrap_or_default();
            let is_id = onto.len() >= 40 && onto.bytes().all(|b| b.is_ascii_hexdigit());
            let onto = if is_id { &onto[..8] } else { onto };
            (
                format!("Rebase {} onto {onto}?", app.git.head),
                "Its own commits are made again and get new ids. If you have pushed them, you \
                 need Force Push after this."
                    .into(),
                "",
                "Rebase",
            )
        }
        Prompt::ForcePush => (
            format!("Force push {}?", app.git.head),
            "This replaces the branch on the remote. Others who use it will have to update \
             theirs. git refuses if the remote has commits that you haven't fetched."
                .into(),
            "",
            "Force Push",
        ),
        Prompt::DeleteStash => {
            let stash = app.scm.asked_stash.as_ref();
            let title = stash.map_or("", |stash| &stash.title);
            (
                format!("Delete the stash {title}?"),
                "The changes in it will be lost.".into(),
                "",
                "Delete",
            )
        }
        Prompt::Overwrite(id) => (
            format!("{} changed on disk", name(id)),
            "Another program changed the file since you opened it.".into(),
            "Reload From Disk",
            "Overwrite",
        ),
        Prompt::Trust => {
            let folder = app.trust.asking.as_deref().unwrap_or(Path::new(""));
            (
                format!("Do you trust the files in {}?", folder_name(folder)),
                format!(
                    "{}\n\nGit and language servers can run code from this folder, such as build \
                     scripts. If you don't trust it, you can still read and edit the files.",
                    folder.display()
                ),
                "Don't Trust",
                "Trust",
            )
        }
        Prompt::CreateRoom => {
            let folder = app.root.as_deref().map(folder_name).unwrap_or_default();
            (
                format!("Create a room for {folder}?"),
                format!(
                    "Everybody with the invitation can see the files of the folder, except those \
                     that git ignores and those with secrets, such as .env. The messages go through \
                     {}, which can't read them.\n\nInvite only people you trust. If they can write, \
                     language servers and other programs on your computer may run what they change.",
                    app.config.settings.online_server
                ),
                "Guests Only Read",
                "Guests Can Write",
            )
        }
        Prompt::JoinRoom => {
            let about = app.online.invited_by.as_ref();
            let about = about.map(|one| one.about() + "\n\n").unwrap_or_default();
            let server = app
                .online
                .asked
                .as_ref()
                .map(|invite| invite.server.as_str());
            (
                "Join the room?".into(),
                about
                    + &format!(
                        "You connect through {}. The others see your name, and where you are in the \
                     files. What you write goes into the files of the owner. The room takes the \
                     place of the folder in this window.",
                        server.unwrap_or_default()
                    ),
                "",
                "Join",
            )
        }
        Prompt::InviteFriend => {
            let inviting = app.online.inviting.as_ref();
            let name = inviting.map_or("", |own| &own.friend.username);
            (
                format!("Invite {name}?"),
                inviting.map(Inviting::about).unwrap_or_default(),
                match inviting.is_some_and(Inviting::has_known) {
                    true => "Only Known Computers",
                    false => "",
                },
                "Invite",
            )
        }
    };
    let trust = prompt == Prompt::Trust;
    let plain = trust || matches!(prompt, Prompt::CreateRoom | Prompt::InviteFriend);
    // These can come while the user types, or can't be undone.
    let careful = matches!(
        prompt,
        Prompt::Overwrite(_) | Prompt::Delete { permanent: true }
    );
    let cancel = Button::new("Cancel")
        .variant(ButtonVariant::Ghost)
        .on_press(|app: &mut App, tx: &mut Tx| app.dismiss_prompt(tx))
        .build(k)
        .key("prompt-cancel");
    let cancel = if careful { cancel.autofocus() } else { cancel };
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .children((!trust).then_some(cancel))
        .children((!discard.is_empty()).then(|| {
            Button::new(discard)
                .variant(if plain {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Danger
                })
                .on_press(|app: &mut App, tx: &mut Tx| app.discard_prompt(tx))
                .build(k)
                .key("prompt-discard")
        }))
        .child({
            let accept = Button::new(accept)
                .variant(ButtonVariant::Contrast)
                .on_press(|app: &mut App, tx: &mut Tx| app.accept_prompt(tx))
                .build(k)
                .key("prompt-accept");
            if careful { accept } else { accept.autofocus() }
        });
    Dialog::alert("prompt", title)
        .description(description)
        .width(440.0)
        .fit()
        .open(true)
        .on_close_tx(|app: &mut App, tx| app.dismiss_prompt(tx))
        .child(actions)
        .build(k, layer);
}
