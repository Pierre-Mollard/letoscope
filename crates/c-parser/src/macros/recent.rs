//! The last files whose macros took a long time to replace.
//!
//! An editor asks several things about the same text: the names, the local ones, the types, the mistakes. Each one reads the file, and
//! replacing the macros is most of the time when there are deep ones.

use std::sync::{Mutex, MutexGuard};

use super::replace::{Replaced, Wrong};
use crate::Saved;
use crate::hash::HashSet;
use crate::uses::UseKind;

/// Below this number of tokens, replacing them again is faster than anything else.
const LONG: usize = 5_000;
/// The text of the editor, the one of the last commit and the one without the line being written, each one for the types too.
const MOST: usize = 8;

/// Everything that the result depends on, besides the macros of the project.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Asked {
    pub path: String,
    pub text: Vec<u8>,
    pub uses: Vec<(usize, UseKind, bool)>,
    pub opens_stored: bool,
    pub wrong: Wrong,
}

#[derive(Clone, Debug)]
pub(super) struct Answer {
    pub replaced: Option<Replaced>,
    /// The offsets of the macros that become too long.
    pub too_long: HashSet<usize>,
}

/// The last one that was asked is first. It is only right as long as the macros of the project are the same.
#[derive(Debug, Default)]
pub(super) struct Recent(Mutex<Vec<(Asked, Answer)>>);

impl Recent {
    fn list(&self) -> MutexGuard<'_, Vec<(Asked, Answer)>> {
        self.0.lock().expect("no thread crashed with the lock")
    }

    pub fn find(&self, asked: &Asked) -> Option<Answer> {
        let mut list = self.list();
        let at = list.iter().position(|(known, _)| known == asked)?;
        list[..=at].rotate_right(1);
        Some(list[0].1.clone())
    }

    /// `length` is the number of tokens that were read to find it.
    pub fn keep(&self, length: usize, asked: Asked, answer: &Answer) {
        if length < LONG {
            return;
        }
        let mut list = self.list();
        if !list.iter().any(|(known, _)| *known == asked) {
            list.insert(0, (asked, answer.clone()));
            list.truncate(MOST);
        }
    }

    /// The macros of the project have changed.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// It is found again when somebody needs it.
impl Saved for Recent {
    fn save(&self, _: &mut Vec<u8>) {}

    fn load(_: &mut &[u8]) -> Option<Self> {
        Some(Self::default())
    }
}
