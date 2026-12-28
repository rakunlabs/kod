//! The panel under the editor with the calls, the variables and the output of a program.

use kod_core::command::Command;
use rune::{
    Color, Cx, Drag, El, Icon, Key, KeyEvent, Mods, Phase, ScrollSpec, Tx, col, el, row, text,
};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, TextInput};

use super::{Kind, MAX_ELEMENTS, Session, State, breakpoints, short_name};
use crate::app::App;
use crate::view::shortcut;

const HEADER_HEIGHT: f32 = 30.0;
const ROW_HEIGHT: f32 = 22.0;
const MIN_HEIGHT: f32 = 120.0;
/// What is left of the editor when the panel is as high as it can be.
const EDITOR_HEIGHT: f32 = 120.0;

macro_rules! icon {
    ($name:ident, $id:literal, $path:literal) => {
        static $name: Icon = Icon {
            name: $id,
            view: 16.0,
            body: concat!("<path d=\"", $path, "\" fill=\"currentColor\"/>"),
        };
    };
}
icon!(CONTINUE, "kod-continue", "M3 3H5V13H3ZM6.5 3L14 8L6.5 13Z");
icon!(PAUSE, "kod-pause", "M4 3H7V13H4ZM9 3H12V13H9Z");
icon!(START, "kod-start", "M4 2.5L13 8L4 13.5Z");
icon!(STOP, "kod-stop", "M3.5 3.5H12.5V12.5H3.5Z");
icon!(
    OVER,
    "kod-step-over",
    "M2 8V4H11V2L14.5 5L11 8V6H4V8ZM6.5 10H9.5V13H6.5Z"
);
icon!(
    INTO,
    "kod-step-into",
    "M7 2H9V6H11.5L8 9.5L4.5 6H7ZM6.5 11H9.5V14H6.5Z"
);
icon!(
    OUT,
    "kod-step-out",
    "M8 2L11.5 5.5H9V9.5H7V5.5H4.5ZM6.5 11H9.5V14H6.5Z"
);
icon!(
    RESTART,
    "kod-restart",
    "M3 4H11V2L14.5 5L11 8V6H5V11H13V13H3Z"
);

pub fn panel(app: &App, room: f32, cx: &mut Cx<App>, k: &Kit) -> Option<El> {
    let debug = &app.debug;
    if !debug.open {
        return None;
    }
    let most = (room - EDITOR_HEIGHT).max(MIN_HEIGHT);
    let height = debug.height.unwrap_or(room * 0.4).clamp(MIN_HEIGHT, most);
    let handle = el()
        .key("debug-resize")
        .pin(Some(0.0), Some(-3.0), Some(0.0), None)
        .h(6.0)
        .cursor(rune::Cursor::ResizeRow)
        .on_drag(move |app: &mut App, drag: &mut Drag, _| match drag.phase {
            Phase::Down => drag.data = height,
            Phase::Move => {
                app.debug.height = Some((drag.data - drag.dy).clamp(MIN_HEIGHT, most));
            }
            Phase::Up => {}
        });
    let width = cx.layout_size("debug-panel").map_or(800.0, |size| size[0]);
    let line = || el().w(1.0).h_full().fill(k.c.border_muted);
    let points = if debug.session.is_some() { 0.2 } else { 0.35 };
    let mut body = row().w_full().grow(1.0).min_h(0.0);
    if let Some(session) = &debug.session {
        body = body
            .child(calls(session, k).w(width * 0.2))
            .child(line())
            .child(variables(session, k).w(width * 0.3))
            .child(line());
    }
    let body = body
        .child(console(app, k).grow(1.0).min_w(0.0))
        .child(line())
        .child(breakpoints::list(app, k).w(width * points));
    let panel = col()
        .key("debug-panel")
        .w_full()
        .h(height)
        .fill(k.c.page)
        .child(el().w_full().h(1.0).fill(k.c.border_base))
        .child(header(app, k))
        .child(body)
        .child(handle);
    Some(panel)
}

fn header(app: &App, k: &Kit) -> El {
    let session = app.debug.session.as_ref();
    let button = |key: &'static str, glyph, command: Command| {
        let label = match shortcut(command) {
            keys if keys.is_empty() => command.title().to_owned(),
            keys => format!("{} ({keys})", command.title()),
        };
        IconButton::new(glyph)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label(label)
            .disabled(!app.can_debug(command))
            .on_press(move |app: &mut App, tx: &mut Tx| app.run(command, tx))
            .build(k)
            .key(key)
    };
    let (state, color) = match session.map(|session| session.state) {
        None => ("Not running".into(), k.c.text_faint),
        Some(State::Building) => ("Preparing…".into(), k.c.text_muted),
        Some(State::Starting) => ("Starting…".into(), k.c.text_muted),
        Some(State::Running) => ("Running".into(), k.c.success.fg),
        Some(State::Stopped { thread }) => {
            let session = session.map(|s| (&s.reason, &s.threads));
            let (reason, threads) = session.map_or(("", &[][..]), |(r, t)| (r.as_str(), &t[..]));
            let name = threads.iter().find(|known| known.id == thread);
            let state = match name.filter(|_| threads.len() > 1) {
                Some(name) => format!("Stopped: {reason}, {}", name.name),
                None => format!("Stopped: {reason}"),
            };
            (state, k.c.warning.fg)
        }
    };
    let main = match session.map(|session| session.state) {
        Some(State::Stopped { .. }) => button("debug-main", &CONTINUE, Command::Debug),
        Some(_) => button("debug-main", &PAUSE, Command::PauseProgram),
        None => button("debug-main", &START, Command::Debug),
    };
    let close = IconButton::new(k.glyph.chevron_down)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Hide Panel")
        .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::ToggleDebugPanel, tx))
        .build(k)
        .key("debug-hide");
    row()
        .w_full()
        .h(HEADER_HEIGHT)
        .px(6.0)
        .gap(2.0)
        .center_y()
        .fill(k.c.bg_deep)
        .child(main)
        .child(button("debug-over", &OVER, Command::StepOver))
        .child(button("debug-into", &INTO, Command::StepInto))
        .child(button("debug-out", &OUT, Command::StepOut))
        .child(button("debug-restart", &RESTART, Command::RestartDebugging))
        .child(button("debug-stop", &STOP, Command::StopDebugging))
        .child(
            text(state)
                .key("debug-state")
                .font(k.ty.small)
                .color(color)
                .truncate()
                .px(8.0)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(close)
}

fn list(key: &'static str, title: &'static str, k: &Kit) -> El {
    let title = text(title).font(k.ty.small).color(k.c.text_faint);
    col()
        .key(key)
        .h_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(row().h(ROW_HEIGHT).px(10.0).center_y().child(title))
}

fn calls(session: &Session, k: &Kit) -> El {
    let stopped = session.stopped().is_some();
    let rows = session.frames.iter().enumerate().map(|(index, frame)| {
        let active = stopped && index == session.frame;
        let ink = match &frame.place {
            Some(_) if stopped => k.c.text_base,
            _ => k.c.text_faint,
        };
        let place = frame.place.as_ref().map(|(path, line)| {
            text(format!("{}:{}", short_name(path), line + 1))
                .font(k.ty.small)
                .color(k.c.text_faint)
        });
        row()
            .key(format!("call-{index}"))
            .role("button")
            .label(frame.name.clone())
            .w_full()
            .h(ROW_HEIGHT)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .fill(if active {
                k.c.pressed
            } else {
                Color::TRANSPARENT
            })
            .hover(k.c.hover)
            .on_press(move |app: &mut App, tx: &mut Tx| app.select_frame(index, tx))
            .child(
                text(frame.name.clone())
                    .font(k.ty.small)
                    .color(ink)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .children(place)
    });
    list("debug-calls", "Calls", k).children(rows)
}

fn variables(session: &Session, k: &Kit) -> El {
    let mut rows = Vec::new();
    for scope in &session.scopes {
        let path = vec![scope.name.clone()];
        let open = session.open.contains(&path);
        let name = text(scope.name.clone())
            .font(k.ty.small)
            .color(k.c.text_muted);
        rows.push(variable_row(path.clone(), Some(open), k).child(name));
        if open {
            add_variables(session, &path, scope.reference, 0, &mut rows, k);
        }
    }
    list("debug-variables", "Variables", k).children(rows)
}

fn variable_row(path: Vec<String>, open: Option<bool>, k: &Kit) -> El {
    let arrow = match open {
        Some(true) => "▾",
        Some(false) => "▸",
        None => "",
    };
    let arrow = text(arrow).font(k.ty.small).color(k.c.text_faint);
    let depth = path.len() as f32 - 1.0;
    let row = row()
        .key(format!("variable-{}", path.join("/")))
        .w_full()
        .h(ROW_HEIGHT)
        .pl(8.0 + depth * 12.0)
        .pr(10.0)
        .gap(4.0)
        .center_y()
        .child(row().w(12.0).child(arrow));
    if open.is_none() {
        return row;
    }
    row.role("button")
        .label(path.last().cloned().unwrap_or_default())
        .hover(k.c.hover)
        .on_press(move |app: &mut App, _: &mut Tx| app.toggle_variable(path.clone()))
}

fn add_variables(
    session: &Session,
    path: &[String],
    reference: i64,
    elements: u64,
    rows: &mut Vec<El>,
    k: &Kit,
) {
    let known = session.variables.get(&reference);
    for variable in known.into_iter().flatten() {
        let mut path = path.to_vec();
        path.push(variable.name.clone());
        let has_parts = variable.reference > 0;
        let open = has_parts.then(|| session.open.contains(&path));
        let mono = k.ty.mono;
        let name = text(variable.name.clone())
            .font(mono)
            .color(k.c.text_accent);
        let value = if variable.value.is_empty() {
            variable.kind.clone()
        } else {
            variable.value.replace('\n', " ")
        };
        let mut row = variable_row(path.clone(), open, k).child(name).child(
            text(value)
                .font(mono)
                .color(k.c.text_base)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
        if !variable.kind.is_empty() {
            row = row.help(format!("{}: {}", variable.kind, variable.value));
        }
        rows.push(row);
        if open == Some(true) {
            let (reference, elements) = (variable.reference, variable.elements);
            add_variables(session, &path, reference, elements, rows, k);
        }
    }
    let shown = known.map_or(0, |known| known.len() as u64);
    if shown == MAX_ELEMENTS && elements > shown {
        let mut path = path.to_vec();
        path.push("…".into());
        let more = text(format!("{} more", elements - shown));
        let more = more.font(k.ty.small).color(k.c.text_faint);
        rows.push(variable_row(path, None, k).child(more));
    }
}

fn console(app: &App, k: &Kit) -> El {
    // Lines of one kind are one text, so there are fewer of them to draw.
    let mut parts: Vec<(Kind, String)> = Vec::new();
    for line in &app.debug.output {
        match parts.last_mut() {
            Some((kind, text)) if *kind == line.kind => {
                text.push('\n');
                text.push_str(&line.text);
            }
            _ => parts.push((line.kind, line.text.clone())),
        }
    }
    let parts = parts.into_iter().map(|(kind, part)| {
        let color = match kind {
            Kind::Program => k.c.text_base,
            Kind::Error => k.c.danger.fg,
            Kind::Note => k.c.text_muted,
            Kind::Input => k.c.text_accent,
        };
        let part = text(part).font(k.ty.mono).color(color);
        part.wrap().selectable(true).w_full()
    });
    let output = col()
        .key("debug-output")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(10.0)
        .py(6.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .children(parts);
    let input = TextInput::new(&app.debug.input)
        .label("Console")
        .placeholder("Type an expression to see its value")
        .width(None)
        .on_edit(|app: &mut App| &mut app.debug.input)
        .on_key_preview(|app: &mut App, event: &KeyEvent, tx| {
            if event.mods != Mods::NONE || app.debug.input.preedit().is_some() {
                return false;
            }
            match event.key {
                Key::Enter => app.run_console(),
                Key::Up => app.recall(true),
                Key::Down => app.recall(false),
                Key::Escape => app.focus_editor(tx),
                _ => return false,
            }
            true
        })
        .build(k)
        .key("debug-input");
    col()
        .h_full()
        .child(output)
        .child(row().w_full().padding(6.0).child(input))
}
