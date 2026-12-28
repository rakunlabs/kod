//! Where the pages of tabs are scrolled to. The window forgets that when another tab is shown.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::{ScrollPos, Tx};

use crate::app::DocId;

type Places = HashMap<DocId, HashMap<String, [f32; 2]>>;

#[derive(Default)]
pub struct Scrolls(Rc<RefCell<Places>>);

impl Scrolls {
    /// For the `chain_scroll_offset` of what scrolls. `key` has to lead to it.
    pub fn keep(&self, id: DocId, key: impl Into<String>) -> impl Fn(ScrollPos) + 'static {
        let (places, key) = (Rc::clone(&self.0), key.into());
        move |at| {
            let mut places = places.borrow_mut();
            let own = places.entry(id).or_default();
            match own.get_mut(&key) {
                Some(place) => *place = at.offset,
                None => drop(own.insert(key.clone(), at.offset)),
            }
        }
    }

    /// Scrolls a tab that is shown again to where it was.
    pub fn restore(&self, id: DocId, tx: &mut Tx) {
        if let Some(own) = self.0.borrow().get(&id) {
            for (key, &[x, y]) in own {
                tx.scroll_to_instant(key.clone(), x, y);
            }
        }
    }

    /// Forgets the places in a tab whose key starts with `start`.
    pub fn forget(&self, id: DocId, start: &str) {
        if let Some(own) = self.0.borrow_mut().get_mut(&id) {
            own.retain(|key, _| !key.starts_with(start));
        }
    }

    pub fn closed(&self, id: DocId) {
        self.0.borrow_mut().remove(&id);
    }

    #[cfg(test)]
    pub fn at(&self, id: DocId, start: &str) -> Option<f32> {
        let places = self.0.borrow();
        let mut own = places.get(&id)?.iter();
        own.find(|(key, _)| key.starts_with(start))
            .map(|(_, at)| at[1])
    }
}
