//! The headers that are in no known folder, and only have the right path: the names that the files use say which ones are
//! right.
//!
//! A header that nobody confirms is probably for something else: in ESP-IDF, the `sdkconfig.h` of one test is the only one of the
//! project, and 1,700 files include the one that their build makes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use c_parser::{
    CFile, ChosenHeader, Condition, DirectiveKind, FoundByPath, HeaderId, Headers, Includes,
    PathChoices, Source, TokenKind,
};

use super::in_parallel;

/// With fewer files that include a header, not using it proves nothing. In the projects that were tried, up to 13 files include a
/// right header in this way and none of them uses it.
const ENOUGH: usize = 30;

/// More headers than this behind one of them: it brings so many names that they say nothing.
const MOST: usize = 300;

type Names = Arc<HashSet<Box<str>>>;

/// Reads the files whose names matter, once.
pub struct Reading<'r> {
    headers: &'r Headers,
    read: &'r (dyn Fn(&str) -> io::Result<Vec<u8>> + Sync),
    declared: Mutex<HashMap<HeaderId, Names>>,
    /// With what each one includes. `None` when it is too much.
    behind: Mutex<HashMap<HeaderId, Option<Names>>>,
}

impl<'r> Reading<'r> {
    pub fn new(
        headers: &'r Headers,
        read: &'r (dyn Fn(&str) -> io::Result<Vec<u8>> + Sync),
    ) -> Self {
        Self {
            headers,
            read,
            declared: Mutex::default(),
            behind: Mutex::default(),
        }
    }

    /// The names that a file declares.
    fn declared_in(&self, path: &str) -> HashSet<Box<str>> {
        let bytes = (self.read)(path).unwrap_or_default();
        let source = Source::of_file(path, &bytes);
        let file = CFile::read(&source);
        declared(&source, &file)
    }

    fn of_header(&self, id: HeaderId) -> Names {
        const NO_CRASH: &str = "no thread stops here";
        if let Some(known) = self.declared.lock().expect(NO_CRASH).get(&id) {
            return known.clone();
        }
        let found: Names = self.declared_in(self.headers.path(id)).into();
        let mut declared = self.declared.lock().expect(NO_CRASH);
        declared.entry(id).or_insert(found).clone()
    }

    /// The names that a header gives, and those that it includes. `None` when there are too many of them.
    fn behind(&self, header: HeaderId) -> Option<Names> {
        const NO_CRASH: &str = "no thread stops here";
        if let Some(known) = self.behind.lock().expect(NO_CRASH).get(&header) {
            return known.clone();
        }
        let behind: Vec<HeaderId> = self.headers.seen_from_header(header).iter().collect();
        let found = (behind.len() <= MOST).then(|| {
            let mut names: HashSet<Box<str>> = HashSet::new();
            for id in behind.into_iter().chain([header]) {
                names.extend(self.of_header(id).iter().cloned());
            }
            Names::from(names)
        });
        let mut known = self.behind.lock().expect(NO_CRASH);
        known.entry(header).or_insert(found).clone()
    }

    /// The names that a file uses and doesn't declare.
    fn used_in(&self, file: &Includes) -> HashSet<Box<str>> {
        let bytes = (self.read)(&file.path).unwrap_or_default();
        let source = Source::of_file(&file.path, &bytes);
        let content = CFile::read(&source);
        let mut names: HashSet<Box<str>> = HashSet::new();
        let uses = content.uses.list.iter().chain(&content.uses.in_macros);
        for one in uses.filter(|one| !one.is_local) {
            names.insert(String::from_utf8_lossy(&source.text(&one.name)).into());
        }
        // `#ifdef CONFIG_A`
        for line in &content.directives.list {
            if let DirectiveKind::Branch(id) = line.kind {
                names_in(&content.directives.branch(id).condition, &mut names);
            }
        }
        let own = declared(&source, &content);
        names.retain(|name| !own.contains(name));
        names
    }

    /// Among some names that a file uses, those that nothing gives without one of its `#include`s.
    fn left(
        &self,
        mut names: HashSet<Box<str>>,
        file: &Includes,
        number: usize,
    ) -> HashSet<Box<str>> {
        // Most of the time, there is none: the other headers are not looked at.
        if names.is_empty() {
            return names;
        }
        let mut others = file.clone();
        others.list.remove(number);
        for header in self.headers.seen_from(&others).iter() {
            if names.is_empty() {
                break;
            }
            let known = self.of_header(header);
            names.retain(|name| !known.contains(name));
        }
        names
    }

    /// Whether a file uses something of a header, or of what this one includes, that nothing else gives.
    fn confirms(&self, file: &Includes, number: usize, given: Option<&Names>) -> bool {
        given.is_none_or(|given| {
            let mut used = self.used_in(file);
            used.retain(|name| given.contains(name));
            !self.left(used, file, number).is_empty()
        })
    }

    /// The only one of these headers that declares what a file uses. What they include only counts when none of them does.
    fn choose(&self, file: &Includes, number: usize, headers: &[HeaderId]) -> Option<HeaderId> {
        let all_used = self.used_in(file);
        let only = |names: &dyn Fn(HeaderId) -> Names| {
            let all: Vec<(HeaderId, Names)> = headers.iter().map(|&id| (id, names(id))).collect();
            let mut used = all_used.clone();
            used.retain(|name| all.iter().any(|(_, names)| names.contains(name)));
            let used = self.left(used, file, number);
            let fits = |names: &Names| used.iter().any(|name| names.contains(name));
            let all = all.iter().filter(|(_, names)| fits(names));
            all.map(|(id, _)| *id).collect::<Vec<_>>()
        };
        let mut found = only(&|id| self.of_header(id));
        if found.is_empty() {
            found = only(&|id| self.behind(id).unwrap_or_default());
        }
        match found[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    /// Decides for the whole project.
    pub fn choices(&self) -> io::Result<PathChoices> {
        let files: Vec<&Includes> = self.headers.all_includes().collect();
        let shares: Vec<&[&Includes]> = files.chunks(200).collect();
        let found = in_parallel(&shares, |files| {
            let found = files.iter().flat_map(|file| {
                let found = self.headers.found_by_path(file).into_iter();
                found.map(move |one| (*file, one))
            });
            Ok(found.collect::<Vec<_>>())
        })?;
        let found: Vec<(&Includes, FoundByPath)> = found.into_iter().flatten().collect();
        let mut linked: BTreeMap<(&str, HeaderId), Vec<(&Includes, usize)>> = BTreeMap::new();
        let mut several = Vec::new();
        for (file, one) in &found {
            let path = &*file.list[one.number].path;
            match one.linked {
                Some(header) => {
                    let users = linked.entry((path, header)).or_default();
                    users.push((file, one.number));
                }
                None => several.push((*file, one)),
            }
        }
        linked.retain(|_, users| users.len() >= ENOUGH);
        let linked: Vec<_> = linked.into_iter().collect();
        let mut is_rejected = Vec::new();
        for ((_, header), users) in &linked {
            let given = self.behind(*header);
            // Most of the time, one of the first files is enough: they are not all read.
            let is_confirmed = AtomicBool::new(false);
            in_parallel(users, |(file, number)| {
                if !is_confirmed.load(Ordering::Relaxed)
                    && self.confirms(file, *number, given.as_ref())
                {
                    is_confirmed.store(true, Ordering::Relaxed);
                }
                Ok(())
            })?;
            is_rejected.push(!is_confirmed.into_inner());
        }
        let rejected = linked.iter().zip(is_rejected);
        let rejected = rejected.filter(|(_, is_rejected)| *is_rejected);
        let rejected = rejected
            .map(|(((path, header), _), _)| ((*path).into(), self.headers.path(*header).into()));
        let chosen = in_parallel(&several, |(file, one)| Ok(self.chosen(file, one)))?;
        let mut choices = PathChoices {
            rejected: rejected.collect(),
            chosen: chosen.into_iter().flatten().collect(),
        };
        choices.rejected.sort();
        choices.chosen.sort();
        // The same line twice in a file.
        choices.chosen.dedup();
        Ok(choices)
    }

    fn chosen(&self, file: &Includes, one: &FoundByPath) -> Option<ChosenHeader> {
        let header = self.choose(file, one.number, &one.others)?;
        let path = file.list[one.number].path.clone();
        Some(((file.path.clone(), path), self.headers.path(header).into()))
    }

    /// Whether what was decided is still right after a change of a file. The headers are those of before.
    pub fn are_right_for(&self, file: &Includes) -> bool {
        let choices = self.headers.choices();
        // Some of the files count on what it declares.
        let is_one = |header: &str| *header == *file.path;
        let is_counted = choices.rejected.iter().any(|(_, header)| is_one(header))
            || choices.chosen.iter().any(|(_, header)| is_one(header));
        !is_counted
            && self.headers.found_by_path(file).iter().all(|one| {
                let path = &file.list[one.number].path;
                match one.linked {
                    Some(header) => {
                        !choices.is_rejected(path, self.headers.path(header))
                            || !self.confirms(file, one.number, self.behind(header).as_ref())
                    }
                    None => {
                        let now = self.chosen(file, one);
                        let header = now.as_ref().map(|(_, header)| &**header);
                        header == choices.of(&file.path, path)
                    }
                }
            })
    }
}

fn declared(source: &Source, file: &CFile) -> HashSet<Box<str>> {
    let names = file.declarations.list.iter().filter_map(|one| one.name);
    let macros = file
        .directives
        .list
        .iter()
        .filter_map(|line| match &line.kind {
            DirectiveKind::Define(defined) => Some(defined.name),
            _ => None,
        });
    let all = names
        .chain(macros)
        .filter(|name| name.kind == TokenKind::Word);
    all.map(|name| String::from_utf8_lossy(&source.text(&name)).into())
        .collect()
}

/// The names that a condition tests: `CONFIG_A > 3`.
fn names_in(when: &Condition, names: &mut HashSet<Box<str>>) {
    match when {
        Condition::Always | Condition::Never => {}
        Condition::Defined(name) => _ = names.insert((**name).into()),
        Condition::Test(text) => {
            let words = text.split(|one: char| !one.is_alphanumeric() && one != '_');
            let words = words.filter(|word| word.starts_with(|one: char| !one.is_ascii_digit()));
            names.extend(words.map(Box::from));
        }
        Condition::Not(one) => names_in(one, names),
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter().for_each(|one| names_in(one, names));
        }
    }
}
