//! The tab with the commits of all branches.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use kod_core::command::Command;
use kod_core::git::Commit;
use kod_core::git::graph::{self, Details, Line, Node, Part, Ref, Touched};
use rune::{Color, Cursor, Drag, El, Phase, ScrollSource, Shape, Tx, col, el, row, text};
use rune_kit::diff::{self, DiffState, DiffView, FileDiff};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, file_icon};

use crate::app::{App, DocId, Message};
use crate::git;
use crate::history::{SCROLL, Start};
use crate::picker::{PickerKind, Source};
use crate::scm::{self, full_path};
use crate::tabs::{ContextMenu, Target};
use crate::viewer::Viewer;

const ROW: f32 = 26.0;
const COLUMN: f32 = 14.0;
/// The least that is left of each part when others grow.
const MIN_LIST: f32 = 80.0;
const MIN_DETAILS: f32 = 140.0;
const MIN_FILES: f32 = 140.0;
const MIN_DIFF: f32 = 220.0;
const FILE_ROW: f32 = 24.0;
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
    /// What the commit has changed.
    diff: DiffState,
    /// How many lines each file of `diff` gained and lost.
    counts: Rc<HashMap<String, [usize; 2]>>,
    /// The file of `diff` that is marked in the list.
    marked: usize,
    /// The list has to show the marked file.
    reveals: bool,
    /// The file that was clicked, until the user scrolls. The last ones can't get to the top.
    clicked: Rc<Cell<Option<usize>>>,
    /// Whether `diff` is known, and has all files.
    diff_known: Option<bool>,
    pub sizes: Sizes,
}

/// What the user chose with the mouse. It is kept for the next start.
#[derive(Clone, Copy, Default)]
pub struct Sizes {
    /// The height of what is known about a commit.
    pub height: Option<f32>,
    /// The width of the list of its files.
    pub files: Option<f32>,
}

impl Graph {
    /// Forgets the commits.
    pub fn reset(&mut self) {
        *self = Self {
            count: STEP,
            sizes: self.sizes,
            ..Self::default()
        };
    }

    #[cfg(test)]
    pub fn shown_files(&self) -> usize {
        self.diff.files().len()
    }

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
        if self.is_guest() {
            self.notice = Some("The commits of a room can't be shown as a graph yet".into());
            return;
        }
        let is_graph = |viewer: &Viewer| matches!(viewer, Viewer::Graph);
        let mut docs = self.docs.iter();
        let open = docs.find(|doc| doc.viewer.as_ref().is_some_and(is_graph));
        let id = match open.map(|doc| doc.id) {
            Some(id) => id,
            None => {
                self.graph.reset();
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
        self.spawn_here(move || Message::Graph {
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

    fn select_commit(&mut self, id: String, tx: &mut Tx) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.graph.selected.as_ref() == Some(&id) {
            self.graph.selected = None;
            return;
        }
        self.graph.selected = Some(id.clone());
        self.graph.details = None;
        self.graph.diff = DiffState::new(Vec::new());
        self.graph.counts = Rc::default();
        self.graph.diff_known = None;
        if let Some(tab) = self.active {
            self.scrolls.forget(tab, "commit-");
        }
        for list in ["commit-files", "commit-message-text"] {
            tx.scroll_to_instant(list, 0.0, 0.0);
        }
        let (folder, own) = (root.clone(), id.clone());
        self.spawn_here(move || Message::CommitDetails {
            details: graph::details(&folder, &own),
            id: own,
        });
        self.spawn_here(move || {
            let (patch, whole) = graph::patch(&root, &id);
            Message::CommitDiff {
                files: diff::parse(&patch),
                id,
                whole,
            }
        });
    }

    pub fn details_came(&mut self, id: &str, details: Option<Details>) {
        if self.graph.selected.as_deref() == Some(id) {
            self.graph.details = details.map(Rc::new);
        }
    }

    pub fn diff_came(&mut self, id: &str, files: Vec<FileDiff>, whole: bool) {
        if self.graph.selected.as_deref() == Some(id) {
            let counts = files
                .iter()
                .map(|file| (file.path().to_owned(), [file.additions(), file.deletions()]));
            self.graph.counts = Rc::new(counts.collect());
            self.graph.diff = DiffState::new(files);
            self.graph.marked = 0;
            self.graph.clicked.set(None);
            self.graph.diff_known = Some(whole);
        }
    }

    /// Scrolls the changes of the commit to those of a file.
    fn show_touched(&mut self, path: &str, tx: &mut Tx) {
        let mut files = self.graph.diff.files().iter();
        if let Some(at) = files.position(|file| file.path() == path) {
            self.graph.diff.scroll_to_file(at, tx);
            self.graph.clicked.set(Some(at));
            self.graph.marked = at;
        }
    }

    /// Marks the file whose changes are at the top. Returns whether that is another one.
    fn mark_file(&mut self) -> bool {
        let graph = &mut self.graph;
        let at = graph.clicked.get();
        let at = at.unwrap_or_else(|| graph.diff.visible_file());
        let is_new = graph.marked != at;
        graph.marked = at;
        graph.reveals |= is_new;
        is_new
    }

    /// Scrolls the list of files to the marked one.
    pub fn sync_graph(&mut self, tx: &mut Tx) {
        if std::mem::take(&mut self.graph.reveals)
            && let Some(file) = self.graph.diff.files().get(self.graph.marked)
        {
            tx.scroll_into_view_in("commit-files", format!("touched-{}", file.path()));
        }
    }

    #[cfg(test)]
    pub fn marked_file(&self) -> &str {
        self.graph.diff.files()[self.graph.marked].path()
    }

    /// Opens the changes of a file in a tab of their own.
    fn open_shown(&mut self, path: &str, tx: &mut Tx) {
        let details = self.graph.details.clone();
        let node = self
            .selected_commit()
            .map(|at| self.graph.nodes[at].clone());
        let mut files = details.iter().flat_map(|details| &details.files);
        if let (Some(node), Some(file)) = (node, files.find(|file| file.path == path)) {
            self.open_touched(&node, file, tx);
        }
    }

    fn keep_sizes(&mut self) {
        let Sizes { height, files } = self.graph.sizes;
        for (name, size) in [("graph_height", height), ("graph_files", files)] {
            if let Some(size) = size {
                self.save_state(name, size.into());
            }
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
        .on_press(move |app: &mut App, tx: &mut Tx| app.select_commit(id.clone(), tx))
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

pub fn view(app: &App, id: DocId, [width, height]: [f32; 2], k: &Kit) -> El {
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
        .chain_scroll_offset(app.scrolls.keep(id, "graph-list"))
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
    page.children(node.map(|node| details(app, id, node, [width, height], k)))
}

/// The message, the changes and the files of a commit. `room` is the size of the whole page.
fn details(app: &App, id: DocId, node: &Node, room: [f32; 2], k: &Kit) -> El {
    let most = (room[1] - MIN_LIST).max(MIN_DETAILS);
    let sizes = app.graph.sizes;
    let height = sizes.height.unwrap_or(room[1] * 0.55);
    let height = height.clamp(MIN_DETAILS, most);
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
        .help("Close")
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
    let mut about_it = col().w_full().py(8.0).gap(8.0).px(12.0).child(
        text(message.clone())
            .font(k.ty.small)
            .color(k.c.text_base)
            .wrap()
            .selectable(true),
    );
    if !node.refs.is_empty() {
        let all = node.refs.iter().map(|name| label(about(name, k), k));
        let names = row().key("commit-names").w_full().flex_wrap().gap(6.0);
        about_it = about_it.child(names.children(all));
    }
    // A long message leaves room for the changes.
    let about_it = col()
        .key("commit-message-text")
        .w_full()
        .max_h(height * 0.35)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .chain_scroll_offset(app.scrolls.keep(id, "commit-message-text"))
        .child(about_it);
    let widest = (room[0] - MIN_DIFF).max(MIN_FILES);
    let width = sizes.files.unwrap_or(room[0] * 0.28);
    let width = width.clamp(MIN_FILES, widest);
    let line = || el().fill(k.c.border_base).a11y_hidden();
    let changes = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(k.scroll_bar(about_it))
        .child(line().w_full().h(1.0))
        .child(changes(app, id, node, k));
    let resize = el()
        .key("commit-resize")
        .pin(Some(0.0), Some(-3.0), Some(0.0), None)
        .h(7.0)
        .cursor(Cursor::ResizeRow)
        .on_drag(move |app: &mut App, drag: &mut Drag, _| match drag.phase {
            Phase::Down => drag.data = height,
            Phase::Move => {
                let height = (drag.data - drag.dy).clamp(MIN_DETAILS, most);
                app.graph.sizes.height = Some(height);
            }
            Phase::Up => app.keep_sizes(),
        });
    let resize_files = el()
        .key("commit-files-resize")
        .pin(None, Some(0.0), Some(width - 3.0), Some(0.0))
        .w(7.0)
        .cursor(Cursor::ResizeColumn)
        .on_drag(move |app: &mut App, drag: &mut Drag, _| match drag.phase {
            Phase::Down => drag.data = width,
            Phase::Move => {
                let width = (drag.data - drag.dx).clamp(MIN_FILES, widest);
                app.graph.sizes.files = Some(width);
            }
            Phase::Up => app.keep_sizes(),
        });
    let body = row()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(changes)
        .child(line().w(1.0).h_full())
        .child(files(app, id, width, k))
        .child(resize_files);
    col()
        .key("commit-details")
        .w_full()
        .h(height)
        .child(line().w_full().h(1.0))
        .child(header)
        .child(body)
        .child(resize)
}

/// What the commit has changed in all files, one after the other.
fn changes(app: &App, id: DocId, node: &Node, k: &Kit) -> El {
    let note = match app.graph.diff_known {
        None => "Loading…",
        Some(_) if app.graph.diff.files().is_empty() => "No file has changed",
        Some(_) => "",
    };
    let area = col().w_full().grow(1.0).min_h(0.0);
    if !note.is_empty() {
        let note = text(note).font(k.ty.small).color(k.c.text_faint);
        return area.center().child(note);
    }
    let kit = k.clone();
    let key = format!("commit-diff-{}", node.id);
    let keep = app.scrolls.keep(id, format!("{key}{SCROLL}"));
    let clicked = Rc::clone(&app.graph.clicked);
    let view = DiffView::new(
        |app: &App| &app.graph.diff,
        |app: &mut App| &mut app.graph.diff,
    )
    .key(key)
    .scroll_bar(true)
    .on_scroll_offset(move |at| {
        if matches!(at.source, ScrollSource::Direct | ScrollSource::Momentum) {
            clicked.set(None);
        }
        keep(at);
    })
    .on_visible_rows(|app: &mut App, _| app.mark_file())
    .header_actions(move |app: &App, at| {
        let path = app.graph.diff.files()[at].path().to_owned();
        let open = IconButton::new(&scm::OPEN)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .help("Open Changes in a Tab")
            .on_press(move |app: &mut App, tx: &mut Tx| app.open_shown(&path, tx))
            .build(&kit)
            .key(format!("commit-open-{at}"));
        // The view gives what is here a key of its own.
        row().child(open)
    });
    // This comes before the rows change, and the offset after that.
    area.on_wheel(|app: &mut App, _, tx| {
        app.graph.clicked.set(None);
        tx.live_only();
        false
    })
    .child(view.build(app, k))
}

fn counted([added, deleted]: [usize; 2], k: &Kit) -> impl Iterator<Item = El> {
    let part = |sign, count: usize, ink| {
        let label = text(format!("{sign}{count}")).font(k.ty.small).color(ink);
        (count > 0).then(|| label.nowrap())
    };
    let parts = [
        part("+", added, k.c.success.fg),
        part("−", deleted, k.c.danger.fg),
    ];
    parts.into_iter().flatten()
}

fn touched_row(file: &Touched, count: [usize; 2], is_marked: bool, k: &Kit) -> El {
    let small = |label: String| text(label).font(k.ty.small);
    let (letter, ink) = git::badge(file.state, k);
    let (folder, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
    let (path, own) = (file.path.clone(), file.path.clone());
    let full = match &file.from {
        Some(from) => format!("{from} → {}", file.path),
        None => file.path.clone(),
    };
    let row = row()
        .key(format!("touched-{}", file.path))
        .role("button")
        .label(full.clone())
        .w_full()
        .h(FILE_ROW)
        .shrink_by(0.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .hover(k.c.hover)
        .on_press(move |app: &mut App, tx: &mut Tx| app.show_touched(&path, tx))
        .on_double_press(move |app: &mut App, tx: &mut Tx| app.open_shown(&own, tx))
        .child(text(letter).font(k.ty.small_medium).color(ink).w(12.0))
        .child(rune::icon(file_icon(name), 14.0))
        .child(
            small(name.to_owned())
                .color(if is_marked {
                    k.c.text_accent
                } else {
                    k.c.text_base
                })
                .truncate()
                .min_w(0.0)
                .help(full),
        )
        .child(
            small(folder.to_owned())
                .color(k.c.text_faint)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .children(counted(count, k));
    if is_marked {
        row.fill(k.c.pressed)
    } else {
        row
    }
}

/// A click on a file shows its changes, and a double click opens them in a tab.
fn files(app: &App, id: DocId, width: f32, k: &Kit) -> El {
    let small = |label: String| text(label).font(k.ty.small);
    let counts = Rc::clone(&app.graph.counts);
    let all = counts
        .values()
        .fold([0, 0], |[a, b], [c, d]| [a + c, b + d]);
    let known = app.graph.details.clone();
    let count = known.as_ref().map_or(0, |details| details.files.len());
    let title = match count {
        1 => "1 file".to_owned(),
        count => format!("{count} files"),
    };
    let marked = app.graph.diff.files().get(app.graph.marked);
    let marked = marked.map(|file| file.path().to_owned());
    let (keys, kit) = (known.clone(), k.clone());
    let rows = col()
        .key("commit-file-rows")
        .w_full()
        .virtual_rows(
            count,
            FILE_ROW,
            move |_: &App, at| {
                let file = keys.as_ref().and_then(|details| details.files.get(at));
                file.map_or("".into(), |file| format!("touched-{}", file.path).into())
            },
            move |_: &App, at| {
                let file = known.as_ref().and_then(|details| details.files.get(at));
                let Some(file) = file else { return el() };
                let count = counts.get(&file.path).copied().unwrap_or_default();
                let is_marked = marked.as_ref() == Some(&file.path);
                touched_row(file, count, is_marked, &kit)
            },
        )
        .virtual_rows_version(app.graph.selected.clone());
    let part = (app.graph.diff_known == Some(false)).then(|| {
        let note = "The commit is large, so only the changes of the first files are shown";
        small(note.into())
            .color(k.c.warning.fg)
            .wrap()
            .px(10.0)
            .pb(6.0)
    });
    let list = col()
        .key("commit-files")
        .w_full()
        .h_full()
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .chain_scroll_offset(app.scrolls.keep(id, "commit-files"))
        .child(rows);
    col()
        .w(width)
        .shrink_by(0.0)
        .h_full()
        .child(
            row()
                .w_full()
                .h(FILE_ROW)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .child(small(title).color(k.c.text_muted).grow(1.0))
                .children(counted(all, k)),
        )
        .children(part)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(k.scroll_bar(list)),
        )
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
