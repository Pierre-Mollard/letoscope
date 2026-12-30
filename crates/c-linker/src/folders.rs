//! What depends on the build: which header an `#include` is, when the folders where the compiler looks are not always
//! the same, and when each file is compiled.
//!
//! The compiler takes the first folder that has the header. So the header of the second folder is there when its
//! folder is, and the first one isn't.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use c_parser::{BuildWhen, Condition, HeaderId, InWay, IncludedPath, ReadWhen};

use crate::logic::{OPTION, any_of, are_opposite, can_be_true, cover};

const NO_CRASH: &str = "no thread stops here";

/// More cases than this for one header, or for one file, are not compared.
const MAX_CASES: usize = 16;

/// The headers that an `#include` can be, each with its condition. Two of them are never there in the same build.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    /// Without a header, it is the one of the system, or there is none.
    list: Vec<(Option<HeaderId>, Condition)>,
}

/// When a file is compiled, or can be read when it is a header.
#[derive(Debug)]
pub(crate) struct Compiled {
    /// The numbers of the cases.
    cases: Vec<(u32, Arc<Condition>)>,
    /// When at least one of them is true.
    pub condition: Condition,
}

/// What the build says of the folders and of the files.
#[derive(Debug, Default)]
pub(crate) struct Folders {
    /// The condition of each number of [`BuildWhen::If`].
    conditions: Vec<Condition>,
    /// The same folders are there for thousands of files.
    known: RwLock<HashMap<Question, Option<Arc<Choice>>>>,
    /// Whether two of the conditions are never true together.
    opposite: RwLock<HashMap<(BuildWhen, BuildWhen), bool>>,
    /// The cases of the files, each one once.
    cases: RwLock<HashMap<Arc<Condition>, u32>>,
    /// Whether two of them are never true together.
    opposite_cases: RwLock<HashMap<(u32, u32), bool>>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct Question {
    /// What each way to compile finds.
    ways: Vec<InWay>,
    /// It usually comes with the system.
    is_from_system: bool,
    /// Between quotes: nobody compiles a file without this header.
    is_local: bool,
}

impl Folders {
    /// In `conditions`, `CHIP = a` and `CHIP = b` are never true together. `counts` has the number of values of the
    /// options that can't have another one.
    pub fn new(conditions: Vec<Condition>, counts: &HashMap<String, usize>) -> Self {
        let conditions = conditions.iter().map(|one| mark(one, counts));
        Self {
            conditions: conditions.collect(),
            ..Self::default()
        }
    }

    /// Whether nothing is known.
    pub fn is_empty(&self) -> bool {
        self.conditions.is_empty()
    }

    /// `None` when there is nothing, when one of the conditions is not known, or when there are too many of them.
    pub fn compiled(&self, whens: &[ReadWhen]) -> Option<Compiled> {
        let mut cases = Vec::new();
        for one in whens {
            let folder = self.condition(one.folder)?;
            if cases.iter().any(|known| cover(folder, &[known])) {
                continue;
            }
            let before = cases.clone();
            let is_short = one.files.iter().try_for_each(|&file| {
                let parts = [self.condition(file)?.clone(), folder.clone()];
                add_case(&mut cases, Condition::all(parts))
            });
            if is_short.is_none() {
                // Without the condition of the files, there are more builds, never less.
                cases = before;
                add_case(&mut cases, folder.clone())?;
            }
        }
        if cases.is_empty() {
            return None;
        }
        let numbered = cases.iter().map(|case| {
            let mut known = self.cases.write().expect(NO_CRASH);
            if let Some((case, &number)) = known.get_key_value(case) {
                return (number, case.clone());
            }
            let (number, case) = (known.len() as u32, Arc::new(case.clone()));
            known.insert(case.clone(), number);
            (number, case)
        });
        Some(Compiled {
            cases: numbered.collect(),
            condition: any_of(cases),
        })
    }

    /// Whether two files are never read in the same build.
    pub fn are_apart(&self, one: &Compiled, other: &Compiled) -> bool {
        one.cases.iter().all(|one| {
            other
                .cases
                .iter()
                .all(|other| self.are_cases_apart(one, other))
        })
    }

    fn are_cases_apart(
        &self,
        (one_number, one): &(u32, Arc<Condition>),
        (other_number, other): &(u32, Arc<Condition>),
    ) -> bool {
        let key = (*one_number.min(other_number), *one_number.max(other_number));
        if let Some(known) = self.opposite_cases.read().expect(NO_CRASH).get(&key) {
            return *known;
        }
        let found = are_opposite(one, other);
        let mut known = self.opposite_cases.write().expect(NO_CRASH);
        known.insert(key, found);
        found
    }

    /// `None` when nothing says which header it is.
    pub fn choice(&self, ways: Vec<InWay>, include: &IncludedPath) -> Option<Arc<Choice>> {
        let question = Question {
            ways,
            is_from_system: include.is_from_system(),
            is_local: include.is_local,
        };
        if let Some(known) = self.known.read().expect(NO_CRASH).get(&question) {
            return known.clone();
        }
        let found = self.find(&question).map(Arc::new);
        let mut known = self.known.write().expect(NO_CRASH);
        known.entry(question).or_insert(found).clone()
    }

    pub fn condition(&self, when: BuildWhen) -> Option<&Condition> {
        match when {
            BuildWhen::Always => Some(&Condition::Always),
            BuildWhen::If(number) => self.conditions.get(number as usize),
            BuildWhen::Sometimes => None,
        }
    }

    /// A condition, when none of those `before` is true. `None` when one of them is not known.
    fn without(&self, when: BuildWhen, before: &[BuildWhen]) -> Option<Condition> {
        let mut parts = vec![self.condition(when)?.clone()];
        for &other in before {
            if !self.are_opposite(when, other)? {
                parts.push(self.condition(other)?.clone().negated());
            }
        }
        Some(Condition::all(parts))
    }

    fn are_opposite(&self, one: BuildWhen, other: BuildWhen) -> Option<bool> {
        let key = (one.min(other), one.max(other));
        if let Some(known) = self.opposite.read().expect(NO_CRASH).get(&key) {
            return Some(*known);
        }
        let found = are_opposite(self.condition(one)?, self.condition(other)?);
        let mut known = self.opposite.write().expect(NO_CRASH);
        known.insert(key, found);
        Some(found)
    }

    fn find(&self, question: &Question) -> Option<Choice> {
        let mut cases: Vec<(Option<HeaderId>, Vec<Condition>)> = Vec::new();
        for way in &question.ways {
            if way.headers.is_empty() && !question.is_from_system {
                // The others find it: something is not known about this way.
                continue;
            }
            let around = self.condition(way.when).unwrap_or(&Condition::Always);
            let mut before: Vec<BuildWhen> = Vec::new();
            let mut found = Vec::with_capacity(way.headers.len() + 1);
            for &(header, when) in &way.headers {
                found.push((Some(header), self.without(when, &before)?));
                before.push(when);
            }
            let can_be_missing = way.headers.is_empty() || !question.is_local;
            if can_be_missing {
                found.push((None, self.without(BuildWhen::Always, &before)?));
            }
            for (header, condition) in found {
                let condition = Condition::all([around.clone(), condition]);
                if !can_be_true(&[&condition], &[]) {
                    continue;
                }
                let at = cases.iter().position(|(known, _)| *known == header);
                let at = at.unwrap_or_else(|| {
                    cases.push((header, Vec::new()));
                    cases.len() - 1
                });
                let known = &mut cases[at].1;
                add_case(known, condition)?;
            }
        }
        // No folder has it: it was only found by its path.
        if cases.is_empty() {
            return None;
        }
        // Two ways to compile can take two headers in the same build: nothing then says which one it is. In only
        // one way, the first folder wins.
        let compared = if question.ways.len() > 1 {
            &cases[..]
        } else {
            &[]
        };
        for (at, (_, one)) in compared.iter().enumerate() {
            for (_, other) in &cases[at + 1..] {
                let are_apart = |one| other.iter().all(|other| are_opposite(one, other));
                if !one.iter().all(are_apart) {
                    return None;
                }
            }
        }
        let list = cases.into_iter();
        let list = list.map(|(header, cases)| (header, Condition::any(cases)));
        Some(Choice {
            list: list.collect(),
        })
    }
}

impl Choice {
    /// When the `#include` is this header. `None` when it never is.
    pub fn when(&self, header: HeaderId) -> Option<&Condition> {
        let mut list = self.list.iter();
        let found = list.find(|(known, _)| *known == Some(header));
        found.map(|(_, when)| when)
    }

    /// Whether it is a header of the project in all the builds.
    pub fn is_inside(&self) -> bool {
        self.list.iter().all(|(header, _)| header.is_some())
    }
}

/// Adds a case, only when it says something more than the others. `None` when there are too many of them.
fn add_case(cases: &mut Vec<Condition>, new: Condition) -> Option<()> {
    if !cases.iter().any(|known| cover(&new, &[known])) {
        cases.retain(|known| !cover(known, &[&new]));
        cases.push(new);
    }
    (cases.len() <= MAX_CASES).then_some(())
}

/// Says that these tests are those of the build, not of the code.
fn mark(condition: &Condition, counts: &HashMap<String, usize>) -> Condition {
    let list = |parts: &[Condition]| {
        let parts = parts.iter().map(|part| mark(part, counts));
        parts.collect::<Vec<_>>()
    };
    match condition {
        Condition::Always | Condition::Never => condition.clone(),
        Condition::Defined(text) | Condition::Test(text) => {
            let name = text.split_once(" = ").map(|(name, _)| name);
            let count = name.and_then(|name| counts.get(name));
            Condition::Test(match count {
                Some(count) => format!("{OPTION}{count}{OPTION}{text}"),
                None => format!("{OPTION}{text}"),
            })
        }
        Condition::Not(inner) => mark(inner, counts).negated(),
        Condition::All(parts) => Condition::all(list(parts)),
        Condition::Any(parts) => Condition::any(list(parts)),
    }
}
