//! The tab with the commits of all branches.

use std::rc::Rc;

use kod_core::command::Command;
use kod_core::git::Commit;
use kod_core::git::graph::{self, Details, Line, Node, Part, Ref, Touched};
use rune::{Color, El, Shape, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, file_icon};

use crate::app::{App, Message};
use crate::git;
use crate::history::Start;
use crate::picker::{PickerKind, Source};
use crate::scm::full_path;
use crate::tabs::{ContextMenu, Target};
use crate::viewer::Viewer;

const ROW: f32 = 26.0;
const COLUMN: f32 = 14.0;
const DOT: f32 = 8.0;
const GAP: f32 = 8.0;
const LABEL_PAD: f32 = 5.0;
/// Longer names of branches and tags are cut.
const MAX_LABEL: f32 = 180.0;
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
    /// The id of a commit.
    pub fn id(&self, at: usize) -> Option<String> {
        self.nodes.get(at).map(|node| node.id.clone())
    }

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
            // The menu would be about another commit.
            self.context
                .take_if(|menu| matches!(menu.on, Target::Commit(_)));
            self.graph.nodes = nodes.into();
        }
    }

    /// The index of the commit that is chosen in the graph.
    pub fn selected_commit(&self) -> Option<usize> {
        let doc = self.active_doc()?;
        let id = self.graph.selected.as_ref()?;
        let shown = matches!(doc.viewer, Some(Viewer::Graph));
        let mut nodes = self.graph.nodes.iter();
        nodes.position(|node| shown && node.id == *id)
    }

    pub fn can_run_on_commit(&self, command: Command, at: usize) -> bool {
        if command == Command::CopyCommitId {
            return true;
        }
        let repo = self.git.repo.as_ref();
        let node = self.graph.nodes.get(at);
        // The current branch has it already.
        let is_head = node.is_some_and(is_head);
        let changes = matches!(command, Command::CherryPick | Command::RebaseHere);
        repo.is_some_and(|repo| repo.operation.is_none()) && !(changes && is_head)
    }

    pub fn run_on_commit(&mut self, command: Command, at: usize, tx: &mut Tx) {
        let Some(node) = self.graph.nodes.get(at) else {
            return;
        };
        let (id, is_merge) = (node.id.clone(), node.parents.len() > 1);
        match command {
            Command::CherryPick => self.pick(id, is_merge, false),
            Command::RevertCommit => self.pick(id, is_merge, true),
            Command::RebaseHere => self.ask_rebase(id),
            Command::EditFromHere => self.plan_rebase(Some(id)),
            Command::BranchHere => {
                let source = Source::Name(id.as_str().into());
                self.open_picker_with(PickerKind::NewBranch, source, "", tx);
            }
            Command::CopyCommitId => tx.copy(id),
            _ => {}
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

fn is_head(node: &Node) -> bool {
    node.refs.iter().any(|name| matches!(name, Ref::Head(_)))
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
    if is_head(node) {
        shape = shape.rect(square(DOT - 3.0), k.c.page);
    }
    let width = node.width.clamp(1, MAX_COLUMNS) as f32 * COLUMN + 8.0;
    el().w(width)
        .h(ROW)
        .clip_rounded(0.0)
        .shape(shape)
        .a11y_hidden()
}

fn about(name: &Ref, k: &Kit) -> (String, Color) {
    let (name, ink) = match name {
        Ref::Head(name) => (name, k.c.text_accent),
        Ref::Branch(name) => (name, k.c.success.fg),
        Ref::Remote(name) => (name, k.c.text_muted),
        Ref::Tag(name) => (name, k.c.warning.fg),
    };
    (name.clone(), ink)
}

fn label((name, ink): (String, Color), k: &Kit) -> El {
    row()
        .px(LABEL_PAD)
        .h(17.0)
        .shrink_by(0.0)
        .max_w(MAX_LABEL)
        .center_y()
        .border(1.0, ink.alpha(0.5))
        .child(text(name).font(k.ty.small).color(ink).truncate().min_w(0.0))
}

/// How many names have room. The first one always has, as it is cut if it is long.
fn fitting(widths: impl Iterator<Item = f32>, room: f32) -> usize {
    let ends = widths.scan(0.0, |used, width| {
        *used += width.min(MAX_LABEL) + GAP;
        Some(*used)
    });
    ends.take_while(|used| *used <= room).count().max(1)
}

/// The names of a commit that have room, and how many more there are.
fn labels(node: &Node, room: f32, k: &Kit) -> Vec<El> {
    let widths = node.refs.iter().map(|name| {
        let (name, _) = about(name, k);
        rune::text::advance(&name, k.ty.small) + 2.0 * LABEL_PAD + 2.0
    });
    let count = fitting(widths, room).min(node.refs.len());
    let shown = node.refs[..count].iter();
    let mut labels: Vec<_> = shown.map(|name| label(about(name, k), k)).collect();
    let more = &node.refs[count..];
    if !more.is_empty() {
        let names = more.iter().map(|name| about(name, k).0);
        let names = names.collect::<Vec<_>>().join("\n");
        let more = label((format!("+{}", more.len()), k.c.text_muted), k);
        labels.push(more.key("more-names").help(names));
    }
    labels
}

fn commit_row(at: usize, node: &Node, selected: bool, width: f32, k: &Kit) -> El {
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
        .on_secondary_press(move |app: &mut App, press, _| {
            app.context = Some(ContextMenu::new(press, Target::Commit(at)));
        })
        .child(drawing(node, k))
        .children(labels(node, width * 0.3, k))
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

pub fn view(app: &App, [width, height]: [f32; 2], k: &Kit) -> El {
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
                Some(node) => commit_row(at, node, chosen.as_ref() == Some(&node.id), width, &kit),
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
    if !node.refs.is_empty() {
        let all = node.refs.iter().map(|name| label(about(name, k), k));
        let names = row().key("commit-names").w_full().flex_wrap().gap(6.0);
        body = body.child(names.px(12.0).pb(8.0).children(all));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_names_leave_room_for_the_title() {
        let of = |widths: &[f32], room| fitting(widths.iter().copied(), room);
        assert_eq!(of(&[40.0; 10], 200.0), 4);
        assert_eq!(of(&[40.0; 2], 200.0), 2);
        assert_eq!(of(&[500.0; 3], 100.0), 1);
        assert_eq!(of(&[500.0; 3], 400.0), 2);
    }
}
