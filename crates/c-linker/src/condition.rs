//! The conditions of a project, each one kept once.
//!
//! They are those of a C compiler: what is under `#ifndef __cplusplus` is always there. What only
//! C++ or assembly reads keeps its condition.

use c_parser::{Saved, saved_struct};
use std::collections::HashMap;

use c_parser::Condition;

/// The number of a condition in [`Conditions`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ConditionId(u32);

#[derive(Debug)]
pub(crate) struct Conditions {
    list: Vec<Condition>,
    /// Whether a C compiler can read what depends on each one.
    are_for_c: Vec<bool>,
    numbers: HashMap<Condition, ConditionId>,
}

impl ConditionId {
    pub const ALWAYS: Self = Self(0);
}

impl Default for Conditions {
    fn default() -> Self {
        let mut conditions = Self {
            list: Vec::new(),
            are_for_c: Vec::new(),
            numbers: HashMap::new(),
        };
        conditions.add(&Condition::Always);
        conditions
    }
}

impl Conditions {
    pub fn get(&self, id: ConditionId) -> &Condition {
        &self.list[id.0 as usize]
    }

    pub fn add(&mut self, condition: &Condition) -> ConditionId {
        if *condition == Condition::Always && !self.list.is_empty() {
            return ConditionId::ALWAYS;
        }
        if let Some(&known) = self.numbers.get(condition) {
            return known;
        }
        let simple = condition.for_c();
        let is_for_c = simple != Condition::Never;
        let id = if is_for_c && simple != *condition {
            self.add(&simple)
        } else {
            self.list.push(condition.clone());
            self.are_for_c.push(is_for_c);
            ConditionId(self.list.len() as u32 - 1)
        };
        self.numbers.insert(condition.clone(), id);
        id
    }

    /// All of them, in the order of their numbers.
    pub fn iter(&self) -> impl Iterator<Item = &Condition> {
        self.list.iter()
    }

    /// Whether a C compiler can read what depends on it.
    pub fn is_for_c(&self, id: ConditionId) -> bool {
        self.are_for_c[id.index()]
    }

    /// Adds all those of a file. Gives their new numbers, in order.
    pub fn join(&mut self, other: &Self) -> Vec<ConditionId> {
        other.list.iter().map(|one| self.add(one)).collect()
    }
}

impl ConditionId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl Saved for ConditionId {
    fn save(&self, out: &mut Vec<u8>) {
        self.0.save(out);
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        u32::load(from).map(Self)
    }
}

saved_struct!(Conditions {
    list,
    are_for_c,
    numbers
});

impl Conditions {
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether no number leads outside the list.
    pub fn is_right(&self) -> bool {
        let is_known = |one: &ConditionId| one.index() < self.list.len();
        self.are_for_c.len() == self.list.len() && self.numbers.values().all(is_known)
    }
}
