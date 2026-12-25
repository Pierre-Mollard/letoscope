//! The names of a project, each one kept once and replaced by a number everywhere else.

/// The number of a name in [`Names`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NameId(u32);

impl NameId {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

/// A big project has millions of names, so they are all in one text, without anything around them.
#[derive(Debug, Default)]
pub(crate) struct Names {
    text: String,
    /// Where each name ends in the text.
    ends: Vec<usize>,
    /// A hash table: the number of a name plus one, or 0. Its length is a power of two.
    table: Vec<u32>,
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
        let at = name.0 as usize;
        let start = at.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.text[start..self.ends[at]]
    }

    /// All of them, in the order of their numbers.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        (0..self.ends.len() as u32).map(|at| self.text(NameId(at)))
    }

    pub fn find(&self, name: &str) -> Option<NameId> {
        if self.table.is_empty() {
            return None;
        }
        let slot = self.slot(name);
        self.table[slot].checked_sub(1).map(NameId)
    }

    pub fn add(&mut self, name: &str) -> NameId {
        // Half of the table stays empty, so that a name is found quickly.
        if self.table.len() < 2 * (self.ends.len() + 1) {
            self.grow();
        }
        let slot = self.slot(name);
        if let Some(known) = self.table[slot].checked_sub(1) {
            return NameId(known);
        }
        self.text += name;
        self.ends.push(self.text.len());
        self.table[slot] = self.ends.len() as u32;
        NameId(self.ends.len() as u32 - 1)
    }

    /// The place of a name in the table, or the empty one where it can be added.
    fn slot(&self, name: &str) -> usize {
        let mask = self.table.len() - 1;
        let mut slot = hash(name) as usize & mask;
        loop {
            match self.table[slot].checked_sub(1) {
                Some(known) if self.text(NameId(known)) != name => slot = (slot + 1) & mask,
                _ => return slot,
            }
        }
    }

    fn grow(&mut self) {
        self.table = vec![0; (2 * self.table.len()).max(64)];
        for at in 0..self.ends.len() as u32 {
            let slot = self.slot(self.text(NameId(at)));
            self.table[slot] = at + 1;
        }
    }
}

/// Each half of the product of two numbers depends on all their bits.
fn hash(name: &str) -> u64 {
    let mut hash = name.len() as u64;
    for part in name.as_bytes().chunks(8) {
        let mut word = [0; 8];
        word[..part.len()].copy_from_slice(part);
        let word = u64::from_le_bytes(word) ^ hash ^ 0x9e37_79b9_7f4a_7c15;
        let product = u128::from(word) * 0xa076_1d64_78bd_642f;
        hash = product as u64 ^ (product >> 64) as u64;
    }
    hash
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
}
