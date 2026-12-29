//! The names of a project, each one kept once and replaced by a number everywhere else.

use c_parser::Saved;
use std::ops::Range;
use std::thread;

use crate::project::NO_CRASH;

/// The number of a name in [`Names`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NameId(u32);

impl NameId {
    pub(crate) fn new(index: usize) -> Self {
        Self(index as u32)
    }

    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

/// A big project has millions of names, so they are all in one text, without anything around them.
#[derive(Debug, Default)]
pub(crate) struct Names {
    text: String,
    /// Where each name ends in the text.
    ends: Vec<u32>,
    /// A hash table. Its length is a power of two.
    table: Vec<Slot>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    /// The number of a name plus one, or 0 when it is empty.
    number: u32,
    /// The hash of this name: most of the time, it is enough to tell that a name is another one,
    /// without reading its text.
    hash: u32,
}

impl Names {
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    /// Those that were added after this number of names.
    pub fn from(&self, count: usize) -> impl Iterator<Item = NameId> + use<> {
        (count as u32..self.ends.len() as u32).map(NameId)
    }

    pub fn text(&self, name: NameId) -> &str {
        &self.text[self.place(name)]
    }

    fn place(&self, name: NameId) -> Range<usize> {
        let at = name.0 as usize;
        let start = at.checked_sub(1).map_or(0, |before| self.ends[before]);
        start as usize..self.ends[at] as usize
    }

    /// All of them, in the order of their numbers.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        (0..self.ends.len() as u32).map(|at| self.text(NameId(at)))
    }

    pub fn find(&self, name: &str) -> Option<NameId> {
        if self.table.is_empty() {
            return None;
        }
        self.table[self.slot(name, hash(name))].name()
    }

    pub fn add(&mut self, name: &str) -> NameId {
        self.make_room(1);
        self.add_hashed(name, hash(name))
    }

    /// Adds all those of a file. Gives their new numbers, in order.
    ///
    /// The table and the text of a big project are far too big for the cache of the processor, so
    /// a name takes most of its time to wait for the memory. Each simple loop here asks for all
    /// the names at once, which the processor does in parallel.
    pub fn join(&mut self, other: &Self) -> Vec<NameId> {
        // A file without any name, maybe before the table has any room.
        if other.len() == 0 {
            return Vec::new();
        }
        self.make_room(other.len());
        let mut hashes = vec![0; other.len()];
        for slot in &other.table {
            if let Some(NameId(at)) = slot.name() {
                hashes[at as usize] = slot.hash;
            }
        }
        let mask = self.table.len() - 1;
        let first = hashes.iter().map(|&hash| {
            let slot = self.table[hash as usize & mask];
            slot.name().filter(|_| slot.hash == hash)
        });
        let first: Vec<_> = first.collect();
        let places = first
            .iter()
            .map(|known| known.map(|known| self.place(known)));
        let places: Vec<_> = places.collect();
        let all = other.iter().zip(hashes).zip(first.into_iter().zip(places));
        all.map(|((name, hash), known)| match known {
            (Some(known), Some(place)) if self.text[place.clone()] == *name => known,
            _ => self.add_hashed(name, hash),
        })
        .collect()
    }

    /// There must be room for it.
    fn add_hashed(&mut self, name: &str, hash: u32) -> NameId {
        let slot = self.slot(name, hash);
        if let Some(known) = self.table[slot].name() {
            return known;
        }
        self.text += name;
        self.ends.push(self.text.len() as u32);
        let number = self.ends.len() as u32;
        self.table[slot] = Slot { number, hash };
        NameId(number - 1)
    }

    /// The place of a name in the table, or the empty one where it can be added.
    fn slot(&self, name: &str, hash: u32) -> usize {
        let mask = self.table.len() - 1;
        let mut at = hash as usize & mask;
        loop {
            let slot = self.table[at];
            match slot.name() {
                Some(known) if slot.hash != hash || self.text(known) != name => {
                    at = (at + 1) & mask
                }
                _ => return at,
            }
        }
    }

    /// Gives back the memory that was only there to add names quickly.
    pub fn shrink(&mut self) {
        self.text.shrink_to_fit();
        self.ends.shrink_to_fit();
    }

    /// The length of the table for some names. A quarter of it stays empty, so that a name is found quickly.
    fn size_for(count: usize) -> usize {
        (count.div_ceil(3) * 4).next_power_of_two().max(64)
    }

    /// Makes the table bigger if needed.
    fn make_room(&mut self, count: usize) {
        let size = Self::size_for(self.ends.len() + count);
        if self.table.len() >= size {
            return;
        }
        let old = std::mem::replace(&mut self.table, vec![Slot::default(); size]);
        for slot in old {
            if slot.number != 0 {
                let mut at = slot.hash as usize & (size - 1);
                while self.table[at].number != 0 {
                    at = (at + 1) & (size - 1);
                }
                self.table[at] = slot;
            }
        }
    }
}

impl Slot {
    fn name(self) -> Option<NameId> {
        self.number.checked_sub(1).map(NameId)
    }
}

/// Each half of the product of two numbers depends on all their bits.
fn hash(name: &str) -> u32 {
    let mut hash = name.len() as u64;
    for part in name.as_bytes().chunks(8) {
        let mut word = [0; 8];
        word[..part.len()].copy_from_slice(part);
        let word = u64::from_le_bytes(word) ^ hash ^ 0x9e37_79b9_7f4a_7c15;
        let product = u128::from(word) * 0xa076_1d64_78bd_642f;
        hash = product as u64 ^ (product >> 64) as u64;
    }
    hash as u32
}

impl Saved for NameId {
    fn save(&self, out: &mut Vec<u8>) {
        self.0.save(out);
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        u32::load(from).map(Self)
    }
}

/// The text, then the length of each name.
impl Saved for Names {
    fn save(&self, out: &mut Vec<u8>) {
        self.text.save(out);
        self.len().save(out);
        let mut start = 0;
        for &end in &self.ends {
            (end - start).save(out);
            start = end;
        }
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        let text = String::load(from)?;
        let count = usize::load(from)?;
        if count > from.len() {
            return None;
        }
        let mut ends = Vec::with_capacity(count);
        let mut end = 0;
        for _ in 0..count {
            end += u32::load(from)? as usize;
            ends.push(u32::try_from(end).ok()?);
        }
        // Each name has to start and to end between two letters.
        let is_right = |&end: &u32| text.is_char_boundary(end as usize);
        if end != text.len() || !ends.iter().all(is_right) {
            return None;
        }
        let mut names = Self {
            text,
            ends,
            table: Vec::new(),
        };
        names.fill();
        Some(names)
    }
}

impl Names {
    /// Makes the table from the names, which are all different. Several threads share it: each one has a part of the table.
    fn fill(&mut self) {
        let count = self.ends.len();
        let size = Self::size_for(count);
        let mask = size - 1;
        let threads = thread::available_parallelism().map_or(1, |count| count.get());
        let share = count.div_ceil(threads).max(1);
        let names = &*self;
        let hashes = |numbers: Range<usize>| {
            let texts = numbers.map(|at| names.text(NameId::new(at)));
            texts.map(hash).collect::<Vec<u32>>()
        };
        let hashes: Vec<u32> = thread::scope(|scope| {
            let parts = (0..count)
                .step_by(share)
                .map(|start| scope.spawn(move || hashes(start..count.min(start + share))));
            let parts: Vec<_> = parts.collect();
            let parts = parts.into_iter().map(|part| part.join());
            parts.flat_map(|part| part.expect(NO_CRASH)).collect()
        });
        let mut table = vec![Slot::default(); size];
        let part = size.div_ceil(threads);
        let hashes = &hashes;
        // The names whose place is after the end of their part.
        let left: Vec<Slot> = thread::scope(|scope| {
            let parts = table.chunks_mut(part).enumerate().map(|(number, table)| {
                scope.spawn(move || {
                    let start = number * part;
                    let mut left = Vec::new();
                    for (&hash, number) in hashes.iter().zip(1..) {
                        let slot = Slot { number, hash };
                        let Some(at) = (hash as usize & mask).checked_sub(start) else {
                            continue;
                        };
                        let Some(places) = table.get_mut(at..).filter(|places| !places.is_empty())
                        else {
                            continue;
                        };
                        match places.iter_mut().find(|place| place.number == 0) {
                            Some(place) => *place = slot,
                            None => left.push(slot),
                        }
                    }
                    left
                })
            });
            let parts: Vec<_> = parts.collect();
            let parts = parts.into_iter().map(|part| part.join());
            parts.flat_map(|part| part.expect(NO_CRASH)).collect()
        });
        for slot in left {
            let mut at = slot.hash as usize & mask;
            while table[at].number != 0 {
                at = (at + 1) & mask;
            }
            table[at] = slot;
        }
        self.table = table;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_name_same_number() {
        let mut names = Names::default();
        let ids: Vec<_> = (0..1000).map(|n| names.add(&format!("name_{n}"))).collect();
        assert_eq!(names.len(), 1000);
        for (n, &id) in ids.iter().enumerate() {
            let name = format!("name_{n}");
            assert_eq!(names.text(id), name);
            assert_eq!(names.add(&name), id);
            assert_eq!(names.find(&name), Some(id));
        }
        assert_eq!(names.find("other"), None);
        assert_eq!(Names::default().find("other"), None);
    }

    #[test]
    fn saved_and_read() {
        for count in [0, 1, 47, 48, 49, 5000] {
            let mut names = Names::default();
            let ids = (0..count).map(|n| names.add(&format!("é_{n}")));
            let ids: Vec<_> = ids.collect();
            let mut bytes = Vec::new();
            names.save(&mut bytes);
            let mut read = Names::load(&mut &bytes[..]).unwrap();
            for (n, &id) in ids.iter().enumerate() {
                assert_eq!(read.find(&format!("é_{n}")), Some(id));
            }
            assert_eq!(read.find("other"), None);
            assert_eq!(read.add("other").index(), count);
            // A name that ends inside a letter.
            if let Some(last) = bytes.last_mut().filter(|_| count > 0) {
                *last -= 1;
                assert!(Names::load(&mut &bytes[..]).is_none());
            }
        }
    }

    #[test]
    fn join_gives_the_same_as_add() {
        let mut joined = Names::default();
        let mut added = Names::default();
        for file in 0..50 {
            let mut own = Names::default();
            for n in 0..file {
                own.add(&format!("name_{}", n * file % 97));
            }
            let ids: Vec<_> = own.iter().map(|name| added.add(name)).collect();
            assert_eq!(joined.join(&own), ids);
        }
        assert!(joined.iter().eq(added.iter()));
        assert_eq!(joined.join(&Names::default()), []);
    }
}
