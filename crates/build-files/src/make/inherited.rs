//! The variables that a target gives to all that it needs: `prog: CFLAGS += -g` is also for `a.o`, when
//! `prog` needs it. The same file can then be made in different ways, but most of the time, what it gets
//! changes nothing in its commands.

use std::cell::Cell;
use std::rc::Rc;

use super::evaluator::Scope;
use super::variables::{Body, Origin, Variable};
use crate::conditions::When;
use crate::hash::HashMap;

/// Some of the names that the targets give, one for each bit. After the last bit, they all share it.
pub(crate) type Names = u128;

/// What the targets give to those that they need.
#[derive(Clone, Default)]
pub(crate) struct Inherited {
    /// The number of each name that a target of the Makefile gives.
    names: HashMap<Rc<str>, usize>,
    /// The number of each different value. 0 is for those that are not given.
    values: HashMap<Value, u32>,
    /// For each group of variables, the value of each name.
    groups: Vec<Box<[u32]>>,
    /// The names that were read since the last time that this was cleared, even if nothing gives them.
    read: Cell<Names>,
}

/// All that makes a variable different from another one.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Value {
    parts: Vec<(When, bool, Rc<str>)>,
    defined: When,
    simple: When,
    is_assigned: bool,
    origins: Vec<(When, Origin)>,
}

impl Value {
    fn new(variable: &Variable) -> Self {
        let parts = variable.parts.iter().map(|part| match &part.body {
            Body::Raw(raw) => (part.when, true, raw.text.clone()),
            Body::Done(text) => (part.when, false, text.clone()),
        });
        Self {
            parts: parts.collect(),
            defined: variable.defined.0,
            simple: variable.simple.0,
            is_assigned: variable.is_assigned,
            origins: variable.origins.clone(),
        }
    }
}

fn bit(number: usize) -> Names {
    1 << number.min(Names::BITS as usize - 1)
}

impl Inherited {
    /// The first group, 0, has no variable.
    pub fn new(names: impl IntoIterator<Item = Rc<str>>) -> Self {
        let mut found = Self::default();
        for name in names {
            let number = found.names.len();
            found.names.entry(name).or_insert(number);
        }
        found.groups.push(vec![0; found.names.len()].into());
        found
    }

    /// Adds a group of variables: those of another one, where only some names are changed. Its number is
    /// the one after the last group.
    pub fn add<'n>(
        &mut self,
        around: usize,
        group: &Scope,
        changed: impl IntoIterator<Item = &'n Rc<str>>,
    ) {
        let mut values = self.groups[around].clone();
        for name in changed {
            let Some(variable) = group.get(name) else {
                continue;
            };
            let next = self.values.len() as u32 + 1;
            let value = self.values.entry(Value::new(variable));
            values[self.names[name]] = *value.or_insert(next);
        }
        self.groups.push(values);
    }

    /// Says that a variable is read.
    #[inline]
    pub fn reads(&self, name: &str) {
        if !self.names.is_empty()
            && let Some(&number) = self.names.get(name)
        {
            self.add_read(bit(number));
        }
    }

    /// The same for all those whose name is somewhere in a text.
    pub fn reads_all_of(&self, text: &str) {
        let names = self.names.iter();
        for (_, &number) in names.filter(|(name, _)| text.contains(&***name)) {
            self.add_read(bit(number));
        }
    }

    pub fn add_read(&self, names: Names) {
        self.read.set(self.read.get() | names);
    }

    /// The names that were read. Those of `names` are then the only ones.
    pub fn replace_read(&self, names: Names) -> Names {
        self.read.replace(names)
    }

    /// Whether two groups give the same values to some names.
    pub fn are_same(&self, one: usize, other: usize, names: Names) -> bool {
        if one == other || names == 0 {
            return true;
        }
        let values = self.groups[one].iter().zip(&self.groups[other]);
        let mut different = values.enumerate().filter(|(_, (one, other))| one != other);
        different.all(|(number, _)| names & bit(number) == 0)
    }
}
