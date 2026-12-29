//! Checks changes before the CRDT reads them. It trusts what it gets: a few damaged bytes can make
//! it stop the program, or ask for a lot of memory.

use yrs::updates::decoder::Decode;
use yrs::{StickyIndex, Update};

use crate::TEXT;

const DELETED: u8 = 1;
const STRING: u8 = 4;
const GONE: u8 = 0;
const SKIPPED: u8 = 10;
const HAS_ORIGIN: u8 = 0x80;
const HAS_RIGHT_ORIGIN: u8 = 0x40;
const MAX_CLIENT: u64 = 1 << 53;
/// Far more than a text can have, and far from where numbers overflow.
const MAX_CLOCK: u64 = 1 << 30;

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (&first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(first)
    }

    fn number(&mut self, limit: u64) -> Option<u64> {
        let mut number = 0;
        for shift in (0..63).step_by(7) {
            let byte = self.byte()?;
            number |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return (number < limit).then_some(number);
            }
        }
        None
    }

    fn string(&mut self) -> Option<&str> {
        let len = self.number(MAX_CLOCK)? as usize;
        let (text, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        std::str::from_utf8(text).ok()
    }

    fn id(&mut self) -> Option<()> {
        self.number(MAX_CLIENT)?;
        self.number(MAX_CLOCK).map(drop)
    }

    /// How long the next part of the text is, as the CRDT counts.
    fn block(&mut self) -> Option<u64> {
        let info = self.byte()?;
        if info == GONE || info == SKIPPED {
            return self.number(MAX_CLOCK);
        }
        for origin in [HAS_ORIGIN, HAS_RIGHT_ORIGIN] {
            if info & origin != 0 {
                self.id()?;
            }
        }
        if info & (HAS_ORIGIN | HAS_RIGHT_ORIGIN) == 0 {
            // The name of the text that it is in.
            let is_named = self.number(2)? == 1;
            if !is_named || self.string()? != TEXT {
                return None;
            }
        }
        match info & !(HAS_ORIGIN | HAS_RIGHT_ORIGIN) {
            DELETED => self.number(MAX_CLOCK),
            STRING => Some(self.string()?.encode_utf16().count() as u64),
            // Nothing else belongs in a plain text.
            _ => None,
        }
    }

    fn update(&mut self) -> Option<()> {
        for _ in 0..self.number(MAX_CLOCK)? {
            let blocks = self.number(MAX_CLOCK)?;
            // Each takes at least two bytes, and memory for all of them is taken at once.
            if blocks > self.0.len() as u64 {
                return None;
            }
            self.number(MAX_CLIENT)?;
            let mut clock = self.number(MAX_CLOCK)?;
            for _ in 0..blocks {
                clock += self.block().filter(|len| *len > 0)?;
                if clock >= MAX_CLOCK {
                    return None;
                }
            }
        }
        // What was deleted.
        for _ in 0..self.number(MAX_CLOCK)? {
            self.number(MAX_CLIENT)?;
            for _ in 0..self.number(MAX_CLOCK)? {
                let start = self.number(MAX_CLOCK)?;
                if start + self.number(MAX_CLOCK)? >= MAX_CLOCK {
                    return None;
                }
            }
        }
        self.0.is_empty().then_some(())
    }
}

/// Reads a place in a text. `None` if it is not one.
pub fn read_place(place: &[u8]) -> Option<StickyIndex> {
    let mut reader = Reader(place);
    match reader.number(3)? {
        0 => reader.id()?,
        1 if reader.string()? == TEXT => {}
        _ => return None,
    }
    // Which side of it.
    (reader.0.len() == 1).then_some(())?;
    StickyIndex::decode_v1(place).ok()
}

/// Reads a change of a text. `None` if it is not one.
pub fn read_update(update: &[u8]) -> Option<Update> {
    let mut start = Reader(update);
    // The same for the people who wrote something.
    if start.number(MAX_CLOCK)? > update.len() as u64 {
        return None;
    }
    Reader(update).update()?;
    Update::decode_v1(update).ok()
}

#[cfg(test)]
mod tests {
    use yrs::updates::encoder::Encode;
    use yrs::{Assoc, Doc, GetString, IndexedSequence, ReadTxn, StateVector, Text, Transact};

    use super::*;

    #[test]
    fn takes_all_that_a_text_can_have() {
        let docs = [Doc::new(), Doc::new()];
        let texts = docs.each_ref().map(|doc| doc.get_or_insert_text(TEXT));
        let mut seed = 7_u64;
        let mut next = |most: u32| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(11);
            (seed >> 33) as u32 % most.max(1)
        };
        for round in 0..600 {
            let at = next(2) as usize;
            let (doc, text) = (&docs[at], &texts[at]);
            let mut change = doc.transact_mut();
            let now = text.get_string(&change);
            let start = now.floor_char_boundary(next(now.len() as u32 + 1) as usize);
            let end = now
                .floor_char_boundary((start + 4).min(now.len()))
                .max(start);
            if next(3) == 0 {
                text.remove_range(&mut change, start as u32, (end - start) as u32);
            } else {
                text.insert(
                    &mut change,
                    start as u32,
                    ["a", "ğ\n", "🦀x"][next(3) as usize],
                );
            }
            drop(change);
            if round % 5 == 0 {
                for (from, to) in [(0, 1), (1, 0)] {
                    let known = docs[to].transact().state_vector().encode_v1();
                    let known = StateVector::decode_v1(&known).unwrap();
                    let update = docs[from].transact().encode_diff_v1(&known);
                    let update = read_update(&update).expect("a good change");
                    docs[to].transact_mut().apply_update(update).unwrap();
                }
                let [one, two] = [0, 1].map(|at| texts[at].get_string(&docs[at].transact()));
                assert_eq!(one, two);
            }
        }
    }

    #[test]
    fn reads_places() {
        let doc = Doc::new();
        let text = doc.get_or_insert_text(TEXT);
        for len in 0..4 {
            for at in 0..=len {
                let read = doc.transact();
                let place = text.sticky_index(&read, at, Assoc::After).unwrap();
                let found = read_place(&place.encode_v1()).expect("a good place");
                assert_eq!(found.get_offset(&read).unwrap().index, at);
            }
            text.insert(&mut doc.transact_mut(), 0, "a");
        }
        for bad in [
            &[][..],
            &[0, 1],
            &[2, 1, 1, 0],
            &[1, 1, b'x', 0],
            &[0xff; 12],
        ] {
            assert!(read_place(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn refuses_what_is_not_text() {
        let doc = Doc::new();
        let other = doc.get_or_insert_text("other");
        other.insert(&mut doc.transact_mut(), 0, "a");
        let update = doc.transact().encode_diff_v1(&StateVector::default());
        assert!(read_update(&update).is_none());
        for bad in [
            &[][..],
            &[0xff; 20],
            &[1, 0xff, 0xff, 0xff, 0x7f, 1, 0],
            &[0, 0, 0],
        ] {
            assert!(read_update(bad).is_none(), "{bad:?}");
        }
        assert!(read_update(&[0, 0]).is_some());
    }
}
