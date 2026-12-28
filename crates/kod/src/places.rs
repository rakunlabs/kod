//! Where the caret has been, to go back and forward through.

use std::path::{Path, PathBuf};

use rune::Tx;

use crate::app::{App, DocId, Place};

/// A move over fewer lines is not worth going back from.
const FAR: usize = 10;
const MAX_PLACES: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Spot {
    doc: DocId,
    path: Option<PathBuf>,
    line: usize,
    /// In bytes.
    column: usize,
}

impl Spot {
    fn same_line(&self, other: &Self) -> bool {
        (self.doc, self.line) == (other.doc, other.line)
    }
}

#[derive(Default)]
pub struct Places {
    back: Vec<Spot>,
    forward: Vec<Spot>,
    /// Where the caret was last seen, and the revision of the text then.
    last: Option<(Spot, u64)>,
    /// A file that is being opened to go back or forward to, and whether it is back.
    opening: Option<(PathBuf, bool)>,
}

impl Places {
    fn push(&mut self, spot: Spot) {
        self.forward.clear();
        if self.back.last().is_none_or(|last| !last.same_line(&spot)) {
            self.back.push(spot);
        }
        let extra = self.back.len().saturating_sub(MAX_PLACES);
        self.back.drain(..extra);
    }
}

impl App {
    fn spot(&self) -> Option<(Spot, u64)> {
        let doc = self.active_doc()?;
        let line = doc.line_at(doc.edit.focus);
        let spot = Spot {
            doc: doc.id,
            path: doc.path.clone(),
            line,
            column: doc.edit.focus - doc.line(line).start,
        };
        Some((spot, doc.edit.content_revision()))
    }

    /// Notices when the caret has gone to another file or far away in the same one.
    pub fn sync_places(&mut self) {
        let Some((spot, revision)) = self.spot() else {
            return;
        };
        let places = &mut self.places;
        if let Some((last, old)) = places.last.replace((spot.clone(), revision)) {
            if last.doc == spot.doc {
                let edited = old != revision;
                if !edited && last.line.abs_diff(spot.line) > FAR {
                    places.push(last);
                }
            } else {
                let opened = places.opening.take();
                if opened.is_none() || opened.map(|(path, _)| path) != spot.path {
                    places.push(last);
                }
            }
        }
    }

    /// Keeps the place of the caret before a jump, however far that goes.
    pub fn remember_place(&mut self) {
        self.sync_places();
        if let Some((spot, _)) = self.spot() {
            self.places.push(spot);
        }
    }

    pub fn can_go(&self, back: bool) -> bool {
        let places = &self.places;
        !if back { &places.back } else { &places.forward }.is_empty()
    }

    /// Goes on to the next place if the file of this one was deleted.
    pub fn place_is_gone(&mut self, path: &Path, tx: &mut Tx) -> bool {
        let opening = self.places.opening.take_if(|(own, _)| own == path);
        let Some((_, back)) = opening else {
            return false;
        };
        self.glances.remove(path);
        // The place that this has left is still the one to come back to.
        let to = if back {
            &mut self.places.forward
        } else {
            &mut self.places.back
        };
        to.pop();
        self.go_through_places(back, tx);
        true
    }

    pub fn go_through_places(&mut self, back: bool, tx: &mut Tx) {
        self.sync_places();
        let here = self.spot().map(|(spot, _)| spot);
        loop {
            let places = &mut self.places;
            let from = if back {
                &mut places.back
            } else {
                &mut places.forward
            };
            let Some(spot) = from.pop() else { return };
            if here.as_ref().is_some_and(|here| here.same_line(&spot)) {
                continue;
            }
            let mut docs = self.docs.iter();
            let is_same = |path: &Option<PathBuf>| path.is_some() && *path == spot.path;
            let open = docs.find(|doc| doc.id == spot.doc || is_same(&doc.path));
            let open = open.map(|doc| doc.id);
            let file = spot.path;
            // A new file that was closed is gone.
            if open.is_none() && file.is_none() {
                continue;
            }
            if let Some(here) = here {
                let to = if back {
                    &mut self.places.forward
                } else {
                    &mut self.places.back
                };
                to.push(here);
            }
            let place = Some(Place::new(spot.line, spot.column..spot.column));
            match (open, file) {
                (Some(id), _) => {
                    self.show(id, place, tx);
                    self.places.last = self.spot();
                }
                (None, Some(path)) => {
                    self.places.opening = Some((path.clone(), back));
                    self.glance_at(path, place);
                }
                (None, None) => {}
            }
            return;
        }
    }
}
