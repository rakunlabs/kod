//! Runs the tools of [`kod_mcp`] for AI agents that the user connects. They see and change the open
//! files as they are in the editor.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::{Component, MAIN_SEPARATOR_STR, Path, PathBuf};
use std::time::{Duration, Instant};

use kod_core::command::Command;
use kod_core::file::{self, LoadError, Loaded};
use kod_core::search::{self, Matches, Options, Query};
use kod_mcp::{Answer, Call, Door, Reply};
use kod_rpc::Paths;
use rune::{Color, TextEdit, Tx};
use serde_json::Value;

use crate::app::{App, Doc, DocId, Message, Place, Prompt};
use crate::online::is_remote;
use crate::paints::{self, Paint, Paints};
use crate::panes;
use crate::picker::{PickerKind, Source};
use crate::shared::Hunk;
use crate::viewer;

/// How long a call may wait for a file or a language server.
const PATIENCE: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_millis(100);
const MAX_LINES: usize = 2000;
const MAX_FOUND: usize = 200;
/// In characters.
const MAX_NOTE: usize = 160;
const MAX_NAME: usize = 40;
const MAX_SELECTED: usize = 4000;

#[derive(Default)]
pub struct Agents {
    door: Option<Door>,
    /// Opening it did not work. It is tried again when the setting is turned on again.
    failed: bool,
    /// The folder that agents were told about, and whether the window is in a room of somebody.
    announced: Option<(Option<PathBuf>, bool)>,
    waiting: Vec<Job>,
    /// It is known when to look at them again.
    due: bool,
    opening: HashSet<PathBuf>,
    /// Why files could not be opened, until the calls that wait for them know.
    not_opened: HashMap<PathBuf, String>,
    /// The agent that did something last, and what.
    pub last: Option<(String, String)>,
    /// The window goes to where agents make changes.
    pub follow: bool,
    /// The user types in the terminal, maybe to an agent, so that must not lose the focus.
    pub quiet: bool,
    /// The search in the folder that is shown was opened for an agent.
    searching: bool,
}

/// A call that is not answered yet.
pub struct Job {
    pub agent: String,
    pub tool: String,
    pub arguments: Value,
    reply: Option<Reply>,
    pub since: Instant,
    /// What it asked for is on its way.
    started: bool,
}

impl Job {
    pub fn text(&self, name: &str) -> Result<&str, String> {
        let value = self.arguments[name].as_str();
        value.ok_or_else(|| format!("{name} is missing"))
    }

    /// A line, counted from 0.
    pub fn line(&self, name: &str) -> Result<Option<usize>, String> {
        line_in(&self.arguments, name)
    }

    fn is_set(&self, name: &str) -> bool {
        self.arguments[name] == true
    }

    /// For what answers later by itself.
    pub fn take_reply(&mut self) -> Result<Reply, String> {
        self.reply.take().ok_or_else(|| "already answered".into())
    }
}

pub enum Outcome {
    Done(String),
    /// Something has to happen first.
    Later,
    /// The answer comes from somewhere else.
    Taken,
}

fn line_in(arguments: &Value, name: &str) -> Result<Option<usize>, String> {
    match &arguments[name] {
        Value::Null => Ok(None),
        value => match value.as_u64() {
            Some(line) if line > 0 => Ok(Some(line as usize - 1)),
            _ => Err(format!("{name} has to be a number from 1")),
        },
    }
}

/// The part of a text that `line`, `end_line` and `text` name.
fn place_in(text: &str, arguments: &Value) -> Result<Range<usize>, String> {
    let first = line_in(arguments, "line")?.ok_or("line is missing")?;
    let last = line_in(arguments, "end_line")?.unwrap_or(first).max(first);
    let mut starts = std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1));
    let start = starts.nth(first).ok_or("the file has fewer lines")?;
    let rest = text[start..].match_indices('\n').nth(last - first);
    let end = rest.map_or(text.len(), |(at, _)| start + at);
    let lines = &text[start..end];
    if let Some(part) = arguments["text"].as_str().filter(|part| !part.is_empty()) {
        let part = part.replace("\r\n", "\n");
        let at = lines.find(&part).ok_or_else(|| {
            let shown: String = lines.trim().chars().take(200).collect();
            format!("the text is not in line {}: {shown}", first + 1)
        })?;
        return Ok(start + at..start + at + part.len());
    }
    let indent = lines.len() - lines.trim_start().len();
    let bare = lines.trim_end().len().max(indent);
    match indent < bare {
        true => Ok(start + indent..start + bare),
        false => Err(format!("line {} is empty", first + 1)),
    }
}

fn color_in(arguments: &Value, name: &str) -> Result<Option<Color>, String> {
    match arguments[name].as_str() {
        None => Ok(None),
        Some(color) => match rune::hex(color) {
            Some(color) => Ok(Some(color)),
            None => Err(format!("{name} has to be like #rrggbb or #rrggbbaa")),
        },
    }
}

/// Tells texts apart, whether they are open or on the disk.
fn version(text: &str) -> String {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// A part of a text with the numbers of its lines. `lines` are counted from 0.
fn numbered(
    name: &str,
    text: &str,
    lines: (Option<usize>, Option<usize>),
    unsaved: bool,
) -> Answer {
    let count = text.split('\n').count();
    let first = lines.0.unwrap_or(0);
    if first >= count {
        return Err(format!("{name} has only {count} lines"));
    }
    let last = lines.1.unwrap_or(count - 1).min(count - 1);
    let last = last.min(first + MAX_LINES - 1);
    if last < first {
        return Err("end_line is before start_line".into());
    }
    let unsaved = if unsaved {
        ", with unsaved changes"
    } else {
        ""
    };
    let mut out = format!(
        "{name}, lines {}-{} of {count}{unsaved}, version {}\n",
        first + 1,
        last + 1,
        version(text)
    );
    for (index, line) in text.split('\n').enumerate().take(last + 1).skip(first) {
        out += &format!("{}\t{}\n", index + 1, line.trim_end_matches('\r'));
    }
    Ok(out)
}

fn list_matches(found: &Matches) -> String {
    let mut out = String::new();
    for one in found.matches.iter().take(MAX_FOUND) {
        let shown: String = one.preview.trim_end().chars().take(200).collect();
        out += &format!("{}:{}\t{shown}\n", one.path, one.line + 1);
    }
    let count = found.matches.len();
    if count > MAX_FOUND {
        let more = if found.truncated { "more than " } else { "" };
        out += &format!("and {more}{} more\n", count - MAX_FOUND);
    }
    if out.is_empty() {
        out = "Nothing found".into();
    }
    out
}

/// Finds what `edits` replace. All of them are about the text as it is now.
fn plan(text: &str, edits: &Value) -> Result<Vec<(Range<usize>, String)>, String> {
    let edits = edits.as_array().filter(|edits| !edits.is_empty());
    let mut found: Vec<(Range<usize>, String)> = Vec::new();
    for (index, edit) in edits.ok_or("edits is missing")?.iter().enumerate() {
        let number = index + 1;
        let part = |name: &str| {
            let part = edit[name].as_str();
            let part = part.ok_or_else(|| format!("edit {number}: {name} is missing"))?;
            // The text has these only if its line ends are mixed.
            Ok::<_, String>(match text.contains("\r\n") {
                true => part.to_owned(),
                false => part.replace("\r\n", "\n"),
            })
        };
        let (old, new) = (part("old_text")?, part("new_text")?);
        if old.is_empty() {
            if !text.is_empty() {
                return Err(format!("edit {number}: old_text is empty"));
            }
            found.push((0..0, new));
            continue;
        }
        let places: Vec<_> = text.match_indices(&old).map(|(at, _)| at).collect();
        match places.len() {
            0 => {
                return Err(format!(
                    "edit {number}: old_text is not in the file. Read it again, as it may have changed"
                ));
            }
            1 => {}
            count if edit["all"] != true => {
                return Err(format!(
                    "edit {number}: old_text is in the file {count} times. Add more of the text around it"
                ));
            }
            _ => {}
        }
        found.extend(
            places
                .into_iter()
                .map(|at| (at..at + old.len(), new.clone())),
        );
    }
    found.sort_by_key(|(range, _)| range.start);
    if found.windows(2).any(|pair| pair[0].0.end > pair[1].0.start)
        || (text.is_empty() && found.len() > 1)
    {
        return Err("two edits change the same text".into());
    }
    Ok(found)
}

impl App {
    pub fn agent_called(&mut self, call: Call) {
        let path = call.arguments["path"].as_str().unwrap_or_default();
        let what = format!("{} {path}", call.tool).trim_end().to_owned();
        // Agents share a connection with those that they start.
        let agent = match call.arguments["as"].as_str().map(str::trim) {
            Some(name) if !name.is_empty() => {
                let name: String = name.chars().take(MAX_NAME).collect();
                format!("{} / {name}", call.agent)
            }
            _ => call.agent,
        };
        self.agents.last = Some((agent.clone(), what));
        self.agents.waiting.push(Job {
            agent,
            tool: call.tool,
            arguments: call.arguments,
            reply: Some(call.reply),
            since: Instant::now(),
            started: false,
        });
    }

    pub fn agents_due(&mut self) {
        self.agents.due = false;
    }

    /// Opens or closes the way in for agents, and goes on with what they asked for.
    pub fn sync_agents(&mut self, tx: &mut Tx) {
        self.sync_door();
        self.fade_paints();
        self.agents.quiet = self.terminals.focused;
        for mut job in std::mem::take(&mut self.agents.waiting) {
            let answer = match self.run_tool(&mut job, tx) {
                Ok(Outcome::Done(text)) => Ok(text),
                Ok(Outcome::Later) if job.since.elapsed() < PATIENCE => {
                    self.agents.waiting.push(job);
                    continue;
                }
                Ok(Outcome::Later) => Err("kod is still waiting for this, so try again".into()),
                Ok(Outcome::Taken) => continue,
                Err(e) => Err(e),
            };
            if let Some(reply) = job.reply.take() {
                reply.send(answer);
            }
        }
        self.agents.quiet = false;
        self.agents.not_opened.clear();
        if !self.agents.waiting.is_empty() && !self.agents.due {
            self.agents.due = true;
            self.spawn_after(RETRY, || Message::AgentsDue);
        }
    }

    fn sync_door(&mut self) {
        let dir = self.config.dir().map(|dir| dir.join("agents"));
        let Some(dir) = dir.filter(|_| self.config.settings.agents) else {
            if self.agents.door.is_some() || self.agents.failed {
                self.agents = Agents::default();
            }
            return;
        };
        if self.agents.failed {
            return;
        }
        let mut result = Ok(());
        if self.agents.door.is_none() {
            let (sender, waker) = self.outside();
            let opened = Door::open(dir, move |call| {
                if sender.send(Message::Agent(call)).is_ok()
                    && let Some(wake) = &waker
                {
                    wake();
                }
            });
            result = opened.map(|door| self.agents.door = Some(door));
        }
        let place = (self.local_root().cloned(), self.is_guest());
        if let Some(door) = &self.agents.door
            && self.agents.announced.as_ref() != Some(&place)
        {
            result = door.announce(place.0.as_deref(), place.1);
            self.agents.announced = Some(place);
        }
        if let Err(e) = result {
            self.agents = Agents::default();
            self.agents.failed = true;
            self.notice = Some(format!("Agents can't connect: {e}"));
        }
    }

    /// How a path is called when talking to agents.
    pub fn agent_name(&self, path: &Path) -> String {
        let inside = self
            .root
            .as_deref()
            .and_then(|root| path.strip_prefix(root).ok());
        match inside {
            Some(inside) => inside.to_string_lossy().replace('\\', "/"),
            None => Paths::for_root(path).to_server(path),
        }
    }

    /// The file that an agent names. It has to be in the open folder.
    fn agent_path(&self, name: &str) -> Result<PathBuf, String> {
        if self.is_guest() {
            let inside = name.strip_prefix("./").unwrap_or(name);
            let path = self.path_in_room(inside);
            return path.ok_or_else(|| {
                format!("{name} is not in the room. Paths have to be relative to its folder")
            });
        }
        let root = self.local_root().ok_or("no folder is open in kod")?;
        let path = if name.starts_with('/') {
            Paths::for_root(root).from_program(name)
        } else {
            root.join(name.replace('/', MAIN_SEPARATOR_STR))
        };
        let path = viewer::clean(&path);
        let outside = || format!("{name} is not in the folder that is open in kod");
        let inside = path.strip_prefix(root).map_err(|_| outside())?;
        if inside.as_os_str().is_empty() {
            return Err(format!("{name} is a folder"));
        }
        let is_git = |part: Component| part.as_os_str().eq_ignore_ascii_case(".git");
        if inside.components().any(is_git) {
            return Err("agents can't use the files of git itself".into());
        }
        // A link can lead out of the folder.
        let existing = path
            .ancestors()
            .find(|part| part.symlink_metadata().is_ok());
        let real = existing.and_then(|part| part.canonicalize().ok());
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        if !real.is_some_and(|real| real.starts_with(root)) {
            return Err(outside());
        }
        Ok(path)
    }

    fn doc_at(&self, path: &Path) -> Option<&Doc> {
        let mut docs = self.docs.iter();
        docs.find(|doc| doc.path.as_deref() == Some(path))
    }

    /// The document with a file, which opens in a tab behind the others. `None` until it is there.
    pub fn agent_doc(&mut self, job: &Job) -> Result<Option<DocId>, String> {
        let name = job.text("path")?;
        let path = self.agent_path(name)?;
        self.doc_for(name, path, false)
    }

    fn doc_for(&mut self, name: &str, path: PathBuf, new: bool) -> Result<Option<DocId>, String> {
        if let Some(doc) = self.doc_at(&path) {
            return match doc.viewer {
                None => Ok(Some(doc.id)),
                Some(_) => Err(format!("{name} is not a text file")),
            };
        }
        if let Some(e) = self.agents.not_opened.get(&path) {
            return Err(format!("Could not open {name}: {e}"));
        }
        if self.agents.opening.contains(&path) {
            return Ok(None);
        }
        let guest = self.is_guest();
        let exists = match guest {
            true => self.is_in_room(&path),
            false => path.exists(),
        };
        if !new && !exists {
            return Err(format!("{name} does not exist"));
        }
        if viewer::kind(&path).is_some() {
            return Err(format!("{name} is not a text file"));
        }
        self.agents.opening.insert(path.clone());
        if guest {
            self.open_for_agent_in_room(&path, new);
            return Ok(None);
        }
        let project = self.find_project(&path);
        self.spawn(move || Message::AgentOpened {
            result: file::load(&path),
            project: project(),
            path,
        });
        Ok(None)
    }

    /// A file of the room is there, or can't be opened. Returns whether an agent has asked for it.
    pub fn agent_was_waiting(&mut self, path: &Path, error: Option<&str>) -> bool {
        let waited = self.agents.opening.remove(path);
        if let Some(error) = error.filter(|_| waited) {
            let error = error.to_owned();
            self.agents.not_opened.insert(path.to_owned(), error);
        }
        waited
    }

    /// The room is gone, so nothing comes from it any more.
    pub fn agents_left_room(&mut self) {
        self.agents.opening.retain(|path| !is_remote(path));
    }

    pub fn agent_opened(
        &mut self,
        path: PathBuf,
        project: PathBuf,
        result: Result<Loaded, LoadError>,
        tx: &mut Tx,
    ) {
        self.agents.opening.remove(&path);
        match result {
            Ok(_) if self.doc_at(&path).is_some() => {}
            Ok(loaded) => {
                let id = self.add_doc(Some(path), Some(project), loaded);
                self.load_base(id);
                if self.active.is_none() {
                    self.select(id, tx);
                }
            }
            Err(e) => {
                self.agents.not_opened.insert(path, e.to_string());
            }
        }
    }

    fn run_tool(&mut self, job: &mut Job, tx: &mut Tx) -> Result<Outcome, String> {
        self.check_agent_rights(&job.tool)?;
        match job.tool.as_str() {
            "open_files" => Ok(Outcome::Done(self.list_open())),
            "read_file" => self.read_for_agent(job),
            "edit_file" => self.edit_for_agent(job, tx),
            "create_file" => self.create_for_agent(job),
            "save_files" => self.save_for_agent(job, tx),
            "open_file" => self.open_for_agent(job, tx),
            "close_file" => self.close_for_agent(job, tx),
            "undo_edit" => self.undo_for_agent(job, tx),
            "show_files" => self.arrange_for_agent(job, tx),
            "zoom" => self.zoom_for_agent(job),
            "run_command" => self.command_for_agent(job, tx),
            "highlight" => self.highlight_for_agent(job, tx),
            "clear_highlights" => self.clear_for_agent(job),
            "select_text" => self.select_for_agent(job, tx),
            "find_in_file" => self.find_for_agent(job, tx),
            "search_folder" => self.search_for_agent(job, tx),
            _ if self.is_guest() => {
                Err("Language servers only run in the kod of the room's owner".into())
            }
            _ => self.ask_for_agent(job),
        }
    }

    fn list_open(&self) -> String {
        let files = self.docs.iter().filter(|doc| doc.viewer.is_none());
        let mut out = String::new();
        for doc in files {
            let Some(path) = &doc.path else {
                out += "A new file without a name, which only the user can see\n";
                continue;
            };
            out += &self.agent_name(path);
            if doc.dirty {
                out += ", unsaved changes";
            }
            if self.active == Some(doc.id) {
                let text = &doc.edit.text;
                let line = |byte: usize| text[..byte].matches('\n').count() + 1;
                let (start, end) = doc.edit.range();
                out += &format!(", the user is here at line {}", line(doc.edit.focus));
                if start < end {
                    out += &format!(", with lines {}-{} selected", line(start), line(end));
                }
            }
            out.push('\n');
        }
        if out.is_empty() {
            out += "No files are open\n";
        }
        if let Some(room) = self.room_for_agent() {
            out = format!("{room}\n{out}");
        }
        let doc = self.active_doc().filter(|doc| doc.path.is_some());
        let selected = doc.map_or("", |doc| doc.edit.selected());
        if !selected.is_empty() {
            let shown: String = selected.chars().take(MAX_SELECTED).collect();
            let rest = if shown.len() < selected.len() {
                "\n…"
            } else {
                ""
            };
            out += &format!("\nThe selected text:\n{shown}{rest}\n");
        }
        out
    }

    fn read_for_agent(&mut self, job: &mut Job) -> Result<Outcome, String> {
        let name = job.text("path")?.to_owned();
        let path = self.agent_path(&name)?;
        let lines = (job.line("start_line")?, job.line("end_line")?);
        if let Some(doc) = self.doc_at(&path) {
            if doc.viewer.is_some() {
                return Err(format!("{name} is not a text file"));
            }
            return numbered(&name, &doc.edit.text, lines, doc.dirty).map(Outcome::Done);
        }
        // Reading many files must not open many tabs.
        if self.is_guest() {
            let reply = job.take_reply()?;
            let answer = move |text: Result<String, String>| {
                reply.send(match text {
                    Ok(text) => numbered(&name, &text, lines, false),
                    Err(e) => Err(format!("Could not read {name}: {e}")),
                });
            };
            return self.read_in_room(&path, answer).map(|()| Outcome::Taken);
        }
        let reply = job.take_reply()?;
        let read = move || {
            reply.send(match file::load(&path) {
                Ok(loaded) if loaded.stamp.is_none() => Err(format!("{name} does not exist")),
                Ok(loaded) => numbered(&name, &loaded.text, lines, false),
                Err(e) => Err(format!("Could not read {name}: {e}")),
            });
        };
        rune::task::spawn("kod-agent", read).map_err(|e| e.to_string())?;
        Ok(Outcome::Taken)
    }

    fn edit_for_agent(&mut self, job: &Job, tx: &mut Tx) -> Result<Outcome, String> {
        let Some(id) = self.agent_doc(job)? else {
            return Ok(Outcome::Later);
        };
        let doc = self.doc_mut(id).ok_or("the file was closed")?;
        let wanted = job.arguments["version"].as_str();
        if wanted.is_some_and(|wanted| wanted != version(&doc.edit.text)) {
            return Err("The file has changed since you read it, so read it again".into());
        }
        let edits = plan(&doc.edit.text, &job.arguments["edits"])?;
        let count = edits.len();
        let hunks = doc.apply_for_agent(&job.agent, edits);
        self.watch(id, &hunks, Some(&job.agent), tx);
        let doc = self.doc(id).ok_or("the file was closed")?;
        Ok(Outcome::Done(format!(
            "Made {count} change{}. Not saved yet. The version is {} now",
            if count == 1 { "" } else { "s" },
            version(&doc.edit.text)
        )))
    }

    fn create_for_agent(&mut self, job: &mut Job) -> Result<Outcome, String> {
        let name = job.text("path")?.to_owned();
        let text = job.text("text")?.replace("\r\n", "\n");
        let path = self.agent_path(&name)?;
        let exists = match self.is_guest() {
            true => self.is_in_room(&path),
            false => path.exists(),
        };
        if !job.started && (exists || self.doc_at(&path).is_some()) {
            return Err(format!("{name} is there already"));
        }
        job.started = true;
        let Some(id) = self.doc_for(&name, path, true)? else {
            return Ok(Outcome::Later);
        };
        let doc = self.doc_mut(id).ok_or("the file was closed")?;
        // The owner of a room has already made the file.
        let is_new = doc.stamp.is_none() || doc.linked.is_some();
        if !is_new || !doc.edit.text.is_empty() {
            return Err(format!("{name} is there already"));
        }
        doc.apply_for_agent(&job.agent, vec![(0..0, text)]);
        Ok(Outcome::Done(format!(
            "Opened {name}. The text is not on the disk before you save it"
        )))
    }

    fn save_for_agent(&mut self, job: &mut Job, tx: &mut Tx) -> Result<Outcome, String> {
        let names = job.arguments["paths"].as_array();
        let names = names.ok_or("paths is missing")?.iter();
        let names: Vec<_> = names.filter_map(Value::as_str).map(str::to_owned).collect();
        let mut docs = Vec::new();
        for name in names {
            let path = self.agent_path(&name)?;
            let doc = self.doc_at(&path).filter(|doc| doc.viewer.is_none());
            docs.push((doc.ok_or(format!("{name} is not open"))?.id, name));
        }
        if !job.started {
            job.started = true;
            for (id, _) in &docs {
                let doc = self.doc(*id);
                if doc.is_some_and(|doc| doc.dirty || doc.stamp.is_none()) {
                    self.save(*id, tx);
                }
            }
        }
        let is_saving = |id: &DocId| self.doc(*id).is_some_and(Doc::is_saving);
        if docs.iter().any(|(id, _)| is_saving(id)) {
            return Ok(Outcome::Later);
        }
        let mut out = String::new();
        for (id, name) in &docs {
            let saved = self
                .doc(*id)
                .is_some_and(|doc| !doc.dirty && doc.stamp.is_some());
            out += &if saved {
                format!("Saved {name}\n")
            } else if self.prompt == Some(Prompt::Overwrite(*id)) {
                format!("{name} has changed on the disk. kod asks the user what to do\n")
            } else {
                format!("{name} has unsaved changes\n")
            };
        }
        Ok(Outcome::Done(out))
    }

    fn open_for_agent(&mut self, job: &Job, tx: &mut Tx) -> Result<Outcome, String> {
        let Some(id) = self.agent_doc(job)? else {
            return Ok(Outcome::Later);
        };
        if job.is_set("show") {
            self.make_way(tx)?;
            let place = job.line("line")?.map(|line| Place::new(line, 0..0));
            self.remember_place();
            self.show(id, place, tx);
            self.keep_tab(id);
        }
        Ok(Outcome::Done("It is open".into()))
    }

    /// Whether the window can show something else. A search that an agent has opened goes away.
    fn make_way(&mut self, tx: &mut Tx) -> Result<(), String> {
        if self.agents.searching && self.is_searching_folder() && self.prompt.is_none() {
            self.close_picker(tx);
        }
        match self.has_dialog() {
            true => Err("The user is in a dialog of kod, so nothing else can be shown now".into()),
            false => Ok(()),
        }
    }

    /// Marks what an agent has changed for a moment, and goes there if the user wants that.
    fn watch(&mut self, id: DocId, hunks: &[Hunk], agent: Option<&str>, tx: &mut Tx) {
        let Some(doc) = self.doc_mut(id) else { return };
        let (mut first, mut grown, mut name) = (None, 0, agent);
        for Hunk { old, new } in hunks {
            let start = old.start.saturating_add_signed(grown);
            grown += new.len() as isize - old.len() as isize;
            let range = start..start + new.len();
            first.get_or_insert(range.clone());
            if !range.is_empty() {
                let fresh = Paint {
                    range,
                    background: None,
                    color: None,
                    note: name.take().map(str::to_owned),
                    until: Some(Instant::now() + paints::FRESH),
                };
                doc.paints.add(fresh, &doc.edit.text);
            }
        }
        let Some(first) = first else { return };
        if let Some(agent) = agent {
            self.tell_agent(id, agent, first.clone());
        }
        self.spawn_after(paints::FRESH, || Message::AgentsDue);
        if self.agents.follow && !self.has_dialog() {
            self.show_place(id, first, tx);
        }
    }

    /// Undoes the last change of an agent in the active document, or makes it again.
    pub fn step_agent(&mut self, back: bool, tx: &mut Tx) {
        let Some(id) = self.active else { return };
        let Some(doc) = self.doc_mut(id) else { return };
        let hunks = doc.step_agent(None, back);
        match hunks.is_empty() {
            true => self.notice = Some("No agent has changed this file since it was opened".into()),
            false => self.watch(id, &hunks, None, tx),
        }
        self.focus_editor(tx);
    }

    fn undo_for_agent(&mut self, job: &Job, tx: &mut Tx) -> Result<Outcome, String> {
        let name = job.text("path")?;
        let path = self.agent_path(name)?;
        let id = self.doc_at(&path).ok_or(format!("{name} is not open"))?.id;
        let doc = self.doc_mut(id).ok_or("the file was closed")?;
        let hunks = doc.step_agent(Some(&job.agent), true);
        if hunks.is_empty() {
            return Err("you have no change in this file to undo".into());
        }
        let version = version(&doc.edit.text);
        self.watch(id, &hunks, Some(&job.agent), tx);
        Ok(Outcome::Done(format!(
            "Your last change is undone. Not saved yet. The version is {version} now"
        )))
    }

    /// Shows files next to each other, so that the user can watch all of them.
    fn arrange_for_agent(&mut self, job: &Job, tx: &mut Tx) -> Result<Outcome, String> {
        let names = job.arguments["paths"].as_array();
        let names = names.ok_or("paths is missing")?.iter();
        let names: Vec<_> = names.filter_map(Value::as_str).collect();
        if names.is_empty() || names.len() > panes::MAX_ARRANGED {
            return Err(format!("paths has to have 1 to {}", panes::MAX_ARRANGED));
        }
        let mut docs = Vec::new();
        for name in &names {
            let path = self.agent_path(name)?;
            docs.push(self.doc_for(name, path, false)?);
        }
        let Some(mut docs) = docs.into_iter().collect::<Option<Vec<_>>>() else {
            return Ok(Outcome::Later);
        };
        let mut seen = HashSet::new();
        docs.retain(|id| seen.insert(*id));
        self.make_way(tx)?;
        self.remember_place();
        self.arrange(&docs, tx);
        Ok(Outcome::Done(format!("The user sees {}", names.join(", "))))
    }

    fn zoom_for_agent(&mut self, job: &Job) -> Result<Outcome, String> {
        let percent = job.arguments["percent"].as_u64();
        let percent = percent.ok_or("percent is missing")?;
        self.set_zoom(u16::try_from(percent).unwrap_or(u16::MAX));
        Ok(Outcome::Done(format!(
            "The zoom is {}% now",
            self.zoom.percent
        )))
    }

    fn command_for_agent(&mut self, job: &Job, tx: &mut Tx) -> Result<Outcome, String> {
        let id = job.text("command")?;
        let command = Command::from_id(id).filter(|c| kod_mcp::COMMANDS.contains(c));
        let command = command.ok_or_else(|| format!("agents can't run {id}"))?;
        self.make_way(tx)?;
        if !self.can_run(command) {
            return Err(format!("{} has nothing to act on now", command.title()));
        }
        self.run(command, tx);
        Ok(Outcome::Done(format!("Done: {}", command.title())))
    }

    fn highlight_for_agent(&mut self, job: &Job, tx: &mut Tx) -> Result<Outcome, String> {
        let Some(id) = self.agent_doc(job)? else {
            return Ok(Outcome::Later);
        };
        let parts = job.arguments["parts"].as_array();
        let parts = parts.filter(|parts| !parts.is_empty());
        let doc = self.doc(id).ok_or("the file was closed")?;
        let mut found = Vec::new();
        for (index, part) in parts.ok_or("parts is missing")?.iter().enumerate() {
            let read = || {
                let note = part["note"].as_str().map(|note| {
                    let words: Vec<_> = note.split_whitespace().collect();
                    words.join(" ").chars().take(MAX_NOTE).collect()
                });
                Ok::<_, String>(Paint {
                    range: place_in(&doc.edit.text, part)?,
                    background: color_in(part, "background")?,
                    color: color_in(part, "color")?,
                    note,
                    until: None,
                })
            };
            found.push(read().map_err(|e| format!("part {}: {e}", index + 1))?);
        }
        let show = job.is_set("show");
        if show {
            self.make_way(tx)?;
        }
        let (first, count) = (found[0].range.clone(), found.len());
        let doc = self.doc_mut(id).ok_or("the file was closed")?;
        for paint in found {
            doc.paints.add(paint, &doc.edit.text);
        }
        if show {
            self.remember_place();
            self.show_place(id, first, tx);
        }
        self.keep_tab(id);
        let plural = if count == 1 { "" } else { "s" };
        Ok(Outcome::Done(format!("Highlighted {count} part{plural}")))
    }

    fn clear_for_agent(&mut self, job: &Job) -> Result<Outcome, String> {
        if job.arguments["path"].is_null() {
            self.clear_paints();
        } else {
            let path = self.agent_path(job.text("path")?)?;
            let mut docs = self.docs.iter_mut();
            if let Some(doc) = docs.find(|doc| doc.path.as_ref() == Some(&path)) {
                doc.paints = Paints::default();
            }
        }
        Ok(Outcome::Done("Removed the highlights".into()))
    }

    fn select_for_agent(&mut self, job: &Job, tx: &mut Tx) -> Result<Outcome, String> {
        let Some(id) = self.agent_doc(job)? else {
            return Ok(Outcome::Later);
        };
        let doc = self.doc(id).ok_or("the file was closed")?;
        let range = place_in(&doc.edit.text, &job.arguments)?;
        self.make_way(tx)?;
        self.remember_place();
        self.show_bytes(id, range, tx);
        self.keep_tab(id);
        Ok(Outcome::Done("Selected it".into()))
    }

    /// How to search, and for what.
    fn query_of(job: &Job) -> Result<(String, Options, Query), String> {
        let options = Options {
            case: job.is_set("match_case"),
            word: job.is_set("whole_word"),
            regex: job.is_set("regex"),
        };
        let text = job.text("query")?.to_owned();
        let query = Query::new(&text, options)?.ok_or("query is empty")?;
        Ok((text, options, query))
    }

    fn find_for_agent(&mut self, job: &Job, tx: &mut Tx) -> Result<Outcome, String> {
        let (text, options, _) = Self::query_of(job)?;
        let Some(id) = self.agent_doc(job)? else {
            return Ok(Outcome::Later);
        };
        self.make_way(tx)?;
        self.remember_place();
        self.show(id, None, tx);
        self.keep_tab(id);
        self.find.search = None;
        self.find.replacing = false;
        self.find.options = options;
        self.find.query = TextEdit::new(text);
        self.show_find(tx);
        self.find_typed(tx);
        let doc = self.doc(id).ok_or("the file was closed")?;
        let matches = &self.find.matches;
        if matches.is_empty() {
            return Ok(Outcome::Done("Nothing found".into()));
        }
        let mut lines: Vec<_> = matches.iter().map(|at| doc.line_at(at.start)).collect();
        lines.dedup();
        let mut out = format!("{} matches, which the user sees now\n", matches.len());
        for &line in lines.iter().take(MAX_FOUND) {
            let shown = doc.edit.text[doc.line(line)].trim();
            let shown: String = shown.chars().take(200).collect();
            out += &format!("{}\t{shown}\n", line + 1);
        }
        if lines.len() > MAX_FOUND {
            out += &format!("and {} more lines\n", lines.len() - MAX_FOUND);
        }
        Ok(Outcome::Done(out))
    }

    fn search_for_agent(&mut self, job: &mut Job, tx: &mut Tx) -> Result<Outcome, String> {
        let (text, options, query) = Self::query_of(job)?;
        let guest = self.is_guest();
        if guest && self.is_agent_searching() {
            return Ok(Outcome::Later);
        }
        if job.is_set("show") {
            self.make_way(tx)?;
            self.find.options = options;
            self.find.replacing = false;
            self.open_picker_with(PickerKind::Search, Source::None, &text, tx);
            self.agents.searching = true;
        }
        let reply = job.take_reply()?;
        let answer = move |found: &Matches| reply.send(Ok(list_matches(found)));
        if guest {
            return self
                .search_room_for_agent(text, options, answer)
                .map(|()| Outcome::Taken);
        }
        let root = self.local_root().cloned();
        let root = root.ok_or("no folder is open in kod")?;
        let unsaved = self.docs.iter().filter(|doc| doc.dirty);
        let unsaved = unsaved.filter_map(|doc| Some((doc.path.clone()?, doc.edit.text.clone())));
        let unsaved = unsaved.collect();
        let work = move || {
            let found = search::search_folder(&root, &query, &unsaved, || false);
            answer(&found);
        };
        rune::task::spawn("kod-agent", work).map_err(|e| e.to_string())?;
        Ok(Outcome::Taken)
    }

    fn close_for_agent(&mut self, job: &Job, tx: &mut Tx) -> Result<Outcome, String> {
        let name = job.text("path")?;
        let path = self.agent_path(name)?;
        let doc = self.doc_at(&path).ok_or(format!("{name} is not open"))?;
        if self.would_lose(doc) || doc.is_saving() {
            return Err(format!("{name} has unsaved changes"));
        }
        self.remove(doc.id, tx);
        Ok(Outcome::Done(format!("Closed {name}")))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn edits_have_to_fit() {
        let of = |text: &str, edits: Value| plan(text, &edits);
        let edit = |old: &str, new: &str| json!({ "old_text": old, "new_text": new });
        let found = of("a b c", json!([edit("c", "C"), edit("a", "A")])).unwrap();
        assert_eq!(found, [(0..1, "A".into()), (4..5, "C".into())]);
        let all = json!([{ "old_text": "a", "new_text": "b", "all": true }]);
        assert_eq!(of("a a", all).unwrap().len(), 2);
        assert_eq!(
            of("", json!([edit("", "x")])).unwrap(),
            [(0..0, "x".into())]
        );
        assert_eq!(of("a\nb", json!([edit("a\r\nb", "c")])).unwrap()[0].0, 0..3);
        for (text, edits, error) in [
            ("a", json!([edit("b", "")]), "not in the file"),
            ("a a", json!([edit("a", "")]), "2 times"),
            ("a", json!([edit("", "")]), "empty"),
            (
                "abc",
                json!([edit("ab", ""), edit("bc", "")]),
                "the same text",
            ),
            ("a", json!([]), "missing"),
        ] {
            let e = of(text, edits).unwrap_err();
            assert!(e.contains(error), "{e}");
        }
    }

    #[test]
    fn lines_have_numbers() {
        let text = numbered("a", "x\ny\nz", (Some(1), Some(9)), true).unwrap();
        assert!(text.starts_with("a, lines 2-3 of 3, with unsaved changes, version "));
        assert!(text.ends_with("\n2\ty\n3\tz\n"));
        assert!(numbered("a", "x", (Some(1), None), false).is_err());
        assert!(numbered("a", "x\ny", (Some(1), Some(0)), false).is_err());
    }
}
