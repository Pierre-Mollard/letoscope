//! The values of Meson, for all the configurations at once.
//!
//! A value that depends on the configuration is a list of cases, never two of them at once. A list is always only one
//! case: each of its elements has its own condition. So `files += 'a.c'` in forty `if` stays a list with forty elements.
//! In the same way, a value that is true or false is only one case: the condition where it is true.

use std::rc::Rc;

use crate::conditions::{Conditions, When};

/// With more different values than this, a value is not known.
pub(super) const MAX_CASES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    /// Nothing: what a function without a result gives.
    Nothing,
    /// An unknown is one character, as everywhere else in this crate.
    Text(Rc<str>),
    Number(i64),
    /// When it is true.
    Bool(When),
    List(Rc<Vec<(When, Value)>>),
    Dictionary(Rc<Dictionary>),
    /// A file of the project, from its folder.
    File(Rc<str>),
    Object(Object),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Dictionary {
    pub entries: Vec<(When, Rc<str>, Value)>,
    /// It also has other keys, that nobody knows: it comes from a file that the build writes.
    pub has_others: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Object {
    /// `include_directories()`
    Folders(Rc<[Rc<str>]>, bool),
    /// `dependency()`, `declare_dependency()`
    Library(Rc<Library>),
    /// The number of the target.
    Target(usize),
    /// The files that the build makes, from the folder of the project.
    Made(Rc<[Rc<str>]>),
    /// The names of what it makes from each file: `@BASENAME@.c`.
    Generator(Rc<[Rc<str>]>),
    /// When it is there, and its name.
    Program(When, Rc<str>),
    /// An option: when it is `enabled` and `disabled`. It is `auto` in the others.
    Feature(When, When),
    /// `configuration_data()`: its number.
    Data(usize),
    /// `source_set()`: its number.
    SourceSet(usize),
    /// What it gives for some options.
    Chosen(Rc<Parts>),
    Module(Rc<str>),
    Meson,
    /// The computer that runs the program, or the one that builds it.
    Machine,
    Compiler,
    /// The object files of a target: all of them, or those of some files.
    Objects(usize, SomeFiles),
    /// The name of a subproject. An empty one is not there.
    Project(Rc<str>),
    /// Something else, with its name: only its conditions are shown.
    Unknown(Rc<str>),
}

/// What a library gives to those that use it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Library {
    pub name: Rc<str>,
    pub found: When,
    pub parts: Parts,
}

/// Some files of a target, or all of them.
pub(super) type SomeFiles = Option<Rc<[Rc<str>]>>;

/// The files, the folders, the options and the libraries of something that is made.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Parts {
    pub sources: Vec<(When, Source)>,
    /// From the folder of the project, and whether it is a folder of the system.
    pub folders: Vec<(When, Rc<str>, bool)>,
    pub options: Vec<(When, Rc<str>)>,
    pub links: Vec<(When, Link)>,
    /// The object files of other targets.
    pub objects: Vec<(When, usize, SomeFiles)>,
    /// The other libraries, for those who ask for them.
    pub libraries: Vec<(When, Rc<Library>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Source {
    File(Rc<str>),
    /// The build makes it.
    Made(Rc<str>),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Link {
    Target(usize),
    /// A library outside of the project.
    Other(Rc<str>),
}

impl Parts {
    /// Adds those of a library, in some configurations.
    pub fn add(&mut self, conditions: &mut Conditions, other: &Self, now: When) {
        let mut and = |when: When| conditions.and(when, now);
        let sources = other.sources.iter();
        self.sources
            .extend(sources.map(|(when, one)| (and(*when), one.clone())));
        let folders = other.folders.iter();
        self.folders
            .extend(folders.map(|(when, path, kind)| (and(*when), path.clone(), *kind)));
        let options = other.options.iter();
        self.options
            .extend(options.map(|(when, one)| (and(*when), one.clone())));
        let links = other.links.iter();
        self.links
            .extend(links.map(|(when, one)| (and(*when), one.clone())));
        let objects = other.objects.iter();
        self.objects
            .extend(objects.map(|(when, target, files)| (and(*when), *target, files.clone())));
        self.sources.retain(|(when, _)| *when != When::NEVER);
        self.folders.retain(|(when, _, _)| *when != When::NEVER);
        self.options.retain(|(when, _)| *when != When::NEVER);
        self.links.retain(|(when, _)| *when != When::NEVER);
        self.objects.retain(|(when, _, _)| *when != When::NEVER);
    }
}

impl Dictionary {
    /// Gives a value to a key: the one that it had is hidden.
    pub fn set(&mut self, conditions: &mut Conditions, key: Rc<str>, value: Value, now: When) {
        for (when, other, _) in &mut self.entries {
            if *other == key {
                *when = conditions.without(*when, now);
            }
        }
        self.entries.retain(|(when, _, _)| *when != When::NEVER);
        let same =
            |(_, other, known): &&mut (When, Rc<str>, Value)| *other == key && *known == value;
        match self.entries.iter_mut().find(same) {
            Some((when, _, _)) => *when = conditions.or(*when, now),
            None => self.entries.push((now, key, value)),
        }
    }
}

/// A value, with its cases.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Cases(pub Vec<(When, Value)>);

impl Cases {
    pub fn one(when: When, value: Value) -> Self {
        match when {
            When::NEVER => Self::default(),
            _ => Self(vec![(when, value)]),
        }
    }

    pub fn text(when: When, text: impl Into<Rc<str>>) -> Self {
        Self::one(when, Value::Text(text.into()))
    }

    /// Only in some configurations.
    pub fn inside(&self, conditions: &mut Conditions, now: When) -> Self {
        if now == When::ALWAYS {
            return self.clone();
        }
        let cases = self
            .0
            .iter()
            .map(|(when, value)| (conditions.and(*when, now), value.clone()));
        Self(cases.filter(|(when, _)| *when != When::NEVER).collect())
    }

    /// When there is a value.
    pub fn when(&self, conditions: &mut Conditions) -> When {
        let whens = self.0.iter();
        whens.fold(When::NEVER, |all, (when, _)| conditions.or(all, *when))
    }

    /// Puts together the cases that can be only one.
    pub fn joined(conditions: &mut Conditions, all: Vec<(When, Value)>) -> Self {
        let mut found: Vec<(When, Value)> = Vec::with_capacity(all.len().min(4));
        for (when, value) in all {
            if when == When::NEVER {
                continue;
            }
            match value {
                Value::Bool(is_true) => {
                    let is_true = conditions.and(is_true, when);
                    let known = found.iter_mut().find_map(|(known, other)| match other {
                        Value::Bool(other) => Some((known, other)),
                        _ => None,
                    });
                    match known {
                        Some((known, other)) => {
                            *known = conditions.or(*known, when);
                            *other = conditions.or(*other, is_true);
                        }
                        None => found.push((when, Value::Bool(is_true))),
                    }
                }
                Value::List(new) => {
                    let known = found.iter_mut().find_map(|(known, other)| match other {
                        Value::List(other) => Some((known, other)),
                        _ => None,
                    });
                    let new = limited(conditions, &new, when);
                    match known {
                        Some((known, other)) => {
                            *known = conditions.or(*known, when);
                            *other = Rc::new(together(conditions, other, new));
                        }
                        None => found.push((when, Value::List(new.into()))),
                    }
                }
                Value::Dictionary(new) => {
                    let known = found.iter_mut().find_map(|(known, other)| match other {
                        Value::Dictionary(other) => Some((known, other)),
                        _ => None,
                    });
                    let entries = new.entries.iter();
                    let entries = entries.map(|(there, key, value)| {
                        (conditions.and(*there, when), key.clone(), value.clone())
                    });
                    let mut entries: Vec<_> = entries.collect();
                    entries.retain(|(there, _, _)| *there != When::NEVER);
                    match known {
                        Some((known, other)) => {
                            *known = conditions.or(*known, when);
                            let other = Rc::make_mut(other);
                            other.has_others |= new.has_others;
                            for (there, key, value) in entries {
                                let same = other
                                    .entries
                                    .iter_mut()
                                    .find(|(_, name, one)| *name == key && *one == value);
                                match same {
                                    Some((known, _, _)) => *known = conditions.or(*known, there),
                                    None => other.entries.push((there, key, value)),
                                }
                            }
                        }
                        None => {
                            let has_others = new.has_others;
                            let new = Dictionary {
                                entries,
                                has_others,
                            };
                            found.push((when, Value::Dictionary(new.into())));
                        }
                    }
                }
                value => match found.iter_mut().find(|(_, other)| *other == value) {
                    Some((known, _)) => *known = conditions.or(*known, when),
                    None => found.push((when, value)),
                },
            }
        }
        Self(found)
    }
}

/// The elements of a list, only in some configurations.
fn limited(conditions: &mut Conditions, list: &[(When, Value)], now: When) -> Vec<(When, Value)> {
    let elements = list
        .iter()
        .map(|(when, value)| (conditions.and(*when, now), value.clone()));
    elements.filter(|(when, _)| *when != When::NEVER).collect()
}

/// Two lists that are never there together. What both start with is only there once.
fn together(
    conditions: &mut Conditions,
    one: &[(When, Value)],
    other: Vec<(When, Value)>,
) -> Vec<(When, Value)> {
    let pairs = one.iter().zip(&other);
    let same = pairs
        .take_while(|((_, one), (_, other))| one == other)
        .count();
    let mut found = Vec::with_capacity(one.len() + other.len() - same);
    for ((one, value), (other, _)) in one.iter().zip(&other).take(same) {
        found.push((conditions.or(*one, *other), value.clone()));
    }
    found.extend_from_slice(&one[same..]);
    found.extend(other.into_iter().skip(same));
    found
}
