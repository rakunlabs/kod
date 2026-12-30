//! Those who have changed files in a room of the user, until the files are committed. They are kept
//! on the disk, as that can be days after the room has closed.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use kod_core::git::{CoAuthor, Entry};
use serde_json::{Map, Value};

use crate::app::App;
use crate::scm::full_path;
use crate::status::{read_state, write_state};

pub const STATE: &str = "co_authors";

#[derive(Default)]
pub struct Helpers {
    files: BTreeMap<PathBuf, Vec<CoAuthor>>,
    /// The files to forget if git, which looks at them now, finds no changes in them.
    checked: BTreeSet<PathBuf>,
}

impl Helpers {
    pub fn from_state(state: &Value) -> Self {
        let files = state.as_object().into_iter().flatten();
        let files = files.filter_map(|(path, people)| {
            let people = serde_json::from_value(people.clone()).ok()?;
            Some((PathBuf::from(path), people))
        });
        Self {
            files: files.collect(),
            checked: BTreeSet::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn files(&self) -> BTreeMap<PathBuf, Vec<CoAuthor>> {
        self.files.clone()
    }

    pub fn of(&self, top: &Path, entries: &[Entry]) -> Vec<CoAuthor> {
        people_of(&self.files, top, entries)
    }

    /// What git finds from now on doesn't say anything about the files as they are now.
    pub fn keep_all(&mut self) {
        self.checked.clear();
    }
}

/// Everybody who has changed one of the files.
pub fn people_of(
    files: &BTreeMap<PathBuf, Vec<CoAuthor>>,
    top: &Path,
    entries: &[Entry],
) -> Vec<CoAuthor> {
    let mut found: Vec<CoAuthor> = Vec::new();
    let names = entries.iter().flat_map(names_of);
    for person in names
        .filter_map(|name| files.get(&full_path(top, name)))
        .flatten()
    {
        if !found.contains(person) {
            found.push(person.clone());
        }
    }
    found
}

fn names_of(entry: &Entry) -> impl Iterator<Item = &String> {
    entry.from.iter().chain([&entry.path])
}

/// Returns whether that is new.
fn add(people: &mut Vec<CoAuthor>, by: CoAuthor) -> bool {
    let same = |own: &CoAuthor| own.name == by.name;
    if people.contains(&by) || (by.email.is_empty() && people.iter().any(same)) {
        return false;
    }
    // Now they have said their address.
    people.retain(|own| !(same(own) && own.email.is_empty()));
    people.push(by);
    true
}

/// Does the same as [`App::helped`] without a window.
pub fn remember(state_file: &Path, path: &Path, by: CoAuthor) -> io::Result<()> {
    let Some(name) = path.to_str() else {
        return Ok(());
    };
    let mut state = read_state(state_file)?;
    let files = state.entry(STATE).or_insert_with(|| Map::new().into());
    let known = files.get(name).cloned().unwrap_or_default();
    let mut people = serde_json::from_value(known).unwrap_or_default();
    if !add(&mut people, by) {
        return Ok(());
    }
    if let Some(files) = files.as_object_mut() {
        files.insert(name.into(), serde_json::to_value(people)?);
    }
    write_state(state_file, state)
}

impl App {
    /// Remembers that somebody has written a part of a file.
    pub fn helped(&mut self, path: PathBuf, by: CoAuthor) {
        self.helpers.checked.remove(&path);
        if add(self.helpers.files.entry(path.clone()).or_default(), by) {
            self.keep_helpers(vec![path]);
        }
    }

    /// Before git looks for changes.
    pub fn check_helpers(&mut self) {
        // `kod host` and other windows write there too.
        let state = self.state_file.as_deref().map(read_state);
        if let Some(Ok(state)) = state {
            self.helpers = Helpers::from_state(state.get(STATE).unwrap_or(&Value::Null));
        }
        let unsaved = self.docs.iter().filter(|doc| doc.dirty);
        let unsaved: BTreeSet<_> = unsaved.filter_map(|doc| doc.path.as_ref()).collect();
        let files = self.helpers.files.keys();
        let checked = files.filter(|path| !unsaved.contains(path));
        self.helpers.checked = checked.cloned().collect();
    }

    /// Forgets who has changed files that have no changes any more, as they were committed.
    pub fn forget_helpers(&mut self) {
        let checked = std::mem::take(&mut self.helpers.checked);
        let Some(repo) = &self.git.repo else { return };
        let changes = &repo.changes;
        let lists = [
            &changes.conflicts,
            &changes.staged,
            &changes.changed,
            &changes.untracked,
        ];
        let names = lists.into_iter().flatten().flat_map(names_of);
        let changed: BTreeSet<_> = names.map(|name| full_path(&repo.top, name)).collect();
        // The others are in repositories that git was not asked about.
        let root = self.root.as_deref();
        let here = |path: &PathBuf| root.is_some_and(|root| path.starts_with(root));
        let gone = checked.into_iter();
        let gone: Vec<_> = gone
            .filter(|path| here(path) && !changed.contains(path))
            .collect();
        if gone.is_empty() {
            return;
        }
        for path in &gone {
            self.helpers.files.remove(path);
        }
        self.keep_helpers(gone);
    }

    fn keep_helpers(&mut self, paths: Vec<PathBuf>) {
        // Those that other windows have written stay.
        let new = paths.into_iter().filter_map(|path| {
            let people = self.helpers.files.get(&path);
            let people = people.and_then(|people| serde_json::to_value(people).ok());
            Some((path.to_str()?.to_owned(), people))
        });
        let new: Vec<_> = new.collect();
        self.change_state(STATE, |state| {
            if !state.is_object() {
                *state = Map::new().into();
            }
            let Some(files) = state.as_object_mut() else {
                return;
            };
            for (path, people) in new {
                match people {
                    Some(people) => files.insert(path, people),
                    None => files.remove(&path),
                };
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_room_without_a_window_remembers_them_too() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state.json");
        std::fs::write(&file, r#"{"zoom":120}"#).unwrap();
        let path = dir.path().join("a.txt");
        for email in ["", "", "bob@x.y", ""] {
            let (name, email) = ("Bob".into(), email.into());
            remember(&file, &path, CoAuthor { name, email }).unwrap();
        }
        let state = read_state(&file).unwrap();
        assert_eq!(state["zoom"], 120);
        let files = Helpers::from_state(&state[STATE]).files;
        let bob = CoAuthor {
            name: "Bob".into(),
            email: "bob@x.y".into(),
        };
        assert_eq!(files, BTreeMap::from([(path, vec![bob])]));
    }
}
