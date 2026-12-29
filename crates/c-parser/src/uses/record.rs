//! Which declaration each local name refers to. The walker always knows the local names, to leave them out of the uses.
//! It only records them here when they are asked.

use std::borrow::Cow;

use super::state::SetId;
use crate::cursor::{Around, Expected};
use crate::hash::{HashMap, HashSet};

/// The local names of a text, and the declarations of each one. All the offsets are those of this text.
#[derive(Debug, Default)]
pub(crate) struct LocalNames {
    /// Where each one is written, its declarations included, and the number of its set. In no order.
    pub names: Vec<(usize, SetId)>,
    /// The offsets of declarations: a name has several of them when each side of an `#if` declares it.
    pub sets: Vec<Vec<usize>>,
    /// Where a function declares a name that isn't local: `extern int a;`.
    pub global: Vec<usize>,
    /// What is known at the invented name, when the text has it: see [`Cursor`](crate::Cursor).
    pub cursor: Option<AtCursor>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AtCursor {
    pub around: Around,
    pub expected: Expected,
    /// The names that can be used there, the last one first, and whether each one is a type.
    pub names: Vec<(Box<str>, SetId, bool)>,
}

/// The number of a group of declarations, and the name of a label in it.
type LabelName<'a> = (Option<usize>, Cow<'a, [u8]>);

/// A place where a label is written: its offset, and whether the statement follows.
type Label = (usize, bool);

/// Does nothing when the local names are not asked.
#[derive(Default)]
pub(super) struct Recorder<'a> {
    is_on: bool,
    found: LocalNames,
    /// `a` in `int f(a) int a; { }`: the second one says more.
    without_type: HashSet<usize>,
    labels: HashMap<LabelName<'a>, Vec<Label>>,
}

impl<'a> Recorder<'a> {
    pub fn new(is_on: bool) -> Self {
        let mut recorder = Self {
            is_on,
            ..Self::default()
        };
        // The set 0 is for what has no declaration here.
        recorder.found.sets.push(Vec::new());
        recorder
    }

    pub fn is_on(&self) -> bool {
        self.is_on
    }

    pub fn cursor(&mut self, found: AtCursor) {
        self.found.cursor = Some(found);
    }

    /// A name is declared. Gives the number of its set of declarations.
    pub fn declare(&mut self, start: usize) -> SetId {
        if !self.is_on {
            return 0;
        }
        let set = self.found.sets.len() as SetId;
        self.found.sets.push(vec![start]);
        self.found.names.push((start, set));
        set
    }

    /// A name that has no type is declared, in `int f(a)`.
    pub fn declare_without_type(&mut self, start: usize) {
        if self.is_on {
            self.without_type.insert(start);
        }
    }

    /// `extern int a;` or `int f(void);`, inside a function.
    pub fn declare_global(&mut self, start: usize) {
        if self.is_on {
            self.found.global.push(start);
        }
    }

    /// A local name is used.
    pub fn refer(&mut self, start: usize, set: SetId) {
        if self.is_on {
            self.found.names.push((start, set));
        }
    }

    /// A name has the declarations of both sets.
    pub fn join(&mut self, one: SetId, other: SetId) -> SetId {
        if one == other {
            return one;
        }
        let sets = &mut self.found.sets;
        let (first, second) = (&sets[one as usize], &sets[other as usize]);
        if second.iter().all(|start| first.contains(start)) {
            return one;
        }
        if first.iter().all(|start| second.contains(start)) {
            return other;
        }
        let new = second.iter().filter(|start| !first.contains(start));
        let all = first.iter().chain(new).copied().collect();
        sets.push(all);
        sets.len() as SetId - 1
    }

    /// The same name is declared again at the same place of the code, for example by `int f(a) int a; { }`.
    pub fn declare_again(&mut self, set: SetId, again: SetId) {
        if set == again {
            return;
        }
        let new = std::mem::take(&mut self.found.sets[again as usize]);
        self.found.sets[set as usize].extend(&new);
        // The place itself keeps a set that has something.
        self.found.sets[again as usize] = self.found.sets[set as usize].clone();
    }

    pub fn label(
        &mut self,
        region: Option<usize>,
        name: Cow<'a, [u8]>,
        start: usize,
        is_there: bool,
    ) {
        if self.is_on {
            let label = self.labels.entry((region, name)).or_default();
            label.push((start, is_there));
        }
    }

    pub fn end(mut self) -> LocalNames {
        for places in self.labels.into_values() {
            let there = places.iter().filter(|(_, is_there)| *is_there);
            let there: Vec<_> = there.map(|&(start, _)| start).collect();
            if there.is_empty() {
                continue;
            }
            let set = self.found.sets.len() as SetId;
            self.found.sets.push(there);
            let places = places.iter().map(|&(start, _)| (start, set));
            self.found.names.extend(places);
        }
        for set in &mut self.found.sets {
            let is_better = |start: &usize| !self.without_type.contains(start);
            if set.iter().any(is_better) {
                set.retain(is_better);
            }
        }
        self.found
    }
}
