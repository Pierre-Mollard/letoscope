use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::flow::{Fork, Side};
use crate::condition::Condition;
use crate::hash::NameHasher;

/// The conditions that are known to be true along a path. There can be hundreds of them in a generated file, and each `#if` is
/// compared with all of them.
#[derive(Clone, Default)]
pub(crate) struct Assumptions(Vec<Known>);

#[derive(Clone)]
struct Known {
    key: Key,
    /// Without its `!`.
    condition: Rc<Condition>,
}

/// What is compared first: two different conditions nearly never have the same one.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    hash: u64,
    /// `!A` has the same hash as `A`.
    is_true: bool,
}

impl Key {
    /// With the condition without its `!`.
    fn of(condition: &Condition) -> (Self, &Condition) {
        let (is_true, inner) = match condition {
            Condition::Not(inner) => (false, &**inner),
            Condition::Never => (false, &Condition::Always),
            other => (true, other),
        };
        let mut hasher = NameHasher::default();
        inner.hash(&mut hasher);
        let hash = hasher.finish();
        (Self { hash, is_true }, inner)
    }
}

impl Assumptions {
    pub fn add(&mut self, condition: &Condition) {
        match condition {
            Condition::Always => {}
            // Its parts are already different: a long list of `#elif` is not compared with itself.
            Condition::All(parts) if self.0.is_empty() && parts.iter().all(is_simple) => {
                parts.iter().for_each(|part| self.push(part));
            }
            Condition::All(parts) => parts.iter().for_each(|part| self.add(part)),
            Condition::Not(inner) if let Condition::Any(parts) = &**inner => {
                for part in parts {
                    self.add(&part.clone().negated());
                }
            }
            other if self.known(other) != Some(true) => self.push(other),
            _ => {}
        }
    }

    fn push(&mut self, condition: &Condition) {
        let (key, condition) = Key::of(condition);
        let condition = Rc::new(condition.clone());
        self.0.push(Known { key, condition });
    }

    /// Whether this condition, or its opposite, is one of the assumptions.
    fn known(&self, condition: &Condition) -> Option<bool> {
        let (key, condition) = Key::of(condition);
        let same = self.0.iter().filter(|known| known.key.hash == key.hash);
        let same = same.filter(|known| *known.condition == *condition);
        let mut is_same = same.map(|known| known.key.is_true == key.is_true);
        let first = is_same.next()?;
        Some(first || is_same.any(|is_same| is_same))
    }

    /// False when the condition can't be true at the same time as the others.
    pub fn allow(&self, condition: &Condition) -> bool {
        self.value(condition) != Some(false)
    }

    /// The sides that go with the assumptions. When none does, a macro was probably changed in
    /// the meantime, and all the sides are possible.
    pub fn possible_sides<'f>(&self, fork: &'f Fork) -> Vec<&'f Side> {
        let is_possible = |side: &&Side| self.allow(&side.condition);
        let possible: Vec<_> = fork.sides.iter().filter(is_possible).collect();
        if possible.is_empty() {
            return fork.sides.iter().collect();
        }
        possible
    }

    /// True when the others already imply the condition.
    pub fn include(&self, condition: &Condition) -> bool {
        self.value(condition) == Some(true)
    }

    fn value(&self, condition: &Condition) -> Option<bool> {
        let known = self.known(condition);
        if known.is_some() {
            return known;
        }
        // `stop` is the value that decides for the whole list.
        let list = |parts: &[Condition], stop: bool| {
            let mut known = Some(!stop);
            for part in parts {
                match self.value(part) {
                    Some(value) if value == stop => return Some(stop),
                    Some(_) => {}
                    None => known = None,
                }
            }
            known
        };
        match condition {
            Condition::Always => Some(true),
            Condition::Never => Some(false),
            Condition::Not(inner) => self.value(inner).map(|value| !value),
            Condition::All(parts) => list(parts, false),
            Condition::Any(parts) => list(parts, true),
            Condition::Defined(_) | Condition::Test(_) => None,
        }
    }
}

/// Whether a condition is only one part of the list.
fn is_simple(condition: &Condition) -> bool {
    match condition {
        Condition::Always | Condition::All(_) => false,
        Condition::Not(inner) => !matches!(**inner, Condition::Any(_)),
        _ => true,
    }
}
