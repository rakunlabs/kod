//! The text of a file that not only the user changes. Everybody who does has steps of their own to
//! undo, which a CRDT keeps apart. The editor's own steps can't do that, so they are not used then.
//! In a room, the CRDT also merges what people do at the same time.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use kod_core::text::small_edits;
use rune::{Caret, TextEdit};
use yrs::types::Delta;
use yrs::undo::{Options, UndoManager};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Assoc, GetString, IndexedSequence, Observable, Origin, ReadTxn, StateVector, Text, TextRef,
    Transact,
};

use crate::app::Doc;

const USER: &str = "user";
/// The names of agents get this in front, so that none can be the user.
const AGENT: &str = "agent ";
/// What comes from the others in a room.
const ROOM: &str = "room";
/// Moving the steps of a large text over would take long.
const MAX_REPLAYED: usize = 32 * 1024 * 1024;

/// A part of the text that was replaced, and with what. All of a change are about the text before
/// it, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: String,
}

struct Agent {
    name: String,
    steps: UndoManager<()>,
}

pub struct Shared {
    doc: yrs::Doc,
    text: TextRef,
    /// The text, as far as `doc` knows it.
    known: String,
    user: UndoManager<()>,
    agents: Vec<Agent>,
    /// The agents that made the steps which can be undone and done again, by index.
    done: Vec<usize>,
    undone: Vec<usize>,
    /// The changes that did not come from the editor.
    came: Rc<RefCell<Vec<Hunk>>>,
    /// How many steps the user could undo that are not known here.
    before: usize,
}

/// The one part in which two texts differ.
pub fn difference(old: &str, new: &str) -> Option<Hunk> {
    if old == new {
        return None;
    }
    let both = old.bytes().zip(new.bytes());
    let mut start = both.take_while(|(a, b)| a == b).count();
    while !old.is_char_boundary(start) {
        start -= 1;
    }
    let rest = old.as_bytes()[start..].iter().rev();
    let both = rest.zip(new.as_bytes()[start..].iter().rev());
    let mut end = both.take_while(|(a, b)| a == b).count();
    while !old.is_char_boundary(old.len() - end) {
        end -= 1;
    }
    Some(Hunk {
        old: start..old.len() - end,
        new: new[start..new.len() - end].to_owned(),
    })
}

/// The parts in which two texts differ.
fn small_hunks(old: &str, new: &str) -> Vec<Hunk> {
    let edits = small_edits(old, new).into_iter();
    edits.map(|(old, new)| Hunk { old, new }).collect()
}

/// Where a place is after a change. Text that comes exactly there goes behind it, or before it with
/// `pushed`.
pub fn moved(at: usize, hunks: &[Hunk], pushed: bool) -> usize {
    let (mut added, mut removed) = (0, 0);
    for Hunk { old, new } in hunks {
        if old.start > at || (old.start == at && !(pushed && old.is_empty())) {
            break;
        }
        // What is in a part that was replaced goes to its end.
        added += new.len();
        removed += old.len().min(at - old.start);
    }
    at + added - removed
}

/// Keeps a range on its text.
pub fn moved_range(range: &Range<usize>, hunks: &[Hunk]) -> Range<usize> {
    let start = moved(range.start, hunks, true);
    start..moved(range.end, hunks, false).max(start)
}

fn steps_of(doc: &yrs::Doc, text: &TextRef, origin: &str) -> UndoManager<()> {
    let mut steps = UndoManager::with_options(Options {
        // Steps end when they are told to, not after some time.
        capture_timeout_millis: u64::MAX / 4,
        ..Options::default()
    });
    steps.expand_scope(doc, text);
    steps.include_origin(origin);
    steps
}

impl Shared {
    /// Takes over the steps that the user can undo. `steps` is how many there were in all.
    fn new(edit: &TextEdit, steps: usize) -> Self {
        let most = MAX_REPLAYED / edit.text.len().max(1);
        let mut past = edit.clone();
        past.clear_concealed();
        let mut texts = Vec::new();
        while texts.len() < most && past.history_len().0 > 0 {
            let text = past.text.clone();
            past.undo();
            if past.text == text {
                break;
            }
            texts.push(text);
        }

        let doc = yrs::Doc::new();
        let text = doc.get_or_insert_text(kod_room::TEXT);
        text.insert(&mut doc.transact_mut(), 0, &past.text);
        let mut shared = Self::over(doc, text);
        shared.before = steps.saturating_sub(texts.len());
        for text in texts.iter().rev() {
            shared.typed(text, true);
        }
        shared
    }

    /// Takes a text from a room. `None` if it can't be read.
    pub fn from_room(update: &[u8]) -> Option<Self> {
        let doc = yrs::Doc::new();
        let text = doc.get_or_insert_text(kod_room::TEXT);
        let update = kod_room::read_update(update)?;
        doc.transact_mut_with(ROOM).apply_update(update).ok()?;
        Some(Self::over(doc, text))
    }

    fn over(doc: yrs::Doc, text: TextRef) -> Self {
        let known = text.get_string(&doc.transact());
        let came = Rc::new(RefCell::new(Vec::new()));
        let sender = Rc::clone(&came);
        let shared = Self {
            user: steps_of(&doc, &text, USER),
            agents: Vec::new(),
            done: Vec::new(),
            undone: Vec::new(),
            known,
            came,
            before: 0,
            doc,
            text,
        };
        shared.text.observe("came", move |change, event| {
            if change.origin() == Some(&Origin::from(USER)) {
                return;
            }
            let mut at = 0;
            let mut hunks: Vec<Hunk> = Vec::new();
            for part in event.delta(change) {
                let (removed, new) = match part {
                    Delta::Retain(len, _) => {
                        at += *len as usize;
                        continue;
                    }
                    Delta::Deleted(len) => (*len as usize, String::new()),
                    Delta::Inserted(new, _) => (0, new.clone().to_string(change)),
                };
                match hunks.last_mut().filter(|last| last.old.end == at) {
                    Some(last) => {
                        last.old.end += removed;
                        last.new += &new;
                    }
                    None => hunks.push(Hunk {
                        old: at..at + removed,
                        new,
                    }),
                }
                at += removed;
            }
            *sender.borrow_mut() = hunks;
        });
        shared
    }

    pub fn text(&self) -> &str {
        &self.known
    }

    /// Collects the changes that the others in the room don't have.
    pub fn send_to(&self, out: &Rc<RefCell<Vec<Vec<u8>>>>) {
        let out = Rc::clone(out);
        let observed = self.doc.observe_update_v1(ROOM, move |change, event| {
            if change.origin() != Some(&Origin::from(ROOM)) {
                out.borrow_mut().push(event.update.clone());
            }
        });
        debug_assert!(observed.is_ok());
    }

    pub fn send_no_more(&self) {
        self.doc.unobserve_update_v1(ROOM).ok();
    }

    /// The text with its history.
    pub fn state(&self) -> Vec<u8> {
        let read = self.doc.transact();
        read.encode_state_as_update_v1(&StateVector::default())
    }

    /// What the text is made of.
    pub fn vector(&self) -> Vec<u8> {
        self.doc.transact().state_vector().encode_v1()
    }

    /// What somebody does not have whose text is made of `vector`.
    pub fn missing_in(&self, vector: &[u8]) -> Option<Vec<u8>> {
        let vector = StateVector::decode_v1(vector).ok()?;
        Some(self.doc.transact().encode_diff_v1(&vector))
    }

    /// Something that stays at a place in the text, also for the others.
    pub fn place(&self, at: usize) -> Option<Vec<u8>> {
        let read = self.doc.transact();
        let place = self.text.sticky_index(&read, at as u32, Assoc::After)?;
        Some(place.encode_v1())
    }

    /// Where such a place is now. `None` if it is not here, or not yet.
    pub fn at_place(&self, place: &[u8]) -> Option<usize> {
        let found = crate::online::catch(|| {
            let place = kod_room::read_place(place)?;
            place.get_offset(&self.doc.transact())
        });
        Some(self.known.floor_char_boundary(found?.index as usize))
    }

    /// Takes what the user has changed in the editor.
    fn typed(&mut self, text: &str, new_step: bool) {
        let Some(hunk) = difference(&self.known, text) else {
            return;
        };
        if new_step {
            self.user.reset();
        }
        self.change(USER, std::slice::from_ref(&hunk));
        self.known.replace_range(hunk.old, &hunk.new);
    }

    /// Turns the text into another one, as if the user had typed that.
    pub fn type_all(&mut self, text: &str) {
        self.user.reset();
        self.change(USER, &small_hunks(&self.known, text));
        self.user.reset();
        text.clone_into(&mut self.known);
    }

    fn change(&mut self, origin: &str, hunks: &[Hunk]) {
        let mut change = self.doc.transact_mut_with(origin);
        for Hunk { old, new } in hunks.iter().rev() {
            if !old.is_empty() {
                let (at, len) = (old.start as u32, old.len() as u32);
                self.text.remove_range(&mut change, at, len);
            }
            if !new.is_empty() {
                self.text.insert(&mut change, old.start as u32, new);
            }
        }
    }

    /// What has changed since the editor was told.
    fn take(&mut self) -> Vec<Hunk> {
        let hunks = std::mem::take(&mut *self.came.borrow_mut());
        for hunk in hunks.iter().rev() {
            self.known.replace_range(hunk.old.clone(), &hunk.new);
        }
        debug_assert_eq!(self.known, self.text.get_string(&self.doc.transact()));
        hunks
    }

    fn agent(&mut self, name: &str) -> usize {
        let known = self.agents.iter().position(|agent| agent.name == name);
        known.unwrap_or_else(|| {
            let origin = format!("{AGENT}{name}");
            self.agents.push(Agent {
                name: name.to_owned(),
                steps: steps_of(&self.doc, &self.text, &origin),
            });
            self.agents.len() - 1
        })
    }

    /// Undoes the last step of an agent, or of any without a name, or does it again.
    fn step_agent(&mut self, name: Option<&str>, back: bool) -> bool {
        let agents = &mut self.agents;
        let (from, to) = match back {
            true => (&mut self.done, &mut self.undone),
            false => (&mut self.undone, &mut self.done),
        };
        let wanted = |agent: &usize| name.is_none_or(|name| agents[*agent].name == name);
        let Some(at) = from.iter().rposition(wanted) else {
            return false;
        };
        let agent = from.remove(at);
        let steps = &mut agents[agent].steps;
        let stepped = match back {
            true => steps.undo_blocking(),
            false => steps.redo_blocking(),
        };
        steps.reset();
        if stepped {
            to.push(agent);
        }
        stepped
    }
}

impl Doc {
    /// How many steps the user can undo, with those that are forgotten, if agents have steps too.
    pub fn shared_steps(&self) -> Option<usize> {
        let shared = self.shared.as_ref()?;
        Some(shared.before + shared.user.undo_stack().len())
    }

    /// Tells the shared text what the user has done.
    pub fn share(&mut self, new_step: bool) {
        if let Some(shared) = &mut self.shared {
            shared.typed(&self.edit.text, new_step);
        }
    }

    /// The text as others can change it, as it is now.
    pub fn shared_now(&mut self) -> &Shared {
        let steps = self.undo_steps();
        let edit = &self.edit;
        let shared = self
            .shared
            .get_or_insert_with(|| Box::new(Shared::new(edit, steps)));
        shared.typed(&self.edit.text, true);
        shared
    }

    /// Takes a change of somebody in the room. `false` if it can't be read.
    pub fn receive(&mut self, update: &[u8]) -> bool {
        let Some(shared) = &mut self.shared else {
            return false;
        };
        let Some(update) = kod_room::read_update(update) else {
            return false;
        };
        shared.typed(&self.edit.text, true);
        let applied = shared.doc.transact_mut_with(ROOM).apply_update(update);
        self.take_shared();
        applied.is_ok()
    }

    /// Goes on with another text and history. The user can't undo what was before.
    pub fn replace_shared(&mut self, shared: Shared) {
        let hunks = small_hunks(&self.edit.text, &shared.known);
        self.shared = Some(Box::new(shared));
        self.show_shared(hunks);
    }

    /// Makes changes for an agent, as one step. They must not overlap, and be in order.
    pub fn apply_for_agent(&mut self, name: &str, edits: Vec<(Range<usize>, String)>) -> Vec<Hunk> {
        self.shared_now();
        let Some(shared) = &mut self.shared else {
            return Vec::new();
        };
        let edits = edits.into_iter().map(|(old, new)| Hunk { old, new });
        let edits: Vec<_> = edits
            .filter(|edit| self.edit.text[edit.old.clone()] != edit.new)
            .collect();
        if edits.is_empty() {
            return edits;
        }
        let agent = shared.agent(name);
        shared.agents[agent].steps.reset();
        shared.change(&format!("{AGENT}{name}"), &edits);
        shared.undone.retain(|other| *other != agent);
        shared.done.push(agent);
        self.take_shared()
    }

    /// Whether an agent has made changes here that can be undone, or done again.
    pub fn can_step_agent(&self, back: bool) -> bool {
        let shared = self.shared.as_ref();
        shared.is_some_and(|shared| match back {
            true => !shared.done.is_empty(),
            false => !shared.undone.is_empty(),
        })
    }

    /// Undoes the last change of an agent, or of any without a name, or makes it again.
    pub fn step_agent(&mut self, name: Option<&str>, back: bool) -> Vec<Hunk> {
        let Some(shared) = &mut self.shared else {
            return Vec::new();
        };
        shared.typed(&self.edit.text, true);
        match shared.step_agent(name, back) {
            true => self.take_shared(),
            false => Vec::new(),
        }
    }

    /// Undoes the last step of the user, or does it again. [`Self::changed`] has to run after it.
    pub fn undo_own(&mut self, back: bool) {
        let Some(shared) = &mut self.shared else {
            return match back {
                true => self.edit.undo(),
                false => self.edit.redo(),
            };
        };
        if self.edit.preedit().is_some() {
            return self.edit.cancel_composition();
        }
        shared.typed(&self.edit.text, true);
        match back {
            true => shared.user.undo_blocking(),
            false => shared.user.redo_blocking(),
        };
        // What is typed next is a new step.
        shared.user.reset();
        let hunks = self.take_shared();
        if let Some(last) = hunks.last() {
            let caret = moved(last.old.start, &hunks[..hunks.len() - 1], false) + last.new.len();
            self.edit.clear_extra_carets();
            self.edit.set_caret(caret);
        }
    }

    /// Gives the editor what others have changed, and keeps everything on its text.
    fn take_shared(&mut self) -> Vec<Hunk> {
        let Some(shared) = &mut self.shared else {
            return Vec::new();
        };
        let hunks = shared.take();
        self.show_shared(hunks)
    }

    fn show_shared(&mut self, hunks: Vec<Hunk>) -> Vec<Hunk> {
        let Some(shared) = self.shared.as_mut().filter(|_| !hunks.is_empty()) else {
            return hunks;
        };
        // What the user types next is not a part of the step before this.
        shared.user.reset();
        let text = shared.known.clone();
        self.show_long_lines();
        let carets = self.edit.carets().into_iter().map(|caret| {
            let (start, end) = (caret.anchor.min(caret.focus), caret.anchor.max(caret.focus));
            if start == end {
                let at = moved(start, &hunks, false);
                return Caret::selection(at, at);
            }
            let range = moved_range(&(start..end), &hunks);
            match caret.anchor < caret.focus {
                true => Caret::selection(range.start, range.end),
                false => Caret::selection(range.end, range.start),
            }
        });
        let carets: Vec<_> = carets.collect();
        self.edit.amend_text(text);
        let is_same = |(a, b): (Caret, &Caret)| (a.anchor, a.focus) == (b.anchor, b.focus);
        if !self.edit.carets().into_iter().zip(&carets).all(is_same)
            && let Some((first, others)) = carets.split_first()
        {
            self.edit.set_carets(*first, others.iter().copied());
        }
        self.others_changed(&hunks);
        hunks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hunk(old: Range<usize>, new: &str) -> Hunk {
        let new = new.into();
        Hunk { old, new }
    }

    #[test]
    fn places_follow_changes() {
        let hunks = [hunk(2..2, "xx"), hunk(5..8, "y")];
        let of = |at| moved(at, &hunks, false);
        assert_eq!([0, 2, 3, 5, 6, 8, 9].map(of), [0, 2, 5, 7, 8, 8, 9]);
        assert_eq!(moved(2, &hunks, true), 4);
        assert_eq!(moved_range(&(2..5), &hunks), 4..7);
        assert_eq!(moved_range(&(6..7), &hunks), 8..8);
    }

    #[test]
    fn finds_what_differs() {
        assert_eq!(difference("a", "a"), None);
        assert_eq!(difference("aa", "aaa"), Some(hunk(2..2, "a")));
        assert_eq!(difference("xğy", "xşy"), Some(hunk(1..3, "ş")));
        assert_eq!(difference("abc", ""), Some(hunk(0..3, "")));
    }
}
