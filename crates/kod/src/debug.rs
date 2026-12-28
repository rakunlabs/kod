//! Running a program in a debugger: breakpoints, what the debugger says, and what to ask it.

mod breakpoints;
mod panel;

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use kod_core::command::Command;
use kod_dap::{
    Capabilities, CargoBuild, Client, Event, Frame, Launch, RequestId, Scope, Thread, Variable,
};
use kod_lang::{Debugger, RunDebug};
use kod_rpc::Paths;
use rune::{TextEdit, Tx};
use serde_json::{Value, json};

use crate::app::{App, DocId, Message, Place};
use crate::runs::{fill, values};

pub use breakpoints::{Breakpoints, marks};
pub use panel::panel;

pub type SessionId = u64;

/// A project's own settings for its debugger.
const PROJECT_FILE: &str = ".kod/debug.toml";
/// How many elements of a list are shown.
const MAX_ELEMENTS: u64 = 100;
const MAX_LINES: usize = 2000;
const MAX_LINE: usize = 2000;

#[derive(Default)]
pub struct Debug {
    /// Whether the panel is shown.
    pub open: bool,
    height: Option<f32>,
    pub breakpoints: Breakpoints,
    pub session: Option<Session>,
    output: Vec<Line>,
    /// What is typed in the console.
    pub input: TextEdit,
    history: Vec<String>,
    /// The entry of the history that is shown.
    recalled: usize,
    /// Waits until everything is saved.
    waiting: Option<Target>,
    last: Option<Target>,
    /// The programs chosen for projects that don't say which one to run.
    programs: HashMap<PathBuf, PathBuf>,
    next_id: SessionId,
}

/// What to debug.
#[derive(Clone)]
struct Target {
    debugger: Debugger,
    file: PathBuf,
    project: PathBuf,
    /// The test to debug, which the project's own settings are not for.
    test: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Program,
    Error,
    /// From kod or the debugger itself.
    Note,
    Input,
}

struct Line {
    kind: Kind,
    text: String,
    /// More of the same line can follow.
    open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Building,
    Starting,
    Running,
    Stopped { thread: i64 },
}

enum Purpose {
    Initialize,
    Launch,
    Breakpoints(PathBuf),
    Threads,
    /// The calls of a thread.
    Stack,
    Scopes,
    Variables(i64),
    /// Continues a thread that was stopped.
    Resume(i64),
    Console,
    Hover {
        doc: DocId,
        byte: usize,
    },
    Other,
}

pub struct Session {
    id: SessionId,
    target: Target,
    paths: Paths,
    /// `None` while the program is being built.
    client: Option<Client>,
    launch: Value,
    can: Capabilities,
    pub state: State,
    reason: String,
    threads: Vec<Thread>,
    frames: Vec<Frame>,
    /// The index of the call whose variables are shown.
    frame: usize,
    scopes: Vec<Scope>,
    variables: HashMap<i64, Vec<Variable>>,
    /// The scopes and variables that are open, by the names that lead to them.
    open: HashSet<Vec<String>>,
    pending: HashMap<RequestId, Purpose>,
}

/// A call whose file is there.
pub struct FoundFrame {
    index: usize,
    /// The debugger's number for the call.
    id: i64,
    path: PathBuf,
    line: usize,
}

/// What has to be known before the debugger starts.
pub struct Prepared {
    debugger: Debugger,
    program: Option<String>,
    log: String,
}

impl Session {
    fn ask(&mut self, command: &str, arguments: Value, purpose: Purpose) {
        if let Some(client) = &self.client {
            let id = client.request(command, arguments);
            self.pending.insert(id, purpose);
        }
    }

    fn stopped(&self) -> Option<i64> {
        match self.state {
            State::Stopped { thread } => Some(thread),
            _ => None,
        }
    }

    fn launch(&mut self) {
        let launch = self.launch.clone();
        self.ask("launch", launch, Purpose::Launch);
    }

    fn ask_variables(&mut self, reference: i64, elements: u64) {
        let mut arguments = json!({ "variablesReference": reference });
        if self.can.paging && elements > MAX_ELEMENTS {
            arguments["filter"] = "indexed".into();
            arguments["start"] = 0.into();
            arguments["count"] = MAX_ELEMENTS.into();
        }
        self.ask("variables", arguments, Purpose::Variables(reference));
    }

    /// Asks for what is open and not known yet.
    fn fill_open(&mut self) {
        let mut wanted = Vec::new();
        for scope in &self.scopes {
            let path = vec![scope.name.clone()];
            if self.open.contains(&path) {
                self.find_open(path, scope.reference, 0, &mut wanted);
            }
        }
        for (reference, elements) in wanted {
            self.ask_variables(reference, elements);
        }
    }

    fn find_open(
        &self,
        path: Vec<String>,
        reference: i64,
        elements: u64,
        wanted: &mut Vec<(i64, u64)>,
    ) {
        let Some(variables) = self.variables.get(&reference) else {
            wanted.push((reference, elements));
            return;
        };
        for variable in variables.iter().filter(|variable| variable.reference > 0) {
            let mut path = path.clone();
            path.push(variable.name.clone());
            if self.open.contains(&path) {
                self.find_open(path, variable.reference, variable.elements, wanted);
            }
        }
    }

    fn show_frame(&mut self, index: usize) {
        self.frame = index;
        if let Some(frame) = self.frames.get(index) {
            let arguments = json!({ "frameId": frame.id });
            self.ask("scopes", arguments, Purpose::Scopes);
        }
    }

    /// The file and line of a call. The file may not be here.
    fn place(&self, index: usize) -> Option<FoundFrame> {
        let frame = self.frames.get(index)?;
        let (path, line) = frame.place.as_ref()?;
        Some(FoundFrame {
            index,
            id: frame.id,
            path: self.paths.from_program(path),
            line: *line,
        })
    }

    /// The line where the program is, if it is in this file. Also whether that is the last call.
    pub fn line_in(&self, file: &Path) -> Option<(usize, bool)> {
        self.stopped()?;
        let (path, line) = self.frames.get(self.frame)?.place.as_ref()?;
        let same = self.paths.same(&self.paths.from_program(path), file);
        same.then_some((*line, self.frame == 0))
    }
}

impl Debug {
    fn print(&mut self, kind: Kind, text: &str) {
        for part in without_escapes(text).split_inclusive('\n') {
            let ends = part.ends_with('\n');
            let part = part.trim_end_matches(['\n', '\r']);
            match self.output.last_mut() {
                Some(line) if line.open && line.kind == kind => {
                    line.text.push_str(part);
                    line.open = !ends;
                }
                _ => self.output.push(Line {
                    kind,
                    text: part.to_owned(),
                    open: !ends,
                }),
            }
            if let Some(line) = self.output.last_mut() {
                line.text.truncate(line.text.floor_char_boundary(MAX_LINE));
            }
        }
        let extra = self.output.len().saturating_sub(MAX_LINES);
        self.output.drain(..extra);
    }

    /// Whether a line with just this text is in the console.
    #[cfg(test)]
    pub fn printed(&self, text: &str) -> bool {
        self.output.iter().any(|line| line.text == text)
    }

    fn note(&mut self, text: &str) {
        self.print(Kind::Note, &format!("{}\n", text.trim_end()));
    }
}

/// Leaves out the codes that color text in a terminal.
fn without_escapes(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            result.push(c);
        } else if chars.next() == Some('[') {
            chars.by_ref().find(|c| ('@'..='~').contains(c));
        }
    }
    result
}

/// Puts the values in place of names such as `${file}`.
fn fill_in(value: &toml::Value, values: &[(&str, String)]) -> Value {
    match value {
        toml::Value::String(text) => fill(text, values).into(),
        toml::Value::Array(items) => items.iter().map(|item| fill_in(item, values)).collect(),
        toml::Value::Table(table) => {
            let items = table.iter();
            let items = items.map(|(name, value)| (name.clone(), fill_in(value, values)));
            Value::Object(items.collect())
        }
        other => json!(other),
    }
}

/// Reads the project's own settings and builds the program.
fn prepare(target: &Target) -> Result<Prepared, String> {
    let file = target.project.join(PROJECT_FILE);
    let debugger = match fs::read_to_string(&file) {
        _ if target.test.is_some() => target.debugger.clone(),
        Ok(source) => target
            .debugger
            .with(&source)
            .map_err(|e| format!("{}: {e}", file.display()))?,
        Err(_) => target.debugger.clone(),
    };
    let mut prepared = Prepared {
        program: None,
        log: String::new(),
        debugger,
    };
    let Some(build) = &prepared.debugger.build else {
        return Ok(prepared);
    };
    let launch = kod_rpc::Launch {
        command: build.command.clone(),
        args: build.args.clone(),
        root: target.project.clone(),
    };
    let built = launch.run().map_err(|e| e.to_string())?;
    if build.cargo {
        let found = CargoBuild::parse(&built.output);
        let paths = Paths::for_root(&target.project);
        let program = found.program_for(&paths.to_program(&target.file));
        prepared.program = program.map(str::to_owned);
        prepared.log = found.log + &built.errors;
    } else {
        prepared.log = built.output + &built.errors;
    }
    if !built.status.success() {
        let log = prepared.log.trim_end();
        return Err(format!("{log}\n{} failed", build.command));
    }
    if build.cargo && prepared.program.is_none() {
        return Err("This project has no program to run".into());
    }
    Ok(prepared)
}

impl App {
    /// Whether a debugger command has something to act on.
    pub fn can_debug(&self, command: Command) -> bool {
        let session = self.debug.session.as_ref();
        let stopped = session.is_some_and(|session| session.stopped().is_some());
        match command {
            Command::StepOver | Command::StepInto | Command::StepOut => stopped,
            Command::StopDebugging => session.is_some() || self.debug.waiting.is_some(),
            Command::RestartDebugging => self.debug.last.is_some(),
            Command::RemoveBreakpoints => self.debug.breakpoints.count() > 0,
            Command::PauseProgram => session.is_some_and(|session| session.state == State::Running),
            Command::ToggleBreakpoint | Command::BreakpointCondition => {
                self.active_doc().is_some_and(|doc| doc.has_debugger())
            }
            _ => true,
        }
    }

    pub fn run_debug(&mut self, command: Command, tx: &mut Tx) {
        if !self.can_debug(command) {
            return;
        }
        match command {
            Command::Debug => {
                let session = self.debug.session.as_ref();
                match session.map(|session| session.stopped().is_some()) {
                    Some(true) => self.resume("continue"),
                    Some(false) => self.debug.open = true,
                    None => self.start_debugging(tx),
                }
            }
            Command::StepOver => self.resume("next"),
            Command::StepInto => self.resume("stepIn"),
            Command::StepOut => self.resume("stepOut"),
            Command::PauseProgram => {
                if let Some(session) = &mut self.debug.session {
                    let thread = session.threads.first().map_or(1, |thread| thread.id);
                    session.ask("pause", json!({ "threadId": thread }), Purpose::Other);
                }
            }
            Command::StopDebugging => {
                self.debug.waiting = None;
                self.end_debugging("Stopped");
            }
            Command::RestartDebugging => {
                self.end_debugging("Restarting");
                if let Some(target) = self.debug.last.clone() {
                    self.debug_target(target, tx);
                }
            }
            Command::ToggleBreakpoint => {
                if let Some(doc) = self.active_doc() {
                    let line = doc.edit.line_of_byte(doc.edit.focus);
                    self.toggle_breakpoint(doc.id, line);
                }
            }
            Command::BreakpointCondition => self.ask_condition(tx),
            Command::RemoveBreakpoints => self.remove_breakpoints(),
            Command::ShowBreakpoints => {
                self.debug.open = true;
                self.terminals.hide();
            }
            Command::ToggleDebugPanel => {
                self.debug.open = !self.debug.open;
                if self.debug.open {
                    self.terminals.hide();
                }
                self.focus_editor(tx);
            }
            _ => {}
        }
    }

    fn start_debugging(&mut self, tx: &mut Tx) {
        let doc = self.active_doc();
        let own = doc.and_then(|doc| {
            Some(Target {
                debugger: doc.language.as_ref()?.debugger.clone()?,
                file: doc.path.clone()?,
                project: doc.project.clone()?,
                test: None,
            })
        });
        match own.or_else(|| self.debug.last.clone()) {
            Some(target) => self.debug_target(target, tx),
            None => {
                self.notice = Some("kod has no debugger for this file. Open one to run".into());
            }
        }
    }

    /// Debugs a test or a program in a file. `own` is how, when it isn't the usual way.
    pub fn debug_run(
        &mut self,
        mut debugger: Debugger,
        own: Option<RunDebug>,
        name: String,
        file: PathBuf,
        project: PathBuf,
        tx: &mut Tx,
    ) {
        let test = own.is_some().then_some(name);
        if let Some(own) = own {
            debugger.build = own.build;
            debugger.launch = own.launch;
        }
        self.end_debugging("Stopped");
        let target = Target {
            debugger,
            file,
            project,
            test,
        };
        self.debug_target(target, tx);
    }

    fn debug_target(&mut self, target: Target, tx: &mut Tx) {
        if !self.save_to_run(&target.project, tx) {
            return;
        }
        self.debug.waiting = Some(target);
    }

    /// Starts what was waiting for files to be saved. Returns whether something changed.
    pub fn sync_debug(&mut self) -> bool {
        let moved = self.sync_breakpoints(false);
        let waiting = self.debug.waiting.as_ref();
        let Some(saved) = waiting.and_then(|target| self.is_saved(&target.project)) else {
            return moved;
        };
        let Some(target) = self.debug.waiting.take() else {
            return moved;
        };
        if saved {
            self.build(target);
        }
        true
    }

    fn build(&mut self, target: Target) {
        let id = self.debug.next_id;
        self.debug.next_id += 1;
        self.debug.last = Some(target.clone());
        self.debug.output.clear();
        self.debug.open = true;
        self.terminals.hide();
        if let Some(build) = &target.debugger.build {
            let line = format!("{} {}", build.command, build.args.join(" "));
            self.debug.note(&line);
        }
        self.debug.session = Some(Session {
            id,
            paths: Paths::for_root(&target.project),
            target: target.clone(),
            client: None,
            launch: Value::Null,
            can: Capabilities::default(),
            state: State::Building,
            reason: String::new(),
            threads: Vec::new(),
            frames: Vec::new(),
            frame: 0,
            scopes: Vec::new(),
            variables: HashMap::new(),
            open: HashSet::new(),
            pending: HashMap::new(),
        });
        self.spawn(move || Message::Prepared {
            session: id,
            result: prepare(&target),
        });
    }

    pub fn prepared(&mut self, id: SessionId, result: Result<Prepared, String>, tx: &mut Tx) {
        let session = self.debug.session.as_ref();
        let Some(session) = session.filter(|session| session.id == id) else {
            return;
        };
        let (project, paths) = (session.target.project.clone(), session.paths.clone());
        let mut prepared = match result {
            Ok(prepared) => prepared,
            Err(e) => {
                self.debug.print(Kind::Error, &format!("{e}\n"));
                self.debug.session = None;
                return;
            }
        };
        if !prepared.log.is_empty() {
            self.debug.note(&prepared.log);
        }
        let launch = toml::Value::Table(prepared.debugger.launch.clone());
        if prepared.program.is_none() && launch.to_string().contains("${program}") {
            match self.debug.programs.get(&project) {
                Some(program) => prepared.program = Some(paths.to_program(program)),
                None => return self.choose_program(id, project, prepared, tx),
            }
        }
        self.start_debugger(id, prepared);
    }

    fn choose_program(&mut self, id: SessionId, project: PathBuf, prepared: Prepared, tx: &mut Tx) {
        let options = rune::FileDialogOptions {
            title: "Choose the Program to Debug".into(),
            directory: Some(project.clone()),
            ..Default::default()
        };
        tx.open_file(options, move |app: &mut App, answer, tx| match answer {
            Ok(Some(program)) => {
                app.debug.programs.insert(project, program);
                app.prepared(
                    id,
                    Ok(Prepared {
                        log: String::new(),
                        ..prepared
                    }),
                    tx,
                );
            }
            Ok(None) => app.end_debugging("No program chosen"),
            Err(e) => app.end_debugging(&format!("Could not show the file dialog: {e}")),
        });
    }

    fn start_debugger(&mut self, id: SessionId, prepared: Prepared) {
        let deliver = self.deliver();
        let Some(session) = self.debug.session.as_mut() else {
            return;
        };
        let target = &mut session.target;
        let name = target.test.as_deref().unwrap_or_default();
        let mut values = values(&target.file, &target.project, name);
        values.insert(0, ("program", prepared.program.unwrap_or_default()));
        let debugger = prepared.debugger;
        session.launch = fill_in(&debugger.launch.clone().into(), &values);
        let launch = Launch {
            program: kod_rpc::Launch {
                command: debugger.command.clone(),
                args: debugger.args.clone(),
                root: target.project.clone(),
            },
            listens: debugger.listens,
        };
        target.debugger = debugger;
        session.state = State::Starting;
        session.client = Some(Client::start(launch, move |event| {
            deliver(Message::Debugger { session: id, event });
        }));
        session.ask("initialize", Capabilities::of_editor(), Purpose::Initialize);
    }

    /// Ends the program and its debugger. What the program printed stays.
    fn end_debugging(&mut self, note: &str) {
        if self.debug.session.take().is_some() {
            self.debug.note(note);
        }
        self.debug.breakpoints.forget_session();
    }

    fn resume(&mut self, command: &str) {
        let Some(session) = &mut self.debug.session else {
            return;
        };
        if let Some(thread) = session.stopped() {
            session.state = State::Running;
            let arguments = json!({ "threadId": thread });
            session.ask(command, arguments, Purpose::Resume(thread));
        }
    }

    pub fn on_debugger(&mut self, id: SessionId, event: Event) {
        let debug = &mut self.debug;
        let Some(session) = debug.session.as_mut().filter(|session| session.id == id) else {
            return;
        };
        match event {
            Event::Happened { name, body } => self.happened(&name, &body),
            Event::Response { id, result } => {
                if let Some(purpose) = session.pending.remove(&id) {
                    self.debugger_answered(purpose, result);
                }
            }
            Event::Ended { reason } => {
                let command = &session.target.debugger.command;
                let reason = format!("{command}: {reason}");
                self.debug.print(Kind::Error, &format!("{reason}\n"));
                self.end_debugging("The debugger has ended");
            }
        }
    }

    fn happened(&mut self, name: &str, body: &Value) {
        let debug = &mut self.debug;
        let Some(session) = &mut debug.session else {
            return;
        };
        match name {
            "initialized" => self.configure(),
            "stopped" => {
                let thread = body["threadId"].as_i64();
                let known = session.threads.first().map(|thread| thread.id);
                let thread = thread.or(known).unwrap_or(1);
                session.state = State::Stopped { thread };
                let reason = body["description"].as_str().or(body["reason"].as_str());
                session.reason = reason.unwrap_or_default().to_owned();
                session.ask("threads", json!({}), Purpose::Threads);
                let arguments = json!({ "threadId": thread, "startFrame": 0, "levels": 100 });
                session.ask("stackTrace", arguments, Purpose::Stack);
                if let Some(text) = body["text"].as_str().filter(|text| !text.is_empty()) {
                    debug.print(Kind::Error, &format!("{text}\n"));
                }
                debug.open = true;
                self.terminals.hide();
            }
            "continued" => {
                let own = session.stopped() == body["threadId"].as_i64();
                if own || body["allThreadsContinued"] == true {
                    session.state = State::Running;
                }
            }
            "output" => {
                let kind = match body["category"].as_str() {
                    Some("telemetry") => return,
                    Some("stdout") => Kind::Program,
                    Some("stderr") => Kind::Error,
                    _ => Kind::Note,
                };
                debug.print(kind, body["output"].as_str().unwrap_or_default());
            }
            "breakpoint" => debug.breakpoints.changed(&body["breakpoint"]),
            "exited" => {
                let code = body["exitCode"].as_i64().unwrap_or(0);
                debug.note(&format!("The program ended with code {code}"));
            }
            "terminated" => self.end_debugging("Finished"),
            _ => {}
        }
    }

    /// Sends the breakpoints when the debugger is ready for them, and lets the program run.
    fn configure(&mut self) {
        let Some(session) = &mut self.debug.session else {
            return;
        };
        let command = &session.target.debugger.command;
        let files = self.debug.breakpoints.files();
        // The others are for programs in other languages.
        let own = files.filter(|file| {
            let language = self.languages.for_path(file);
            let debugger = language.and_then(|language| language.debugger.as_ref());
            debugger.is_some_and(|debugger| debugger.command == *command)
        });
        for file in own.collect::<Vec<_>>() {
            let arguments = self.debug.breakpoints.request(file, &session.paths);
            let purpose = Purpose::Breakpoints(file.to_owned());
            session.ask("setBreakpoints", arguments, purpose);
        }
        if let Some(filters) = session.can.exceptions.clone().filter(|f| !f.is_empty()) {
            let arguments = json!({ "filters": filters });
            session.ask("setExceptionBreakpoints", arguments, Purpose::Other);
        }
        if session.target.debugger.breakpoints_first {
            session.launch();
        }
        if session.can.configuration_done {
            session.ask("configurationDone", json!({}), Purpose::Other);
        }
        if session.state == State::Starting {
            session.state = State::Running;
        }
    }

    fn debugger_answered(&mut self, purpose: Purpose, result: Result<Value, String>) {
        let Some(session) = &mut self.debug.session else {
            return;
        };
        let body = match result {
            Ok(body) => body,
            Err(e) => return self.debugger_failed(purpose, &e),
        };
        match purpose {
            Purpose::Initialize => {
                session.can = Capabilities::parse(&body);
                if !session.target.debugger.breakpoints_first {
                    session.launch();
                }
            }
            Purpose::Breakpoints(file) => self.debug.breakpoints.confirmed(&file, &body),
            Purpose::Threads => session.threads = kod_dap::threads(&body),
            Purpose::Stack => {
                session.frames = kod_dap::frames(&body);
                // The program may have stopped in code that is not here, such as a library.
                session.show_frame(0);
                self.find_frame(0..usize::MAX);
            }
            Purpose::Scopes => {
                session.scopes = kod_dap::scopes(&body);
                session.variables.clear();
                for scope in session.scopes.iter().filter(|scope| !scope.expensive) {
                    session.open.insert(vec![scope.name.clone()]);
                }
                session.fill_open();
            }
            Purpose::Variables(reference) => {
                let variables = kod_dap::variables(&body);
                session.variables.insert(reference, variables);
                session.fill_open();
            }
            Purpose::Console => {
                let result = body["result"].as_str().unwrap_or_default();
                self.debug.note(result);
            }
            Purpose::Hover { doc, byte } => {
                let result = body["result"].as_str().unwrap_or_default();
                let text = format!("```\n{result}\n```");
                self.show_hover(doc, byte, text);
            }
            Purpose::Launch | Purpose::Resume(_) | Purpose::Other => {}
        }
    }

    fn debugger_failed(&mut self, purpose: Purpose, error: &str) {
        let Some(session) = &mut self.debug.session else {
            return;
        };
        match purpose {
            Purpose::Hover { doc, byte } => return self.ask_hover(doc, byte),
            // Asked for before the program went on.
            Purpose::Threads | Purpose::Stack | Purpose::Scopes | Purpose::Variables(_) => return,
            Purpose::Initialize | Purpose::Launch => {
                let project = session.target.project.clone();
                self.debug.programs.remove(&project);
                self.debug.print(Kind::Error, &format!("{error}\n"));
                return self.end_debugging("Could not start the program");
            }
            Purpose::Resume(thread) if session.state == State::Running => {
                session.state = State::Stopped { thread };
            }
            _ => {}
        }
        self.debug.print(Kind::Error, &format!("{error}\n"));
    }

    /// Shows a call: its line and its variables.
    pub fn select_frame(&mut self, index: usize) {
        let Some(session) = &mut self.debug.session else {
            return;
        };
        session.show_frame(index);
        self.find_frame(index..index + 1);
    }

    /// Looks for the first of these calls whose file is there.
    fn find_frame(&mut self, calls: Range<usize>) {
        let Some(session) = &self.debug.session else {
            return;
        };
        let calls = calls.start..calls.end.min(session.frames.len());
        let places: Vec<_> = calls.filter_map(|index| session.place(index)).collect();
        let session = session.id;
        self.spawn(move || Message::FrameFound {
            session,
            found: places.into_iter().find(|place| place.path.is_file()),
        });
    }

    pub fn frame_found(&mut self, id: SessionId, found: Option<FoundFrame>, tx: &mut Tx) {
        let session = self.debug.session.as_mut();
        let session = session.filter(|session| session.id == id && session.stopped().is_some());
        let (Some(session), Some(found)) = (session, found) else {
            return;
        };
        // The program may have gone on since.
        let known = session.frames.get(found.index);
        if known.is_none_or(|frame| frame.id != found.id) {
            return;
        }
        if session.frame != found.index {
            session.show_frame(found.index);
        }
        self.go_to(found.path, Some(Place::new(found.line, 0..0)), tx);
    }

    fn toggle_variable(&mut self, path: Vec<String>) {
        if let Some(session) = &mut self.debug.session {
            if !session.open.remove(&path) {
                session.open.insert(path);
            }
            if session.stopped().is_some() {
                session.fill_open();
            }
        }
    }

    /// Asks the debugger for the value of what was typed.
    fn run_console(&mut self) {
        let text = self.debug.input.text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.debug.input = TextEdit::default();
        self.debug.input.focused = true;
        self.debug.print(Kind::Input, &format!("> {text}\n"));
        self.debug.history.push(text.clone());
        self.debug.recalled = self.debug.history.len();
        let session = self.debug.session.as_mut();
        match session.filter(|session| session.stopped().is_some()) {
            Some(session) => {
                let mut arguments = json!({
                    "expression": text,
                    "context": session.target.debugger.console,
                });
                if let Some(frame) = session.frames.get(session.frame) {
                    arguments["frameId"] = frame.id.into();
                }
                session.ask("evaluate", arguments, Purpose::Console);
            }
            None => self.debug.note("The program has to be stopped for this"),
        }
    }

    /// Shows an earlier or later entry of the history in the console.
    fn recall(&mut self, back: bool) {
        let debug = &mut self.debug;
        let next = if back {
            debug.recalled.saturating_sub(1)
        } else {
            (debug.recalled + 1).min(debug.history.len())
        };
        debug.recalled = next;
        let text = debug.history.get(next).cloned().unwrap_or_default();
        debug.input.set_selection(0, debug.input.text.len());
        debug.input.insert(&text);
    }

    /// Asks for the value of what the pointer is on. Returns whether the debugger can tell.
    pub fn ask_value(&mut self, doc: DocId, byte: usize) -> bool {
        let Some(text) = self.doc(doc).map(|doc| &doc.edit.text) else {
            return false;
        };
        let Some(expression) = expression_at(text, byte).map(str::to_owned) else {
            return false;
        };
        let session = self.debug.session.as_mut();
        let Some(session) = session.filter(|s| s.stopped().is_some() && s.can.hover) else {
            return false;
        };
        let mut arguments = json!({ "expression": expression, "context": "hover" });
        if let Some(frame) = session.frames.get(session.frame) {
            arguments["frameId"] = frame.id.into();
        }
        session.ask("evaluate", arguments, Purpose::Hover { doc, byte });
        true
    }
}

/// The name at a byte, with the ones it belongs to: `a.b` for the `b` in `a.b.c`.
fn expression_at(text: &str, byte: usize) -> Option<&str> {
    let word = kod_core::lines::word_at(text, byte)?;
    let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let start = text[..word.start].trim_end_matches(is_part).len();
    let found = text[start..word.end].trim_start_matches('.');
    let starts_well = |c: char| c.is_alphabetic() || c == '_';
    found.starts_with(starts_well).then_some(found)
}

/// A file's name for lists.
fn short_name(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    OsStr::new(name).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_expressions() {
        let text = "x = a.b_1.c(d) + 12";
        let at = |found: &str| expression_at(text, text.find(found).unwrap());
        assert_eq!(at("b_1"), Some("a.b_1"));
        assert_eq!(at("c("), Some("a.b_1.c"));
        assert_eq!(at("d)"), Some("d"));
        assert_eq!(at("12"), None);
    }

    #[test]
    fn puts_lines_together() {
        let mut debug = Debug::default();
        debug.print(Kind::Program, "a");
        debug.print(Kind::Program, "\x1b[31mb\x1b[0m\nc\n");
        debug.print(Kind::Error, "d");
        let lines: Vec<_> = debug.output.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(lines, ["ab", "c", "d"]);
    }

    #[test]
    fn fills_in_names() {
        let table: toml::Table = "a = ['${x}/${y}', 1]\nb = { c = '${z}' }".parse().unwrap();
        let filled = fill_in(&table.into(), &[("x", "1".into()), ("y", "2".into())]);
        assert_eq!(filled, json!({ "a": ["1/2", 1], "b": { "c": "${z}" } }));
    }
}
