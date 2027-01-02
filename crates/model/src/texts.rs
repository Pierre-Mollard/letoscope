//! Texts that are kept once each: the same name or condition is used in thousands of places.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::Arc;

/// The number of a text, from 1: an `Option` of it then takes no more room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextId(NonZeroU32);

impl TextId {
    pub fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

#[derive(Debug, Default)]
pub struct Texts {
    list: Vec<Arc<str>>,
    numbers: HashMap<Arc<str>, TextId>,
}

impl Texts {
    pub fn add(&mut self, text: &str) -> TextId {
        match self.numbers.get(text) {
            Some(known) => *known,
            None => self.insert(text.into()),
        }
    }

    fn insert(&mut self, text: Arc<str>) -> TextId {
        let next = u32::try_from(self.list.len() + 1).ok();
        let id = TextId(
            next.and_then(NonZeroU32::new)
                .expect("fewer texts than 4 billion"),
        );
        self.list.push(text.clone());
        self.numbers.insert(text, id);
        id
    }

    pub fn get(&self, id: TextId) -> &str {
        &self.list[id.index()]
    }

    /// Adds all the texts of another list, and gives their numbers here.
    pub fn join(&mut self, others: &Self) -> Vec<TextId> {
        let ids = others.list.iter().map(|text| match self.numbers.get(text) {
            Some(known) => *known,
            None => self.insert(text.clone()),
        });
        ids.collect()
    }
}
