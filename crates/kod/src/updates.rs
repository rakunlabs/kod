//! Looks for a newer kod, and installs it when the user wants that.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::Duration;

use kod_core::command::Command;
use kod_core::update::{self, Version};
use rune::{El, Tx};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{App, Message};
use crate::background;

/// The time between two looks, for windows that stay open.
const PAUSE: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Unknown,
    /// There was no newer version.
    Newest,
    Available(Version),
    Installing(Version),
    /// It is installed, and runs from the next start on.
    Installed(Version),
}

pub struct Updates {
    /// The file to replace. Without one, kod doesn't look for updates.
    program: Option<PathBuf>,
    pub state: State,
    checking: bool,
    /// Why the last look failed.
    error: Option<String>,
    /// It is time to look again.
    pub due: bool,
    /// Start again once kod has quit.
    pub restarting: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            program: None,
            state: State::default(),
            checking: false,
            error: None,
            due: true,
            restarting: false,
        }
    }
}

impl Updates {
    /// What the About page says.
    pub fn status(&self) -> String {
        if self.program.is_none() {
            return "This build doesn't update itself".into();
        }
        if self.checking {
            return "Checking…".into();
        }
        match (self.state, &self.error) {
            (State::Installing(version), _) => format!("Installing {version}…"),
            (State::Installed(version), _) => format!("{version} runs after a restart"),
            (_, Some(e)) => format!("Could not check: {e}"),
            (State::Available(version), _) => format!("{version} is available"),
            (State::Newest, _) => "This is the latest version".into(),
            (State::Unknown, _) => "Not checked yet".into(),
        }
    }

    pub fn can_check(&self) -> bool {
        let busy = matches!(self.state, State::Installing(_) | State::Installed(_));
        self.program.is_some() && !self.checking && !busy
    }

    pub fn can_update(&self) -> bool {
        matches!(self.state, State::Available(_) | State::Installed(_))
    }
}

impl App {
    /// Lets kod replace `program`, which is the file it runs from.
    pub fn update_program(&mut self, program: PathBuf) {
        self.updates.program = Some(program);
    }

    /// Looks for a new version now and then, if the settings allow it.
    pub fn sync_updates(&mut self) {
        if !self.updates.due || !self.config.settings.check_updates {
            return;
        }
        if self.updates.program.is_none() {
            return;
        }
        self.updates.due = false;
        self.check_updates();
        self.spawn_after(PAUSE, || Message::UpdateDue);
    }

    pub fn check_updates(&mut self) {
        let program = self.updates.program.clone();
        if let Some(program) = program.filter(|_| self.updates.can_check()) {
            self.updates.checking = true;
            self.spawn(move || {
                update::clean(&program);
                Message::UpdateChecked(update::find())
            });
        }
    }

    pub fn update_checked(&mut self, found: Result<Option<Version>, String>) {
        self.updates.checking = false;
        self.updates.error = None;
        match found {
            // The user may have started to install the one from before.
            _ if !self.updates.can_check() => {}
            Ok(Some(version)) => self.updates.state = State::Available(version),
            Ok(None) => self.updates.state = State::Newest,
            // Only the About page tells, as nobody has to be online.
            Err(e) => self.updates.error = Some(e),
        }
    }

    /// Installs the new version, or restarts kod if that is done.
    pub fn update(&mut self, tx: &mut Tx) {
        match (self.updates.state, self.updates.program.clone()) {
            (State::Available(version), Some(program)) => {
                self.updates.state = State::Installing(version);
                self.spawn(move || Message::UpdateInstalled {
                    version,
                    result: update::install(version, &program),
                });
            }
            (State::Installed(_), _) => {
                self.updates.restarting = true;
                tx.request_quit();
            }
            _ => {}
        }
    }

    pub fn update_installed(&mut self, version: Version, result: Result<(), String>) {
        self.updates.state = match result {
            Ok(()) => State::Installed(version),
            Err(e) => {
                self.notice = Some(format!("Could not update kod: {e}"));
                State::Available(version)
            }
        };
    }

    /// Ends the session as kod quits, and starts the new version if the user wants that.
    pub fn leave(&mut self) {
        self.end_session();
        // This waits a moment for the last changes to get out.
        self.online.room = None;
        if !std::mem::take(&mut self.updates.restarting) {
            return;
        }
        let foreground = Some(OsStr::new(background::FOREGROUND));
        let args = foreground
            .into_iter()
            .chain(self.local_root().map(|root| root.as_os_str()));
        if let Some(program) = &self.updates.program
            && let Err(e) = background::start(program, args)
        {
            eprintln!("kod: could not start again: {e}");
        }
    }
}

/// The button in the title bar.
pub fn button(app: &App, k: &Kit) -> Option<El> {
    let (label, help) = match app.updates.state {
        State::Available(version) if app.config.settings.check_updates => {
            ("Update", format!("Download and install kod {version}"))
        }
        State::Installing(version) => ("Updating…", format!("Installing kod {version}")),
        State::Installed(version) => ("Restart to Update", format!("Start kod {version}")),
        _ => return None,
    };
    let button = Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Small)
        .disabled(!app.updates.can_update())
        .help(help)
        .on_press(|app: &mut App, tx: &mut Tx| app.run(Command::Update, tx));
    Some(button.build(k).key("update"))
}
