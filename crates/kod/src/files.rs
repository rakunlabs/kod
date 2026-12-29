//! What can be done with the files in the tree.

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};

use kod_core::command::Command;
use kod_core::{files, wsl};
use rune::{
    ClipboardContent, Color, Cursor, DragPayload, El, Icon, Key, KeyEvent, Mods, PayloadHover,
    PayloadHoverPhase, TrashError, Tx,
};
use rune_kit::{FileNode, Kit, TreeRow};

use crate::app::{App, DocId, Message, Prompt};
use crate::online::is_remote;
use crate::scm::Side;
use crate::tabs::{ContextMenu, Target};

/// The key of the tree.
pub const TREE: &str = "files";
/// The name of the row where a new file gets its name. No real file has this.
const NEW: &str = "\u{e000}new";

pub static NEW_FILE: Icon = Icon {
    name: "kod-new-file",
    view: 16.0,
    body: r#"<path d="M7.5 13.5H3.5V2.5H9.5L12.5 5.5V7.5M9.5 2.5V5.5H12.5M11.5 9V14M9 11.5H14" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};
pub static NEW_FOLDER: Icon = Icon {
    name: "kod-new-folder",
    view: 16.0,
    body: r#"<path d="M7.5 12.5H1.5V3.5H6L7.5 5.5H14.5V7.5M11.5 9V14M9 11.5H14" fill="none" stroke="currentColor" stroke-linejoin="miter"/>"#,
};

#[derive(Default)]
pub struct Files {
    /// What was cut or copied, and whether it was cut.
    held: Vec<PathBuf>,
    cut: bool,
    /// The new row in the tree, and whether it is for a folder.
    new: Option<(String, bool)>,
    /// The tree changed on disk while a name was typed in it.
    stale: bool,
    /// The folder that files are dragged over, relative to the root.
    over: Option<String>,
    /// What a [`Prompt`] asks about.
    pub asked: Vec<PathBuf>,
    /// Where to move them.
    pub goal: PathBuf,
    /// To select once the tree shows them.
    select: Vec<PathBuf>,
    /// The file that a click in the tree opens. The tree keeps the focus then.
    pub clicked: Cell<Option<PathBuf>>,
}

/// Files that are dragged in the tree, relative to the root.
struct Dragged(Vec<String>);

#[derive(Default)]
pub struct Changes {
    moved: Vec<(PathBuf, PathBuf)>,
    /// What there is now, to select it.
    added: Vec<PathBuf>,
    open: Option<PathBuf>,
    errors: Vec<String>,
}

impl Changes {
    fn fail(&mut self, path: &Path, e: &io::Error) {
        let name = path.file_name().unwrap_or(path.as_os_str());
        self.errors.push(format!("{}: {e}", name.display()));
    }
}

/// The folder a path of the tree is in. The root is empty.
fn parent(id: &str) -> &str {
    id.rsplit_once('/').map_or("", |(folder, _)| folder)
}

impl App {
    fn full(&self, id: &str) -> Option<PathBuf> {
        // One component at a time gives the system's own separators.
        Some(self.root.as_ref()?.iter().chain(Path::new(id)).collect())
    }

    /// The selected files and folders, without those in a folder that is selected too.
    fn selected(&self) -> Vec<String> {
        let all: Vec<_> = self.files.selected().collect();
        let inside = |id: &str| {
            let mut above = all.iter();
            above.any(|folder| id.strip_prefix(folder).is_some_and(|r| r.starts_with('/')))
        };
        let top = all.iter().filter(|id| !inside(id));
        top.map(|id| (*id).to_owned()).collect()
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        let selected = self.selected();
        selected.iter().filter_map(|id| self.full(id)).collect()
    }

    /// The folder that new files go to, relative to the root.
    fn folder(&self) -> String {
        match self.files.cursor().filter(|id| self.files.is_selected(id)) {
            Some(id) if self.files.is_branch(id) => id.to_owned(),
            Some(id) => parent(id).to_owned(),
            None => String::new(),
        }
    }

    pub fn can_run_files(&self, command: Command) -> bool {
        let selected = self.files.selected().count();
        if self.is_guest() {
            let room = self.online.room.as_ref();
            return command == Command::NewFileHere && room.is_some_and(|room| room.writes);
        }
        self.root.is_some()
            && match command {
                Command::NewFileHere | Command::NewFolder | Command::PasteFiles => true,
                Command::RenameFile => selected == 1,
                _ => selected > 0,
            }
    }

    pub fn run_files(&mut self, command: Command, tx: &mut Tx) {
        if !self.can_run_files(command) {
            return;
        }
        if matches!(
            command,
            Command::NewFileHere | Command::NewFolder | Command::RenameFile
        ) {
            // The name is typed in the tree.
            self.scm.side = Side::Files;
            self.sidebar.set_open(true);
        }
        match command {
            Command::NewFileHere => self.start_new(false),
            Command::NewFolder => self.start_new(true),
            Command::RenameFile => {
                if let Some(id) = self.selected().pop() {
                    let name = id.rsplit('/').next().unwrap_or_default();
                    self.files.begin_edit_stem(&id, name);
                }
            }
            Command::CutFiles | Command::CopyFiles => {
                let paths = self.selected_paths();
                let content = ClipboardContent::new(as_text(&paths));
                tx.copy_rich(content.with_files(paths.clone()));
                self.file_ops.held = paths;
                self.file_ops.cut = command == Command::CutFiles;
            }
            Command::PasteFiles => tx.read_clipboard(|app: &mut App, content, _| {
                let held = &app.file_ops.held;
                // Some systems only keep the text.
                let own = content.files() == held.as_slice()
                    || (content.files().is_empty() && content.text() == as_text(held));
                let paths = if own {
                    held.clone()
                } else {
                    content.files().to_vec()
                };
                let moves = own && std::mem::take(&mut app.file_ops.cut);
                if let Some(folder) = app.full(&app.folder()) {
                    app.bring(paths, folder, moves);
                }
            }),
            Command::DeleteFiles => self.ask_delete(self.selected_paths(), false),
            Command::RevealFile => {
                let path = self.selected_paths().pop();
                if let Some(Err(e)) = path.map(|path| tx.reveal_path(path)) {
                    self.notice = Some(format!("Could not show the file: {e}"));
                }
            }
            _ => {}
        }
    }

    /// Handles the keys for files while the tree has the focus.
    pub fn files_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if !tx.focus_within(TREE) || tx.text_focused() {
            return false;
        }
        let plain = event.mods == Mods::NONE;
        let command = match event.key {
            Key::Function(2) if plain => Command::RenameFile,
            Key::Delete if plain => Command::DeleteFiles,
            Key::Backspace if event.mods.cmd && cfg!(target_os = "macos") => Command::DeleteFiles,
            _ if event.is_command('c') => Command::CopyFiles,
            _ if event.is_command('x') => Command::CutFiles,
            _ if event.is_command('v') => Command::PasteFiles,
            _ => return false,
        };
        self.run_files(command, tx);
        true
    }

    /// Opens the menu for a row, or for the folder itself.
    pub fn files_menu(&mut self, id: Option<&str>, at: rune::PointerPress) {
        match id {
            Some(id) if !self.files.is_selected(id) => self.files.select(id),
            Some(_) => {}
            None => self.files.clear_selection(),
        }
        let on = Target::Files;
        self.context = Some(ContextMenu::new(at, on));
    }

    /// Adds a row to the tree to type the name in.
    fn start_new(&mut self, dir: bool) {
        let folder = self.folder();
        let id = if folder.is_empty() {
            NEW.to_owned()
        } else {
            format!("{folder}/{NEW}")
        };
        let node = FileNode {
            name: String::new(),
            path: id.clone(),
            dir,
            data: (!dir).then_some(()),
        };
        let parent = (!folder.is_empty()).then_some(folder.as_str());
        if let Some(parent) = parent {
            self.files.set_expanded(parent, true);
        }
        if dir {
            self.files.insert_branch(parent, id.clone(), node);
        } else {
            self.files.insert(parent, id.clone(), node);
        }
        self.files
            .sort_by(|a, b| (b.path == id).cmp(&(a.path == id)));
        self.files.begin_edit(&id, "");
        self.file_ops.new = Some((id, dir));
    }

    /// The name of a row was typed.
    pub fn named(&mut self, id: &str, name: &str) {
        let new = self.file_ops.new.take();
        let new = new.filter(|(row, _)| row == id);
        let old = id.rsplit('/').next().unwrap_or_default();
        let (Some(from), Some(folder)) = (self.full(id), self.full(parent(id))) else {
            return;
        };
        if name.trim().is_empty() || name == old {
            return self.refresh_files();
        }
        let to = match files::named(&folder, name) {
            Ok(to) => to,
            Err(e) => {
                self.notice = Some(e);
                return self.refresh_files();
            }
        };
        if self.is_guest() {
            self.create_in_room(&to);
            return self.refresh_files();
        }
        self.change_files_on_disk(move |changes| {
            let result = match new {
                Some((_, dir)) => files::create(&to, dir),
                None => files::relocate(&from, &to),
            };
            match (result, new) {
                (Err(e), _) => changes.fail(&to, &e),
                (Ok(()), None) => changes.moved.push((from, to)),
                (Ok(()), Some((_, dir))) => {
                    changes.open = (!dir).then(|| to.clone());
                    changes.added.push(to);
                }
            }
        });
    }

    pub fn naming_cancelled(&mut self) {
        self.file_ops.new = None;
        self.refresh_files();
    }

    /// Whether a name is being typed, so that the tree can't change now.
    pub fn is_naming(&mut self) -> bool {
        let naming = self.files.editing().is_some();
        self.file_ops.stale |= naming;
        naming
    }

    /// Lists the files again if that had to wait.
    pub fn sync_files(&mut self) {
        if self.file_ops.stale && self.files.editing().is_none() {
            self.file_ops.stale = false;
            self.refresh_files();
        }
    }

    fn change_files_on_disk(&mut self, work: impl FnOnce(&mut Changes) + Send + 'static) {
        if self.is_guest() {
            self.notice = Some("Only the owner of the room can move files".into());
            return;
        }
        self.spawn(move || {
            let mut changes = Changes::default();
            work(&mut changes);
            Message::FilesDone(changes)
        });
    }

    /// Copies or moves files into a folder.
    fn bring(&mut self, paths: Vec<PathBuf>, folder: PathBuf, moves: bool) {
        self.change_files_on_disk(move |changes| {
            for from in paths {
                if !moves {
                    match files::copy_into(&from, &folder) {
                        Ok(to) => changes.added.push(to),
                        Err(e) => changes.fail(&from, &e),
                    }
                    continue;
                }
                let to = folder.join(from.file_name().unwrap_or_default());
                if to == from {
                    continue;
                }
                match files::relocate(&from, &to) {
                    Ok(()) => changes.moved.push((from, to)),
                    Err(e) => changes.fail(&from, &e),
                }
            }
        });
    }

    pub fn files_done(&mut self, changes: Changes) {
        for (from, to) in changes.moved {
            self.path_moved(&from, &to);
            self.file_ops.select.push(to);
        }
        self.file_ops.select.extend(changes.added);
        if !changes.errors.is_empty() {
            self.notice = Some(changes.errors.join("\n"));
        }
        self.close_gone();
        if let Some(path) = changes.open {
            self.open_file(path, None);
        }
        self.refresh_files();
    }

    /// Open files follow when they, or a folder they are in, get another path.
    fn path_moved(&mut self, from: &Path, to: &Path) {
        self.tell_moved(from, to);
        let mut moved = Vec::new();
        for doc in &self.docs {
            if let Some(path) = &doc.path
                && let Some(path) = moved_path(path, from, to)
            {
                moved.push((doc.id, path));
            }
        }
        for (id, path) in moved {
            self.set_path(id, path);
        }
        for doc in &mut self.docs {
            let project = doc.project.as_deref();
            if let Some(project) = project.and_then(|project| moved_path(project, from, to)) {
                doc.project = Some(project);
            }
        }
        self.debug.breakpoints.moved(from, to);
        self.keep_breakpoints();
    }

    /// Selects what an operation has put in the tree.
    pub fn select_new(&mut self, tx: &mut Tx) {
        let Some(root) = &self.root else { return };
        let paths = std::mem::take(&mut self.file_ops.select);
        let ids = paths.iter().filter_map(|path| {
            let path = path.strip_prefix(root).ok()?.to_str()?;
            Some(path.replace(std::path::MAIN_SEPARATOR, "/"))
        });
        for (at, id) in ids.enumerate() {
            if at == 0 {
                self.files.reveal(&id, tx);
            } else {
                self.files.set_selected(&id, true);
            }
        }
    }

    pub fn ask_delete(&mut self, paths: Vec<PathBuf>, failed: bool) {
        // Windows has no recycle bin for files in WSL.
        let permanent = failed || paths.iter().any(|path| wsl::distro(path).is_some());
        self.file_ops.asked = paths;
        self.prompt = Some(Prompt::Delete { permanent });
    }

    pub fn delete_asked(&mut self, permanent: bool, tx: &mut Tx) {
        let paths = std::mem::take(&mut self.file_ops.asked);
        if permanent {
            return self.change_files_on_disk(move |changes| {
                for path in paths {
                    if let Err(e) = files::remove(&path) {
                        changes.fail(&path, &e);
                    }
                }
            });
        }
        let all = paths.clone();
        let sent = tx.trash_paths(&paths, move |app: &mut App, result, _| {
            app.close_gone();
            app.refresh_files();
            if let Err(e) = result {
                app.trash_failed(all, e);
            }
        });
        if let Err(e) = sent {
            self.trash_failed(paths, e);
        }
    }

    /// Offers to delete for good what can't go to the trash.
    fn trash_failed(&mut self, paths: Vec<PathBuf>, error: TrashError) {
        self.notice = Some(error.to_string());
        let left = match error {
            TrashError::Batch { failed, .. } => failed.into_iter().map(|f| f.path).collect(),
            _ => paths,
        };
        if self.prompt.is_none() {
            self.ask_delete(left, true);
        }
    }

    /// Closes the files that are gone, except those with changes.
    fn close_gone(&mut self) {
        // A new file is not on the disk yet.
        let there = self.docs.iter();
        let there = there.filter(|doc| doc.stamp.is_some() || doc.viewer.is_some());
        let mut open: Vec<_> = there
            .filter_map(|doc| Some((doc.id, doc.path.clone()?)))
            .filter(|(_, path)| !is_remote(path))
            .collect();
        self.spawn(move || {
            open.retain(|(_, path)| !path.exists());
            Message::Gone(open)
        });
    }

    pub fn close_these(&mut self, gone: Vec<(DocId, PathBuf)>, tx: &mut Tx) {
        for (id, path) in gone {
            let doc = self.doc(id).filter(|doc| doc.path.as_ref() == Some(&path));
            if doc.is_some_and(|doc| !doc.dirty && !doc.is_saving()) {
                self.remove(id, tx);
            }
        }
    }

    /// Files were dropped on a folder of the tree. With Ctrl, they are copied.
    fn dropped(&mut self, ids: &[String], folder: &str, copy: bool) {
        self.file_ops.over = None;
        let Some(goal) = self.full(folder) else {
            return;
        };
        let moving = ids.iter().filter(|id| copy || parent(id) != folder);
        let paths: Vec<_> = moving.filter_map(|id| self.full(id)).collect();
        if paths.is_empty() || paths.iter().any(|path| goal.starts_with(path)) {
            return;
        }
        if copy {
            return self.bring(paths, goal, false);
        }
        self.file_ops.asked = paths;
        self.file_ops.goal = goal;
        self.prompt = Some(Prompt::Move);
    }

    pub fn move_asked(&mut self) {
        let paths = std::mem::take(&mut self.file_ops.asked);
        let goal = std::mem::take(&mut self.file_ops.goal);
        self.bring(paths, goal, true);
    }

    /// What the prompt is about, in words.
    pub fn asked_name(&self) -> String {
        match self.file_ops.asked.as_slice() {
            [one] => {
                let name = one.file_name().unwrap_or(one.as_os_str());
                name.to_string_lossy().into_owned()
            }
            all => format!("{} files and folders", all.len()),
        }
    }

    pub fn drag_files(&self, id: &str) -> Option<DragPayload> {
        let ids = if self.files.is_selected(id) {
            self.selected()
        } else {
            vec![id.to_owned()]
        };
        Some(DragPayload::new(Dragged(ids)))
    }
}

fn as_text(paths: &[PathBuf]) -> String {
    let paths: Vec<_> = paths.iter().map(|p| p.display().to_string()).collect();
    paths.join("\n")
}

/// Where `path` is after `from` became `to`.
pub fn moved_path(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() {
        to.to_owned()
    } else {
        to.join(rest)
    })
}

/// Lets a row of the tree take files that are dropped on it.
pub fn row(app: &App, node: &FileNode<()>, row: &TreeRow, item: El, k: &Kit) -> El {
    let folder = if node.dir {
        &node.path
    } else {
        parent(&node.path)
    };
    let over = app.file_ops.over.as_deref();
    let item = match over {
        Some(over) if !over.is_empty() && (folder == over || inside(&node.path, over)) => {
            item.fill(k.c.pressed)
        }
        _ => item,
    };
    if row.is_editing() {
        return item;
    }
    // Its fill is enough. The outline is still needed when the keys go to a row that isn't selected.
    let item = if row.selected {
        item.outline(1.0, -1.0, Color::TRANSPARENT)
    } else {
        item
    };
    let count = app.files.selected().count();
    let label = if app.files.is_selected(&node.path) && count > 1 {
        format!("{count} files")
    } else {
        node.name.clone()
    };
    let item = item.cursor(Cursor::Pointer).drag_preview_label(label);
    drop_target(item, folder.to_owned())
}

fn inside(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Takes files from the tree and from other programs into `folder`.
pub fn drop_target(on: El, folder: String) -> El {
    let (hovered, outside) = (folder.clone(), folder.clone());
    on.on_payload_drop_as(move |app: &mut App, files: &Dragged, _, tx| {
        app.dropped(&files.0, &folder, tx.mods().primary());
    })
    .on_payload_hover(move |app: &mut App, hover: &PayloadHover, _| {
        let over = &mut app.file_ops.over;
        if hover.phase() != PayloadHoverPhase::Leave {
            *over = Some(hovered.clone());
        } else if over.as_ref() == Some(&hovered) {
            *over = None;
        }
    })
    .on_drop_files(move |app: &mut App, paths, _| {
        if let Some(folder) = app.full(&outside) {
            app.bring(paths.to_vec(), folder, false);
        }
    })
}
