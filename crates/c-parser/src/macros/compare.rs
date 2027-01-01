//! What another version of the headers changes, for the files that are read with them.
//!
//! A project is read again after a `git checkout`, or when a file is added. Most of its files are then the same, and
//! would be read in the same way.

use super::local::hash;
use super::shared::Macros;
use super::text::Context;
use crate::hash::{HashMap, HashSet};
use crate::headers::compare::Paths;
use crate::headers::{Candidates, HeaderId, Headers, Includes, Seen};

/// The differences between two versions of the headers of a project.
pub struct Comparison<'m> {
    old: &'m Macros,
    new: &'m Macros,
    /// The number of each old header in the new version.
    numbers: Vec<Option<HeaderId>>,
    /// Those that are not in the old version.
    added: Seen,
    paths: Paths,
    /// The names that can mean something else now.
    names: HashSet<Box<[u8]>>,
}

impl Macros {
    /// Compares with an older version. `is_same` says whether the text of a header is the same, from its path.
    pub fn compare<'m>(&'m self, old: &'m Self, is_same: impl Fn(&str) -> bool) -> Comparison<'m> {
        let (new_headers, old_headers) = (self.headers(), old.headers());
        let paths = |headers: &'m Headers| (0..headers.len()).map(|id| headers.path(id));
        let ids: HashMap<&str, HeaderId> = paths(new_headers).zip(0..).collect();
        let numbers: Vec<_> = paths(old_headers)
            .map(|path| ids.get(path).copied())
            .collect();
        let mut added = Seen::with_room_for(new_headers.len() as usize);
        for id in 0..new_headers.len() {
            added.insert(id);
        }
        numbers.iter().flatten().for_each(|&id| added.remove(id));
        let has_other_includes = |(id, number): (HeaderId, &Option<HeaderId>)| {
            let same = number.is_some_and(|number| {
                let path = old_headers.path(id);
                if old_headers.is_second(path) != new_headers.is_second(path) {
                    return false;
                }
                let (old, new) = (old_headers.includes_of(id), new_headers.includes_of(number));
                let mut pairs = old.list.iter().zip(&new.list);
                old.list.len() == new.list.len()
                    && pairs
                        .all(|(old, new)| (&old.path, old.is_local) == (&new.path, new.is_local))
            });
            !same
        };
        let changed = (0..).zip(&numbers).filter(|one| has_other_includes(*one));
        let changed = changed.map(|(id, _)| old_headers.path(id));
        let changed = changed.chain(added.iter().map(|id| new_headers.path(id)));
        let choices = new_headers.choices().different(old_headers.choices());
        let changed: Vec<&str> = changed.chain(choices).collect();
        let mut found = Comparison {
            paths: Paths::new(old_headers, new_headers, &changed),
            old,
            new: self,
            numbers,
            added,
            names: HashSet::default(),
        };
        let mut names = HashSet::default();
        // The headers of each version whose names all count, then those that are only written in another way.
        let mut whole = [
            Seen::with_room_for(old_headers.len() as usize),
            Seen::with_room_for(new_headers.len() as usize),
        ];
        for id in found.added.iter() {
            whole[1].insert(id);
        }
        let mut changed = Vec::new();
        for (id, number) in (0..).zip(&found.numbers) {
            let Some(number) = *number else {
                whole[0].insert(id);
                continue;
            };
            let includes = (old_headers.includes_of(id), new_headers.includes_of(number));
            if !found.leads_to_the_same(includes.0, includes.1) {
                whole[0].insert(id);
                whole[1].insert(number);
            } else if !is_same(old_headers.path(id)) {
                changed.push((id, number));
            }
        }
        for (macros, headers) in [old, self].into_iter().zip(&whole) {
            macros.add_all_names(headers, &mut names);
        }
        found.add_changed(&changed, &mut names);
        self.add_all_dependent(&mut names);
        found.names = names;
        found
    }

    /// The names that some headers give to the others.
    fn add_all_names(&self, headers: &Seen, names: &mut HashSet<Box<[u8]>>) {
        let macros = self.definitions.iter().filter(|(_, list)| {
            list.iter().any(|shared| match shared.definition.context {
                Context::Header(id) => headers.contains(id),
                Context::File => false,
            })
        });
        names.extend(macros.map(|(name, _)| name.clone()));
        let functions = self.functions.iter();
        let functions = functions.filter(|(_, ids)| ids.iter().any(|&id| headers.contains(id)));
        names.extend(functions.map(|(name, _)| name.clone()));
    }

    /// Adds the macros that use one of these names, directly or not.
    fn add_all_dependent(&self, names: &mut HashSet<Box<[u8]>>) {
        let mut words: HashSet<u64> = names.iter().map(|name| hash(name)).collect();
        while !words.is_empty() {
            let using = self.definitions.iter().filter(|(name, list)| {
                let mut used = list.iter().flat_map(|shared| shared.definition.words());
                !names.contains(*name) && used.any(|word| words.contains(&word))
            });
            let using: Vec<Box<[u8]>> = using.map(|(name, _)| name.clone()).collect();
            words = using.iter().map(|name| hash(name)).collect();
            names.extend(using);
        }
    }
}

impl Comparison<'_> {
    /// The names that can mean something else: a file that contains one of them must be read again.
    pub fn names(&self) -> impl Iterator<Item = &[u8]> {
        self.names.iter().map(|name| &**name)
    }

    /// Whether the `#include`s of a file lead to the same headers in both versions. `old` and `new` are what it includes
    /// in each one.
    pub fn leads_to_the_same(&self, old: &Includes, new: &Includes) -> bool {
        let (old_headers, new_headers) = (self.old.headers(), self.new.headers());
        !self.paths.can_differ(old_headers, new_headers, old)
            && !self.paths.can_differ(old_headers, new_headers, new)
            || self.is_same_list(old, new) && self.sees_the_same(old, new)
    }

    /// Without looking further than these lines.
    fn is_same_list(&self, old: &Includes, new: &Includes) -> bool {
        let (old, new) = (
            self.old.headers().possible(old),
            self.new.headers().possible(new),
        );
        let is_same = |old: &Candidates, new: &Candidates| {
            let numbers = old.headers.iter().map(|&id| self.numbers[id as usize]);
            let mut numbers: Vec<_> = numbers.collect();
            numbers.sort();
            let mut others: Vec<_> = new.headers.iter().map(|&id| Some(id)).collect();
            others.sort();
            numbers == others
                && old.is_exact == new.is_exact
                && old.can_be_missing == new.can_be_missing
                && old.is_in_folders == new.is_in_folders
        };
        old.len() == new.len() && old.iter().zip(&new).all(|(old, new)| is_same(old, new))
    }

    /// The headers that are added or removed don't count: all their names are in [`Self::names`].
    fn sees_the_same(&self, old: &Includes, new: &Includes) -> bool {
        let old = self.old.headers().seen_from(old);
        let new = self.new.headers().seen_from(new);
        let mut left = new.len();
        for id in old.iter() {
            match self.numbers[id as usize] {
                Some(id) if !new.contains(id) => return false,
                Some(_) => left -= 1,
                None => {}
            }
        }
        left == new.iter().filter(|&id| self.added.contains(id)).count()
    }

    /// The names whose definition is not the same in these headers, in both versions.
    fn add_changed(&self, headers: &[(HeaderId, HeaderId)], names: &mut HashSet<Box<[u8]>>) {
        if headers.is_empty() {
            return;
        }
        let old: HashMap<HeaderId, HeaderId> = headers.iter().copied().collect();
        let new: HashSet<HeaderId> = headers.iter().map(|&(_, id)| id).collect();
        let all = self.old.definitions.keys();
        let others = self.new.definitions.keys();
        let others = others.filter(|name| !self.old.definitions.contains_key(*name));
        for name in all.chain(others) {
            let before = self.old.definitions.get(name).into_iter().flatten();
            let before = before.filter_map(|shared| match shared.definition.context {
                Context::Header(id) => Some((*old.get(&id)?, shared)),
                Context::File => None,
            });
            let after = self.new.definitions.get(name).into_iter().flatten();
            let after = after.filter_map(|shared| match shared.definition.context {
                Context::Header(id) => new.contains(&id).then_some((id, shared)),
                Context::File => None,
            });
            let (before, after): (Vec<_>, Vec<_>) = (before.collect(), after.collect());
            let mut pairs = before.iter().zip(&after);
            let is_same = before.len() == after.len()
                && pairs.all(|((one, before), (other, after))| {
                    one == other && before.is_same_text(after)
                });
            if !is_same {
                names.insert(name.clone());
            }
        }
        for name in self.old.functions.keys().chain(self.new.functions.keys()) {
            let before = self.old.functions.get(name).into_iter().flatten();
            let before: HashSet<HeaderId> = before.filter_map(|id| old.get(id).copied()).collect();
            let after = self.new.functions.get(name).into_iter().flatten().copied();
            let after: HashSet<HeaderId> = after.filter(|id| new.contains(id)).collect();
            if before != after {
                names.insert(name.clone());
            }
        }
    }
}
