//! Which files are linked together. A project often makes several programs, and two of them can have their own
//! function with the same name: a caller only gets the one of its program.
//!
//! As for a real linker, the files of the program come first, then its static libraries, then the shared ones.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

use c_parser::{BuildWhen, Condition};

use crate::condition::{ConditionId, Conditions};
use crate::logic::cover;
use crate::project::{FileId, Place};

/// Something that is linked: a program, or a library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// How to show it, such as `src/redis-server`. When it is made in two ways, the name is there twice.
    pub name: Box<str>,
    pub when: BuildWhen,
    /// A static library is not linked alone: it can need something that only its programs have.
    pub is_static: bool,
    /// Its own files, from the folder of the project.
    pub files: Vec<Part>,
    /// The names of the static libraries that it contains. They can also be in the list of programs.
    pub static_libraries: Vec<Part>,
    /// The same for the shared ones, which it only uses.
    pub shared_libraries: Vec<Part>,
}

/// A file or a library of a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub path: Box<str>,
    /// When it is there, once the program is made.
    pub when: BuildWhen,
}

const NO_CRASH: &str = "no thread stops here";

/// The number of a program.
type Number = u32;

#[derive(Debug, Default)]
pub(crate) struct Programs {
    names: Vec<Box<str>>,
    conditions: Conditions,
    whens: Vec<ConditionId>,
    are_static: Vec<bool>,
    /// For each program, all the static libraries that it contains, itself first, and those that it uses. The others
    /// are in order.
    contained: Vec<Vec<Linked>>,
    used: Vec<Vec<Linked>>,
    /// The programs that contain each one, itself included, and those that use it.
    containing: Vec<Vec<Number>>,
    using: Vec<Vec<Number>>,
    /// The programs that have each file as one of their own files.
    of_file: HashMap<FileId, Vec<Linked>>,
    /// The files that can also be in another program.
    unknown: HashSet<FileId>,
    /// The files with the same number are in the same programs, at the same time.
    groups: HashMap<FileId, u32>,
    /// What was already asked, for a group and some definitions.
    known: RwLock<HashMap<Question, Option<Arc<Chosen>>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Linked {
    program: Number,
    /// It is there at least then.
    when: ConditionId,
    /// `false` when it can also be there in other builds.
    is_exact: bool,
}

/// A definition that a file can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Candidate {
    pub place: Place,
    pub is_weak: bool,
    /// `false` in an `#if`: its file can be there without it.
    pub is_always: bool,
}

/// The definitions that the programs of a file can take, and the numbers of these programs, in order. The rest says
/// nothing about them, such as a macro.
#[derive(Debug, Default)]
pub(crate) struct Chosen {
    pub taken: Vec<(Place, Vec<u32>)>,
    left_out: Vec<Place>,
}

/// A program or a library that has a file.
#[derive(Clone, Copy, Debug)]
struct InPart<'p> {
    part: &'p Linked,
    /// When the file is in it.
    when: ConditionId,
}

/// A definition in the parts of a program.
struct Found<'p> {
    candidate: Candidate,
    parts: Vec<InPart<'p>>,
}

/// A group of files, and the definitions that they can use.
type Question = (u32, Vec<Candidate>);

/// What each program asks for.
type Links = Vec<Vec<(Number, ConditionId)>>;

/// The conditions of a file in a program, then those of the definitions: whether one of these is always there. Many
/// programs ask the same question.
type Covered = RefCell<HashMap<Vec<ConditionId>, bool>>;

impl Programs {
    /// `find` gives the files with a path: a file, and those that it includes when they are not headers.
    pub fn new(
        programs: &[Program],
        mut condition: impl FnMut(BuildWhen) -> Condition,
        find: impl Fn(&str) -> Vec<FileId>,
        unknown: HashSet<FileId>,
    ) -> Self {
        let mut conditions = Conditions::default();
        let whens = programs
            .iter()
            .map(|one| conditions.add(&condition(one.when)));
        let whens: Vec<_> = whens.collect();
        let mut numbers: HashMap<&str, Vec<Number>> = HashMap::new();
        for (program, number) in programs.iter().zip(0..) {
            numbers.entry(&program.name).or_default().push(number);
        }
        let mut find_all = |parts: &[Part]| {
            let mut found = Vec::new();
            for part in parts {
                let same_name = numbers.get(&*part.path).map_or(&[][..], Vec::as_slice);
                for &number in same_name {
                    let mut when = conditions.add(&condition(part.when));
                    if same_name.len() > 1 {
                        when = both(&mut conditions, when, whens[number as usize]);
                    }
                    found.push((number, when));
                }
            }
            found
        };
        let statics = programs.iter().map(|one| find_all(&one.static_libraries));
        let statics: Links = statics.collect();
        let shared = programs.iter().map(|one| find_all(&one.shared_libraries));
        let shared: Links = shared.collect();
        let mut found = Self {
            names: programs.iter().map(|one| one.name.clone()).collect(),
            whens,
            are_static: programs.iter().map(|one| one.is_static).collect(),
            containing: vec![Vec::new(); programs.len()],
            using: vec![Vec::new(); programs.len()],
            unknown,
            ..Self::default()
        };
        for number in 0..programs.len() as Number {
            let own = Linked {
                program: number,
                when: ConditionId::ALWAYS,
                is_exact: true,
            };
            let mut contained = close(vec![own], &[&statics], &mut conditions);
            contained[1..].sort_by_key(|one| one.program);
            let mut used = Vec::new();
            for one in &contained {
                found.containing[one.program as usize].push(number);
                for &needed in &shared[one.program as usize] {
                    add(&mut used, next(one, needed, &mut conditions));
                }
            }
            let mut used = close(used, &[&statics, &shared], &mut conditions);
            used.sort_by_key(|one| one.program);
            for one in &used {
                found.using[one.program as usize].push(number);
            }
            found.contained.push(contained);
            found.used.push(used);
        }
        for (program, number) in programs.iter().zip(0..) {
            for part in &program.files {
                let when = conditions.add(&condition(part.when));
                for id in find(&part.path) {
                    let known = found.of_file.entry(id).or_default();
                    match known.iter_mut().find(|known| known.program == number) {
                        Some(known) => {
                            let all = [known.when, when].map(|one| conditions.get(one).clone());
                            known.when = conditions.add(&Condition::any(all));
                        }
                        None => known.push(Linked {
                            program: number,
                            when,
                            is_exact: true,
                        }),
                    }
                }
            }
        }
        let mut groups: HashMap<&[Linked], u32> = HashMap::new();
        let of_file = found.of_file.iter();
        let known = of_file.filter(|(file, _)| !found.unknown.contains(file));
        let known = known.map(|(&file, own)| {
            let next = groups.len() as u32;
            (file, *groups.entry(own).or_insert(next))
        });
        found.groups = known.collect();
        found.conditions = conditions;
        found
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn name(&self, number: u32) -> &str {
        &self.names[number as usize]
    }

    /// Among some definitions, those that the programs with this file have. `None` when one of these programs has none
    /// of them: something is not known.
    pub fn choose(&self, file: FileId, candidates: Vec<Candidate>) -> Option<Arc<Chosen>> {
        let key = (*self.groups.get(&file)?, candidates);
        if let Some(known) = self.known.read().expect(NO_CRASH).get(&key) {
            return known.clone();
        }
        let found = self.find(file, &key.1).map(Arc::new);
        let mut known = self.known.write().expect(NO_CRASH);
        known.entry(key).or_insert(found).clone()
    }

    fn find(&self, file: FileId, candidates: &[Candidate]) -> Option<Chosen> {
        let own = self.of_file.get(&file)?;
        let containing = own.iter().map(|one| &self.containing[one.program as usize]);
        let mut around: Vec<Number> = containing.flatten().copied().collect();
        let mut chosen: Vec<(Place, Vec<u32>)> = Vec::new();
        let mut is_seen: HashSet<Number> = HashSet::new();
        let covered = Covered::default();
        let mut at = 0;
        while let Some(&program) = around.get(at) {
            at += 1;
            if !is_seen.insert(program) {
                continue;
            }
            let using = &self.using[program as usize];
            let is_last = self.containing[program as usize].len() == 1 && using.is_empty();
            // The programs with a static library say what it gets. It is also made for others, with its own files.
            let is_part = self.are_static[program as usize] && !is_last;
            let (places, is_sure) = self.find_in(program, file, candidates, is_part, &covered);
            if !is_sure && !is_part {
                // A shared library takes the rest from the programs that use it.
                around.extend(using);
            }
            if places.is_empty() && is_last {
                // It can't be linked like this.
                return None;
            }
            for place in places {
                match chosen.iter_mut().find(|(known, _)| *known == place) {
                    Some((_, programs)) => programs.push(program),
                    None => chosen.push((place, vec![program])),
                }
            }
        }
        for (_, programs) in &mut chosen {
            programs.sort();
        }
        let is_taken = |place: Place| chosen.iter().any(|(known, _)| *known == place);
        let places = candidates.iter().map(|one| one.place);
        let left_out = places.filter(|&place| !is_taken(place)).collect();
        (!chosen.is_empty()).then_some(Chosen {
            taken: chosen,
            left_out,
        })
    }

    /// The definitions that a program takes for a file, and whether there is one in all its builds with this file.
    /// With `is_part`, only its own files count.
    fn find_in(
        &self,
        program: Number,
        file: FileId,
        candidates: &[Candidate],
        is_part: bool,
        covered: &Covered,
    ) -> (Vec<Place>, bool) {
        let contained = &self.contained[program as usize];
        let (own, statics) = contained.split_at(1);
        let in_part = |part| {
            let mut there = Vec::new();
            for &candidate in candidates {
                let parts = self.parts_with(candidate.place.file, part);
                if !parts.is_empty() {
                    there.push(Found { candidate, parts });
                }
            }
            there
        };
        let own_parts = self.parts_with(file, contained);
        let is_covered = |found: &[Found], with_weak: bool| {
            let sure = found.iter().map(|found| (found.candidate, &found.parts));
            let sure = sure.filter(|(one, _)| one.is_always && (with_weak || !one.is_weak));
            let sure: Vec<_> = sure.flat_map(|(_, parts)| parts).collect();
            self.is_covered(program, &own_parts, &sure, covered)
        };
        let mut found = in_part(own);
        // All the files of the program are linked. A normal function then replaces the weak ones.
        if is_covered(&found, false) {
            found.retain(|found| !found.candidate.is_weak);
        } else if !is_part {
            // Another function of a library can bring the normal one with it.
            found.extend(in_part(statics));
        }
        let mut is_sure = is_covered(&found, true);
        if !is_sure && !is_part {
            found.extend(in_part(&self.used[program as usize]));
            is_sure = is_covered(&found, true);
        }
        let mut places: Vec<_> = found.iter().map(|found| found.candidate.place).collect();
        if !is_sure && !found.is_empty() {
            // In the other builds, it can be one that no known program has.
            let is_known = |file| self.of_file.contains_key(&file) && !self.unknown.contains(&file);
            let others = candidates.iter().map(|one| one.place);
            places.extend(others.filter(|place| !is_known(place.file)));
        }
        (places, is_sure)
    }

    /// Whether one of these definitions is there in all the builds where a program has a file.
    fn is_covered(
        &self,
        program: Number,
        own_parts: &[InPart],
        sure: &[&InPart],
        covered: &Covered,
    ) -> bool {
        let always = ConditionId::ALWAYS;
        if sure.is_empty() {
            return false;
        }
        let is_covered = |around: [ConditionId; 3], own_part: Option<Number>| {
            let whens = sure.iter().flat_map(|one| match own_part {
                // In the same library, both come together.
                Some(number) if number == one.part.program => [always, one.when],
                _ => [one.part.when, one.when],
            });
            let mut covered = covered.borrow_mut();
            let key: Vec<_> = around.into_iter().chain(whens).collect();
            if let Some(known) = covered.get(&key) {
                return *known;
            }
            let all = |parts: &[ConditionId]| {
                let parts = parts.iter().map(|&one| self.conditions.get(one).clone());
                Condition::all(parts)
            };
            let whens: Vec<_> = key[around.len()..].chunks(2).map(all).collect();
            let whens: Vec<_> = whens.iter().collect();
            let found = whens.contains(&&Condition::Always) || cover(&all(&around), &whens);
            covered.insert(key, found);
            found
        };
        let when = self.whens[program as usize];
        if own_parts.is_empty() {
            return is_covered([when, always, always], None);
        }
        own_parts.iter().all(|own| {
            let of_part = match own.part.is_exact {
                true => own.part.when,
                false => always,
            };
            is_covered([when, of_part, own.when], Some(own.part.program))
        })
    }

    /// Those of these programs that have a file.
    fn parts_with<'s>(&'s self, file: FileId, programs: &'s [Linked]) -> Vec<InPart<'s>> {
        let own = self.of_file.get(&file).map_or(&[][..], Vec::as_slice);
        let Some((first, others)) = programs.split_first() else {
            return Vec::new();
        };
        // The first one is apart, and the others are in order.
        let parts = own.iter().filter_map(|own| {
            let part = match first.program == own.program {
                true => first,
                false => {
                    let at = others.binary_search_by_key(&own.program, |one| one.program);
                    &others[at.ok()?]
                }
            };
            Some(InPart {
                part,
                when: own.when,
            })
        });
        parts.collect()
    }
}

impl Chosen {
    /// `false` when no program with the file takes this definition.
    pub fn can_be(&self, place: Place) -> bool {
        !self.left_out.contains(&place)
    }

    /// Whether each program still has a definition, when only some of them are kept.
    pub fn is_enough(&self, kept: &[Place]) -> bool {
        let of_kept = self.taken.iter().filter(|(place, _)| kept.contains(place));
        let known: HashSet<u32> = of_kept
            .flat_map(|(_, programs)| programs)
            .copied()
            .collect();
        let mut all = self.taken.iter().flat_map(|(_, programs)| programs);
        all.all(|program| known.contains(program))
    }

    /// Whether two of these definitions are never in the same program.
    pub fn are_apart(&self, one: Place, other: Place) -> bool {
        let (Some(one), Some(other)) = (self.programs(one), self.programs(other)) else {
            return false;
        };
        !one.iter().any(|program| other.contains(program))
    }

    /// The programs that take a definition, in order.
    pub fn programs(&self, place: Place) -> Option<&[u32]> {
        let mut list = self.taken.iter();
        let found = list.find(|(known, _)| *known == place);
        found.map(|(_, programs)| &programs[..])
    }
}

/// When two conditions are true.
fn both(conditions: &mut Conditions, one: ConditionId, other: ConditionId) -> ConditionId {
    match (one, other) {
        (ConditionId::ALWAYS, when) | (when, ConditionId::ALWAYS) => when,
        _ if one == other => one,
        _ => {
            let parts = [one, other].map(|one| conditions.get(one).clone());
            conditions.add(&Condition::all(parts))
        }
    }
}

/// Something that a library asks for.
fn next(
    one: &Linked,
    (program, when): (Number, ConditionId),
    conditions: &mut Conditions,
) -> Linked {
    let when = both(conditions, one.when, when);
    Linked {
        program,
        when,
        is_exact: one.is_exact || when == ConditionId::ALWAYS,
    }
}

/// Adds a library to a list, and gives its place when this changes something. With two conditions, only the first one
/// is kept: the library can also be there in other builds.
fn add(found: &mut Vec<Linked>, new: Linked) -> Option<usize> {
    let known = found
        .iter_mut()
        .position(|known| known.program == new.program);
    let Some(at) = known else {
        found.push(new);
        return Some(found.len() - 1);
    };
    let known = &mut found[at];
    if known.when == ConditionId::ALWAYS {
        return None;
    }
    if new.when == ConditionId::ALWAYS {
        *known = new;
        return Some(at);
    }
    let is_changed = known.is_exact && (known.when != new.when || !new.is_exact);
    known.is_exact &= !is_changed;
    is_changed.then_some(at)
}

/// Adds what each library needs, from the lists of each one.
fn close(mut found: Vec<Linked>, needed: &[&Links], conditions: &mut Conditions) -> Vec<Linked> {
    let mut left: Vec<usize> = (0..found.len()).rev().collect();
    while let Some(at) = left.pop() {
        let one = found[at];
        for list in needed {
            for &needed in &list[one.program as usize] {
                left.extend(add(&mut found, next(&one, needed, conditions)));
            }
        }
    }
    found
}
