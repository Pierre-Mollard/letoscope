//! When the compiler gets each folder of the headers: the conditions of the build files, for the linker.

use std::collections::HashMap;
use std::mem::Discriminant;
use std::sync::Arc;

use build_files::{Build, Condition as BuildCondition, Folder, FolderKind, Unknown};
use c_parser::{BuildWhen, Condition, SearchFolder};

/// A part of a condition with more tests than this is only a name: comparing it would be too slow.
const MOST_TESTS: usize = 30;

/// The conditions of the folders, each one with a number.
#[derive(Debug, Default)]
pub struct FolderConditions<'b> {
    numbers: HashMap<&'b BuildCondition, BuildWhen>,
    /// The same, by the address of their parts: thousands of folders share the same ones, and some are long.
    by_address: HashMap<(Discriminant<BuildCondition>, *const BuildCondition), BuildWhen>,
    list: Vec<Condition>,
    /// The options that can only have some values, in order.
    values: HashMap<String, Vec<&'b str>>,
    /// How many parts were too long.
    long: usize,
}

impl<'b> FolderConditions<'b> {
    pub fn new(build: &'b Build) -> Self {
        let values = build.refused.iter();
        let values = values.filter_map(|(_, when)| only_values(when));
        Self {
            values: values.collect(),
            ..Self::default()
        }
    }

    /// The folders of the project. The headers of the others are made by the build.
    pub fn folder(&mut self, folder: &'b Folder) -> Option<SearchFolder> {
        let when = self.when(&folder.when);
        let path = folder.path.clone()?;
        Some(SearchFolder {
            path,
            when,
            is_quoted: folder.kind == FolderKind::Quoted,
        })
    }

    pub fn when(&mut self, when: &'b BuildCondition) -> BuildWhen {
        if *when == BuildCondition::Always {
            return BuildWhen::Always;
        }
        let address = match when {
            BuildCondition::All(parts) | BuildCondition::Any(parts) => Some(parts.as_ptr()),
            BuildCondition::Not(inner) => Some(Arc::as_ptr(inner)),
            _ => None,
        };
        let address = address.map(|address| (std::mem::discriminant(when), address));
        if let Some(known) = address.and_then(|address| self.by_address.get(&address)) {
            return *known;
        }
        let number = match self.numbers.get(when) {
            Some(known) => *known,
            None => {
                let condition = self.read(when);
                self.list.push(condition);
                BuildWhen::If(self.list.len() as u32 - 1)
            }
        };
        self.numbers.insert(when, number);
        if let Some(address) = address {
            self.by_address.insert(address, number);
        }
        number
    }

    /// What the linker needs: the conditions, and the number of values of the options that can only have some.
    pub fn end(self) -> (Vec<Condition>, HashMap<String, usize>) {
        let counts = self.values.into_iter();
        let counts = counts.map(|(name, values)| (name, values.len()));
        (self.list, counts.collect())
    }

    fn read(&mut self, when: &BuildCondition) -> Condition {
        if count(when) > MOST_TESTS && !matches!(when, BuildCondition::All(_)) {
            self.long += 1;
            return Condition::Test(format!("a long condition ({})", self.long));
        }
        match when {
            BuildCondition::Always => Condition::Always,
            BuildCondition::Never => Condition::Never,
            BuildCondition::Is(unknown, value) => self.is(unknown, value),
            BuildCondition::IsSet(_) | BuildCondition::True(_) => Condition::Test(when.to_string()),
            BuildCondition::Not(inner) => self.read(inner).negated(),
            BuildCondition::All(parts) => {
                let parts = parts.iter().map(|part| self.read(part));
                Condition::all(parts.collect::<Vec<_>>())
            }
            BuildCondition::Any(parts) => {
                let parts = parts.iter().map(|part| self.read(part));
                Condition::any(parts.collect::<Vec<_>>())
            }
        }
    }

    fn is(&self, unknown: &Unknown, value: &str) -> Condition {
        let name = name_of(unknown);
        let values = self.values.get(&name);
        match values.is_none_or(|values| values.contains(&value)) {
            true => Condition::Test(format!("{name} = {value}")),
            false => Condition::Never,
        }
    }
}

/// `CHIP` in `CHIP = esp32`.
fn name_of(unknown: &Unknown) -> String {
    let shown = BuildCondition::IsSet(unknown.clone()).to_string();
    shown.trim_end_matches(" is given").to_owned()
}

fn count(when: &BuildCondition) -> usize {
    match when {
        BuildCondition::Not(inner) => count(inner),
        BuildCondition::All(parts) | BuildCondition::Any(parts) => parts.iter().map(count).sum(),
        _ => 1,
    }
}

/// The only values that an option can have, when the build refuses all the others: `CHIP != a and CHIP != b`.
fn only_values(refused: &BuildCondition) -> Option<(String, Vec<&str>)> {
    let BuildCondition::All(parts) = refused else {
        return None;
    };
    let mut name = None;
    let mut values = Vec::with_capacity(parts.len());
    for part in parts.iter() {
        let BuildCondition::Not(inner) = part else {
            return None;
        };
        let BuildCondition::Is(unknown, value) = &**inner else {
            return None;
        };
        if *name.get_or_insert(unknown) != unknown {
            return None;
        }
        values.push(&**value);
    }
    Some((name_of(name?), values))
}
