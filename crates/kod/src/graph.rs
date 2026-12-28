//! The tab with the commits of all branches.

use std::rc::Rc;

use kod_core::git::Commit;
use kod_core::git::graph::{self, Details, Line, Node, Part, Ref, Touched};
use rune::{Color, El, Shape, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, file_icon};

use crate::app::{App, Message};
use crate::git;
use crate::history::Start;
use crate::picker::{PickerKind, Source};
use crate::scm::full_path;
use crate::viewer::Viewer;

const ROW: f32 = 26.0;
const COLUMN: f32 = 14.0;
const DOT: f32 = 8.0;
/// Lines further to the right are cut off.
const MAX_COLUMNS: usize = 16;
/// So many commits are read at once.
const STEP: usize = 1000;

#[derive(Default)]
pub struct Graph {
    nodes: Rc<[Node]>,
    /// How many commits were asked for.
    count: usize,
    /// Whether the answer has come.
    known: bool,
    /// The id of a commit.
    selected: Option<String>,
    details: Option<Rc<Details>>,
}

impl Graph {
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
}

impl App {
    pub fn open_graph(&mut self, tx: &mut Tx) {
        let is_graph = |viewer: &Viewer| matches!(viewer, Viewer::Graph);
        let mut docs = self.docs.iter();
        let open = docs.find(|doc| doc.viewer.as_ref().is_some_and(is_graph));
        let id = match open.map(|doc| doc.id) {
            Some(id) => id,
            None => {
                self.graph = Graph {
                    count: STEP,
                    ..Graph::default()
                };
                self.add_page(Viewer::Graph)
            }
        };
        self.load_graph();
        self.select(id, tx);
    }

    /// Reads the commits again, if they are shown somewhere.
    pub fn load_graph(&mut self) {
        let is_graph = |viewer: &Viewer| matches!(viewer, Viewer::Graph);
        let mut docs = self.docs.iter();
        if !docs.any(|doc| doc.viewer.as_ref().is_some_and(is_graph)) {
            return;
        }
        let Some(root) = self.root.clone().filter(|root| self.is_trusted(root)) else {
            self.graph.known = true;
            return;
        };
        let count = self.graph.count;
        self.spawn(move || Message::Graph {
            count,
            nodes: graph::graph(&root, count),
        });
    }

    pub fn graph_came(&mut self, count: usize, nodes: Option<Vec<Node>>) {
        if count != self.graph.count {
            return;
        }
        self.graph.known = true;
        let nodes = nodes.unwrap_or_default();
        if *self.graph.nodes != *nodes {
            self.graph.nodes = nodes.into();
        }
    }

    fn select_commit(&mut self, id: String) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.graph.selected.as_ref() == Some(&id) {
            self.graph.selected = None;
            return;
        }
        self.graph.selected = Some(id.clone());
        self.graph.details = None;
        self.spawn(move || Message::CommitDetails {
            details: graph::details(&root, &id),
            id,
        });
    }

    pub fn details_came(&mut self, id: &str, details: Option<Details>) {
        if self.graph.selected.as_deref() == Some(id) {
            self.graph.details = details.map(Rc::new);
        }
    }

    fn open_touched(&mut self, node: &Node, file: &Touched, tx: &mut Tx) {
        let Some(repo) = &self.git.repo else { return };
        let path = full_path(&repo.top, &file.path);
        let commit = Commit {
            id: node.id.clone(),
            author: node.author.clone(),
            date: node.date.chars().take(10).collect(),
            title: node.title.clone(),
            path: file.path.clone(),
            from: file.from.clone(),
        };
        self.open_diff(path, Start::Commit(commit), tx);
    }
}

fn color(index: usize, k: &Kit) -> Color {
    let colors = [
        k.c.text_accent,
        k.c.success.fg,
        k.c.warning.fg,
        k.c.danger.fg,
        k.c.info.fg,
        k.c.text_muted,
    ];
    colors[index % colors.len()]
}

fn x_of(column: usize) -> f32 {
    COLUMN * (column as f32 + 0.5) + 4.0
}

fn drawing(node: &Node, k: &Kit) -> El {
    let middle = ROW / 2.0;
    let mut shape = Shape::new();
    for &Line {
        part,
        from,
        to,
        color: index,
    } in &node.lines
    {
        let (top, bottom) = match part {
            Part::In => (0.0, middle),
            Part::Out => (middle, ROW),
            Part::By => (0.0, ROW),
        };
        let (from, to) = (x_of(from), x_of(to));
        let points: Vec<[f32; 2]> = if from == to {
            vec![[from, top], [to, bottom]]
        } else {
            let steps = 10;
            let point = |step: i32| {
                let at = step as f32 / steps as f32;
                // It leaves and arrives straight.
                let eased = at * at * (3.0 - 2.0 * at);
                [from + (to - from) * eased, top + (bottom - top) * at]
            };
            (0..=steps).map(point).collect()
        };
        shape = shape.stroke(points, 1.5, color(index, k));
    }
    let x = x_of(node.column);
    let square = |size: f32| [x - size / 2.0, middle - size / 2.0, size, size];
    shape = shape.rect(square(DOT), color(node.color, k));
    // The current commit is hollow.
    if node.refs.iter().any(|name| matches!(name, Ref::Head(_))) {
        shape = shape.rect(square(DOT - 3.0), k.c.page);
    }
    let width = node.width.clamp(1, MAX_COLUMNS) as f32 * COLUMN + 8.0;
    el().w(width)
        .h(ROW)
        .clip_rounded(0.0)
        .shape(shape)
        .a11y_hidden()
}

fn label(name: &Ref, k: &Kit) -> El {
    let (name, ink) = match name {
        Ref::Head(name) => (name, k.c.text_accent),
        Ref::Branch(name) => (name, k.c.success.fg),
        Ref::Remote(name) => (name, k.c.text_muted),
        Ref::Tag(name) => (name, k.c.warning.fg),
    };
    row()
        .px(5.0)
        .h(17.0)
        .center_y()
        .border(1.0, ink.alpha(0.5))
        .child(text(name.clone()).font(k.ty.small).color(ink).nowrap())
}

fn commit_row(node: &Node, selected: bool, k: &Kit) -> El {
    let id = node.id.clone();
    let faint = |label: &str| {
        text(label.to_owned())
            .font(k.ty.small)
            .color(k.c.text_faint)
            .truncate()
    };
    let row = row()
        .role("button")
        .label(node.title.clone())
        .w_full()
        .h(ROW)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .hover(k.c.hover)
        .on_press(move |app: &mut App| app.select_commit(id.clone()))
        .child(drawing(node, k))
        .children(node.refs.iter().map(|name| label(name, k)))
        .child(
            text(node.title.clone())
                .font(k.ty.small)
                .color(k.c.text_base)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(faint(&node.author).max_w(140.0))
        .child(faint(&node.date).w(110.0))
        .child(
            faint(&node.id[..node.id.len().min(8)])
                .font(k.ty.mono)
                .w(70.0),
        );
    if selected { row.fill(k.c.pressed) } else { row }
}

pub fn view(app: &App, height: f32, k: &Kit) -> El {
    let nodes = Rc::clone(&app.graph.nodes);
    if nodes.is_empty() {
        let note = if app.graph.known {
            "There are no commits"
        } else {
            "Loading…"
        };
        let note = text(note).font(k.ty.small).color(k.c.text_faint);
        return col().w_full().h(height).center().child(note);
    }
    // One more row asks for more.
    let more = nodes.len() >= app.graph.count;
    let selected = app.graph.selected.clone();
    let (keys, kit, count) = (Rc::clone(&nodes), k.clone(), nodes.len());
    let version = (Rc::as_ptr(&nodes).cast::<()>() as usize, count);
    let chosen = selected.clone();
    let list = col()
        .key("graph-rows")
        .w_full()
        .virtual_rows(
            count + usize::from(more),
            ROW,
            move |_: &App, at| match keys.get(at) {
                Some(node) => format!("commit-{}", node.id).into(),
                None => "graph-more".into(),
            },
            move |_: &App, at| match nodes.get(at) {
                Some(node) => commit_row(node, chosen.as_ref() == Some(&node.id), &kit),
                None => row().w_full().h(ROW).center().child(
                    Button::new("Load More")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(|app: &mut App, _: &mut Tx| {
                            app.graph.count += STEP;
                            app.load_graph();
                        })
                        .build(&kit),
                ),
            },
        )
        .virtual_rows_version(version);
    let list = col()
        .key("graph-list")
        .w_full()
        .h_full()
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(list);
    let page = col().key("graph").w_full().h(height).child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(k.scroll_bar(list)),
    );
    let mut nodes = app.graph.nodes.iter();
    let node = nodes.find(|node| Some(&node.id) == selected.as_ref());
    page.children(node.map(|node| details(app, node, (height * 0.42).max(120.0), k)))
}

fn details(app: &App, node: &Node, height: f32, k: &Kit) -> El {
    let button = |label: &str, key: &'static str, act: fn(&mut App, String, &mut Tx)| {
        let id = node.id.clone();
        Button::new(label)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |app: &mut App, tx: &mut Tx| act(app, id.clone(), tx))
            .build(k)
            .key(key)
    };
    let close = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Close")
        .on_press(|app: &mut App, _: &mut Tx| app.graph.selected = None)
        .build(k)
        .key("commit-close");
    let known = app.graph.details.clone();
    let author = known
        .as_ref()
        .map_or(&node.author, |details| &details.author);
    let header = row()
        .w_full()
        .h(30.0)
        .pl(12.0)
        .pr(4.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.bg_deep)
        .child(
            text(format!("{author}, {}", node.date))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(button("Copy ID", "commit-copy", |_, id, tx| tx.copy(id)))
        .child(button("New Branch Here", "commit-branch", |app, id, tx| {
            let source = Source::Name(id.as_str().into());
            app.open_picker_with(PickerKind::NewBranch, source, "", tx);
        }))
        .child(close);
    let message = known
        .as_ref()
        .map_or(&node.title, |details| &details.message);
    let mut body = col().w_full().py(10.0).child(
        text(message.clone())
            .font(k.ty.small)
            .color(k.c.text_base)
            .wrap()
            .selectable(true)
            .px(12.0)
            .pb(8.0),
    );
    let files = known.iter().flat_map(|details| &details.files);
    for file in files {
        let (letter, ink) = git::badge(file.state, k);
        let name = file.path.rsplit('/').next().unwrap_or_default();
        let (own, commit) = (file.clone(), node.clone());
        body = body.child(
            row()
                .key(format!("touched-{}", file.path))
                .role("button")
                .label(file.path.clone())
                .w_full()
                .h(24.0)
                .px(12.0)
                .gap(8.0)
                .center_y()
                .hover(k.c.hover)
                .on_press(move |app: &mut App, tx: &mut Tx| app.open_touched(&commit, &own, tx))
                .child(text(letter).font(k.ty.small_medium).color(ink).w(12.0))
                .child(rune::icon(file_icon(name), 14.0))
                .child(
                    text(file.path.clone())
                        .font(k.ty.small)
                        .color(k.c.text_base)
                        .truncate(),
                ),
        );
    }
    let body = col()
        .key("commit-body")
        .w_full()
        .h(height - 31.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(body);
    col()
        .key("commit-details")
        .w_full()
        .h(height)
        .child(el().w_full().h(1.0).fill(k.c.border_base))
        .child(header)
        .child(k.scroll_bar(body))
}
