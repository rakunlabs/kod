//! The tab that changes the last commits of a branch. It lists them like the graph, with the newest
//! at the top.

use kod_core::git::plan::{self, Action, Plan, Planned, Step};
use rune::{Drag, El, Icon, Key, KeyEvent, Mods, Phase, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SegmentedControl, TextArea};

use crate::app::{App, DocId, Message, editor_key};
use crate::viewer::Viewer;

const ROW: f32 = 30.0;
const BAR: f32 = 38.0;
const MESSAGE: f32 = 170.0;

static GRIP: Icon = Icon {
    name: "kod-grip",
    view: 16.0,
    body: r#"<path d="M3 4.5H13M3 7.5H13M3 10.5H13" fill="none" stroke="currentColor"/>"#,
};

const ACTIONS: [(Action, &str); 5] = [
    (Action::Keep, "Keep"),
    (Action::Squash, "Squash"),
    (Action::Fixup, "Fixup"),
    (Action::Stop, "Stop"),
    (Action::Drop, "Drop"),
];

pub struct Rebase {
    plan: Plan,
    /// The newest first.
    lines: Vec<Line>,
    /// The index of the line whose message is shown.
    active: usize,
}

struct Line {
    commit: Planned,
    action: Action,
    message: TextEdit,
}

impl Line {
    fn step(&self) -> Step {
        let changed = self.message.text.trim() != self.commit.message;
        Step {
            id: self.commit.id.clone(),
            action: self.action,
            message: (changed && self.has_message()).then(|| self.message.text.clone()),
        }
    }

    fn has_message(&self) -> bool {
        !matches!(self.action, Action::Fixup | Action::Drop)
    }
}

impl Rebase {
    fn new(plan: Plan) -> Self {
        let lines = plan.commits.iter().map(|commit| Line {
            message: TextEdit::new(commit.message.clone()),
            commit: commit.clone(),
            action: Action::Keep,
        });
        Self {
            lines: lines.collect(),
            plan,
            active: 0,
        }
    }

    pub fn steps(&self) -> Vec<Step> {
        self.lines.iter().map(Line::step).collect()
    }

    fn is_changed(&self) -> bool {
        let mut lines = self.steps().into_iter().zip(&self.plan.commits);
        lines.any(|(step, commit)| {
            step.id != commit.id || step.action != Action::Keep || step.message.is_some()
        })
    }

    /// Moves a line, which stays the active one.
    fn put(&mut self, from: usize, to: usize) {
        let to = to.min(self.lines.len() - 1);
        let line = self.lines.remove(from);
        self.lines.insert(to, line);
        self.active = to;
    }

    fn key(&mut self, event: &KeyEvent) -> bool {
        let last = self.lines.len() - 1;
        let active = self.active;
        match (&event.key, event.mods) {
            (Key::Up, Mods::NONE) => self.active = active.saturating_sub(1),
            (Key::Down, Mods::NONE) => self.active = (active + 1).min(last),
            (Key::Up, Mods::ALT) => self.put(active, active.saturating_sub(1)),
            (Key::Down, Mods::ALT) => self.put(active, active + 1),
            (Key::Text(letter), Mods::NONE) => {
                // As git's own list has them.
                self.lines[active].action = match letter.as_str() {
                    "p" => Action::Keep,
                    "s" => Action::Squash,
                    "f" => Action::Fixup,
                    "e" => Action::Stop,
                    "d" => Action::Drop,
                    _ => return false,
                };
            }
            _ => return false,
        }
        true
    }
}

impl App {
    /// Reads the commits from `from` on, or those that are not pushed.
    pub fn plan_rebase(&mut self, from: Option<String>) {
        if let Some(repo) = &self.git.repo {
            let top = repo.top.clone();
            self.spawn_here(move || Message::RebasePlanned(plan::plan(&top, from.as_deref())));
        }
    }

    pub fn rebase_planned(&mut self, plan: Result<Plan, String>, tx: &mut Tx) {
        match plan {
            Ok(plan) => {
                self.rebase = Some(Rebase::new(plan));
                let id = self.rebase_tab();
                let id = id.unwrap_or_else(|| self.add_page(Viewer::Rebase));
                self.select(id, tx);
            }
            Err(e) => self.notice = Some(e),
        }
    }

    fn rebase_tab(&self) -> Option<DocId> {
        let is_rebase = |viewer: &Viewer| matches!(viewer, Viewer::Rebase);
        let mut docs = self.docs.iter();
        let open = docs.find(|doc| doc.viewer.as_ref().is_some_and(is_rebase));
        open.map(|doc| doc.id)
    }

    /// Closes the tab, as its commits are not those of the branch any more.
    pub fn close_rebase(&mut self, tx: &mut Tx) {
        self.rebase = None;
        if let Some(id) = self.rebase_tab() {
            self.remove(id, tx);
        }
    }

    fn start_rebase(&mut self) {
        if let Some(rebase) = &self.rebase {
            self.git_rebase(rebase.plan.clone(), rebase.steps());
        }
    }
}

pub fn view(app: &App, id: DocId, height: f32, k: &Kit) -> El {
    let small = |label: String| text(label).font(k.ty.small).color(k.c.text_muted);
    let page = col().key("rebase").w_full().h(height);
    let Some(rebase) = &app.rebase else {
        return page
            .center()
            .child(small("There is nothing to rebase".into()));
    };
    let steps = rebase.steps();
    let problem = plan::problem(&steps);
    let pushed = rebase.lines.iter().any(|line| line.commit.pushed);
    let (note, ink) = match problem {
        Some(problem) => (problem, k.c.danger.fg),
        None if pushed => (
            "Some of these are pushed already, so you will need Force Push",
            k.c.warning.fg,
        ),
        None => ("", k.c.text_muted),
    };
    let ready = problem.is_none() && rebase.is_changed() && !app.is_git_running();
    let start = Button::new("Start Rebase")
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Small)
        .disabled(!ready)
        .on_press(|app: &mut App, _: &mut Tx| app.start_rebase())
        .build(k)
        .key("rebase-start");
    let count = match rebase.lines.len() {
        1 => "1 commit".to_owned(),
        count => format!("{count} commits"),
    };
    let edge = || el().w_full().h(1.0).fill(k.c.border_base).a11y_hidden();
    let bar = row()
        .w_full()
        .h(BAR)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .child(small(format!("{count} of {}", app.git.head)).color(k.c.text_base))
        .child(
            small(note.into())
                .color(ink)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(start);
    let rows = rebase.lines.iter().enumerate();
    let rows = rows.map(|(at, line)| line_row(at, line, at == rebase.active, k));
    let list = col()
        .key(editor_key(id))
        .w_full()
        .h((height - BAR - MESSAGE - 2.0).max(ROW))
        .focusable(true)
        .no_focus_ring()
        .on_key(|app: &mut App, event: &KeyEvent, tx| {
            let Some(rebase) = &mut app.rebase else {
                return false;
            };
            let used = rebase.key(event);
            if used {
                let id = &rebase.lines[rebase.active].commit.id;
                tx.scroll_into_view(format!("step-{id}"));
            }
            used
        })
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .chain_scroll_offset(app.scrolls.keep(id, editor_key(id)))
        .children(rows);
    page.child(bar)
        .child(edge())
        .child(k.scroll_bar(list))
        .child(edge())
        .child(message(&rebase.lines[rebase.active], k))
}

fn line_row(at: usize, line: &Line, active: bool, k: &Kit) -> El {
    let title = line.message.text.trim().lines().next().unwrap_or_default();
    let (sign, ink) = match line.action {
        Action::Keep => ("", k.c.text_base),
        Action::Squash | Action::Fixup => ("↓", k.c.text_muted),
        Action::Stop => ("", k.c.warning.fg),
        Action::Drop => ("", k.c.text_faint),
    };
    let faint = |label: &str| {
        text(label.to_owned())
            .font(k.ty.small)
            .color(k.c.text_faint)
            .truncate()
    };
    let mut label = text(title.to_owned())
        .font(k.ty.small)
        .color(ink)
        .truncate()
        .grow(1.0)
        .min_w(0.0);
    if line.action == Action::Drop {
        label = label.strike(0, title.len(), None);
    }
    let grip = row()
        .key(format!("step-grip-{}", line.commit.id))
        .label("Drag to move")
        .h_full()
        .px(8.0)
        .center_y()
        .cursor(rune::Cursor::Grab)
        .on_drag(move |app: &mut App, drag: &mut Drag, _| {
            let Some(rebase) = &mut app.rebase else {
                return;
            };
            match drag.phase {
                Phase::Down => {
                    drag.data = at as f32;
                    rebase.active = at;
                }
                Phase::Move => {
                    let to = (drag.data + drag.dy / ROW).round().max(0.0);
                    rebase.put(rebase.active, to as usize);
                }
                Phase::Up => {}
            }
        })
        .child(rune::icon(&GRIP, 16.0).color(k.c.text_faint));
    let chosen = ACTIONS
        .iter()
        .position(|(action, _)| *action == line.action);
    let choice = SegmentedControl::new(&ACTIONS.map(|(_, name)| name), chosen)
        .segment_active_fill(chosen.unwrap_or(0), k.c.layer_04)
        .label("What to do with the commit")
        .fit()
        .flat()
        .on_pick(move |app: &mut App, index, _| {
            if let Some(rebase) = &mut app.rebase {
                rebase.active = at;
                rebase.lines[at].action = ACTIONS[index].0;
            }
        })
        .build(k)
        .key(format!("step-action-{}", line.commit.id));
    let squashed = matches!(line.action, Action::Squash | Action::Fixup);
    let row = row()
        .key(format!("step-{}", line.commit.id))
        .role("option")
        .label(title.to_owned())
        .w_full()
        .h(ROW)
        .shrink_by(0.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .hover(k.c.hover)
        .on_press(move |app: &mut App| {
            if let Some(rebase) = &mut app.rebase {
                rebase.active = at;
            }
        })
        .child(grip)
        .child(choice)
        .children(squashed.then(|| faint(sign).help("Becomes a part of the commit below")))
        .child(label)
        .child(faint(&line.commit.author).max_w(140.0))
        .child(faint(&line.commit.date).w(110.0))
        .child(faint(&line.commit.id[..8]).font(k.ty.mono).w(70.0));
    if active { row.fill(k.c.pressed) } else { row }
}

/// Where the message of the active commit can be changed.
fn message(line: &Line, k: &Kit) -> El {
    let small = |label: &str| {
        text(label.to_owned())
            .font(k.ty.small)
            .color(k.c.text_faint)
            .wrap()
    };
    let about = match line.action {
        Action::Keep => "Message",
        Action::Squash => "Message, which is added to that of the commit below",
        Action::Fixup => "The commit below takes the changes and keeps its own message",
        Action::Stop => "Message. The rebase stops after this commit, so that you can change it",
        Action::Drop => "The branch loses this commit and its changes",
    };
    let id = line.commit.id.clone();
    let area = line.has_message().then(|| {
        TextArea::new(&line.message)
            .label("Commit message")
            .auto_grow(4, 6)
            .width(None)
            .on_edit_opt(move |app: &mut App| {
                let lines = &mut app.rebase.as_mut()?.lines;
                let line = lines.iter_mut().find(|line| line.commit.id == id)?;
                Some(&mut line.message)
            })
            .build(k)
            .key(format!("step-message-{}", line.commit.id))
    });
    col()
        .w_full()
        .h(MESSAGE)
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .child(small(about))
        .children(area)
}
