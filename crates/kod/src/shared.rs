//! The text of a file that not only the user changes. Everybody who does has steps of their own to
//! undo, which a CRDT keeps apart. The editor's own steps can't do that, so they are not used then.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use rune::{Caret, TextEdit};
use yrs::types::Delta;
use yrs::undo::{Options, UndoManager};
use yrs::{GetString, Observable, Origin, Text, TextRef, Transact};

use crate::app::Doc;

const USER: &str = "user";
/// The names of agents get this in front, so that none can be the user.
const AGENT: &str = "agent ";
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
        let text = doc.get_or_insert_text("text");
        text.insert(&mut doc.transact_mut(), 0, &past.text);
        let came = Rc::new(RefCell::new(Vec::new()));
        let sender = Rc::clone(&came);
        let mut shared = Self {
            user: steps_of(&doc, &text, USER),
            agents: Vec::new(),
            done: Vec::new(),
            undone: Vec::new(),
            known: past.text.clone(),
            came,
            before: steps.saturating_sub(texts.len()),
            doc,
            text,
        };
        for text in texts.iter().rev() {
            shared.typed(text, true);
        }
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

    /// Makes changes for an agent, as one step. They must not overlap, and be in order.
    pub fn apply_for_agent(&mut self, name: &str, edits: Vec<(Range<usize>, String)>) -> Vec<Hunk> {
        let steps = self.undo_steps();
        let edit = &self.edit;
        let shared = self
            .shared
            .get_or_insert_with(|| Box::new(Shared::new(edit, steps)));
        shared.typed(&self.edit.text, true);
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
        if hunks.is_empty() {
            return hunks;
        }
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
