use super::flow::{Fork, Side};
use crate::condition::Condition;

/// The conditions that are known to be true along a path.
#[derive(Clone, Default)]
pub(crate) struct Assumptions(Vec<Condition>);

impl Assumptions {
    pub fn add(&mut self, condition: &Condition) {
        match condition {
            Condition::Always => {}
            // Its parts are already different: a long list of `#elif` is not compared with itself.
            Condition::All(parts) if self.0.is_empty() && parts.iter().all(is_simple) => {
                self.0.clone_from(parts);
            }
            Condition::All(parts) => parts.iter().for_each(|part| self.add(part)),
            Condition::Not(inner) if let Condition::Any(parts) = &**inner => {
                for part in parts {
                    self.add(&part.clone().negated());
                }
            }
            other if !self.0.contains(other) => self.0.push(other.clone()),
            _ => {}
        }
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
        if self.0.contains(condition) {
            return Some(true);
        }
        if self.0.iter().any(|known| known.is_opposite(condition)) {
            return Some(false);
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
