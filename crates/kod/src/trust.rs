//! Which folders may run code. Language servers and git can run what a folder contains, such as
//! build scripts or programs in its git settings, so they only start in folders the user trusts.

use std::path::{Component, Path, PathBuf};

use rune::Tx;
use serde_json::Value;

use crate::app::{App, Doc, Prompt};
use crate::online::is_remote;

#[derive(Default)]
pub struct Trust {
    /// Trusted, with everything in them.
    pub folders: Vec<PathBuf>,
    /// Not trusted, until kod is closed.
    declined: Vec<PathBuf>,
    /// The folder that [`Prompt::Trust`] is about.
    pub asking: Option<PathBuf>,
}

impl App {
    pub fn is_trusted(&self, path: &Path) -> bool {
        if is_remote(path) {
            return false;
        }
        // `a/../b` starts with `a`, but isn't in it.
        if path.components().any(|part| part == Component::ParentDir) {
            return false;
        }
        let own = self.config.dir().into_iter();
        let mut trusted = own.chain(self.trust.folders.iter().map(PathBuf::as_path));
        trusted.any(|folder| path.starts_with(folder))
    }

    /// The folder that would run code if it was trusted.
    pub fn restricted(&self) -> Option<&Path> {
        let runs_code = |doc: &&Doc| {
            let language = doc.language.as_ref();
            language.is_some_and(|l| !l.lsp.is_empty() || !l.linter.is_empty())
        };
        let doc = self.active_doc().filter(runs_code);
        let project = doc.and_then(|doc| doc.project.as_deref());
        let folders = self.root.as_deref().into_iter().chain(project);
        let mut folders = folders.filter(|folder| !is_remote(folder));
        folders.find(|folder| !self.is_trusted(folder))
    }

    /// Asks about a folder that was not asked about before.
    pub fn sync_trust(&mut self) -> bool {
        if self.has_dialog() {
            return false;
        }
        let folder = self.restricted().map(Path::to_owned);
        match folder.filter(|folder| !self.trust.declined.contains(folder)) {
            Some(folder) => {
                self.trust.asking = Some(folder);
                self.prompt = Some(Prompt::Trust);
                true
            }
            None => false,
        }
    }

    /// Asks again, even if the answer was no.
    pub fn ask_trust(&mut self) {
        self.trust.asking = self.restricted().map(Path::to_owned);
        if self.trust.asking.is_some() {
            self.prompt = Some(Prompt::Trust);
        }
    }

    pub fn answer_trust(&mut self, trusted: bool, tx: &mut Tx) {
        let Some(folder) = self.trust.asking.take() else {
            return;
        };
        if trusted {
            let new = Value::from(folder.to_string_lossy());
            self.trust.folders.push(folder);
            self.change_state("trusted", |known| match known.as_array_mut() {
                Some(known) if known.contains(&new) => {}
                Some(known) => known.push(new),
                None => *known = vec![new].into(),
            });
            self.refresh_git();
            self.sync_servers();
        } else if !self.trust.declined.contains(&folder) {
            self.trust.declined.push(folder);
        }
        self.focus_editor(tx);
    }
}
