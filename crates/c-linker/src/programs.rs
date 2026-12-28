//! Which files are linked together. A project often makes several programs, and two of them can have their own
//! function with the same name: a caller only gets the one of its program.
//!
//! As for a real linker, the files of the program come first, then its libraries, in their order.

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
    /// The names of its libraries, in the order of the linker. Those that are not in the list of programs are ignored.
    /// They are all needed for a program. For a static library, only what it asks for.
    pub libraries: Vec<Part>,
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
    /// Whether each one is also linked by somebody that is not known, in some builds.
    are_last: Vec<bool>,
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
    /// See [`Self::are_enough`].
    known_choices: RwLock<HashMap<Choice, bool>>,
    /// The numbers of [`AroundHeader`].
    headers: RwLock<HashMap<(Vec<Number>, bool), u32>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Linked {
    program: Number,
    /// It is there at least then.
    when: ConditionId,
    /// `false` when it can also be there in other builds.
    is_exact: bool,
    /// Its place in the order of the linker, when this matters.
    order: u32,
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
    /// `false` when one of the programs has none of them: something is not known.
    pub is_complete: bool,
}

/// A program or a library that has a file.
#[derive(Clone, Copy, Debug)]
struct InPart<'p> {
    part: &'p Linked,
    /// When the file is in it.
    when: ConditionId,
}

/// Some builds of a program.
struct Around<'p> {
    program: Number,
    /// Where the file that uses the name is.
    own_parts: &'p [InPart<'p>],
    /// Only those with this one.
    other: Option<InPart<'p>>,
}

/// A definition in the parts of a program.
struct Found<'p> {
    candidate: Candidate,
    parts: Vec<InPart<'p>>,
}

/// Who uses a name, and the definitions that it can be.
type Question = (Asker, Vec<Candidate>);
/// The same with those that are kept, then the others.
type Choice = (Asker, Vec<Candidate>, Vec<Candidate>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Asker {
    /// The number of a group of files.
    Group(u32),
    /// The number of some programs.
    Header(u32),
}

/// The programs of the files that include a header.
#[derive(Debug)]
pub(crate) struct AroundHeader {
    list: Vec<Number>,
    /// All of them are known.
    is_known: bool,
    /// The same for the headers with the same programs.
    number: u32,
}

/// The conditions, while the programs are read. The same ones are asked for thousands of times.
#[derive(Default)]
struct Joined {
    conditions: Conditions,
    of_builds: HashMap<BuildWhen, ConditionId>,
    both: HashMap<(ConditionId, ConditionId), ConditionId>,
}

/// What each program asks for, in order.
type Links = Vec<Vec<Needed>>;
type Needed = (Number, ConditionId, u32);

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
        let mut conditions = Joined::default();
        let whens = programs
            .iter()
            .map(|one| conditions.add(one.when, &mut condition));
        let whens: Vec<_> = whens.collect();
        let mut numbers: HashMap<&str, Vec<Number>> = HashMap::new();
        for (program, number) in programs.iter().zip(0..) {
            numbers.entry(&program.name).or_default().push(number);
        }
        let (mut statics, mut shared) = (Links::new(), Links::new());
        for program in programs {
            let (mut own_statics, mut own_shared) = (Vec::new(), Vec::new());
            for (part, order) in program.libraries.iter().zip(1..) {
                let same_name = numbers.get(&*part.path).map_or(&[][..], Vec::as_slice);
                for &number in same_name {
                    let mut when = conditions.add(part.when, &mut condition);
                    if same_name.len() > 1 {
                        when = conditions.both(when, whens[number as usize]);
                    }
                    match programs[number as usize].is_static {
                        true => own_statics.push((number, when, order)),
                        false => own_shared.push((number, when, order)),
                    }
                }
            }
            statics.push(own_statics);
            shared.push(own_shared);
        }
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
                order: 0,
            };
            let mut contained = vec![own];
            if programs[number as usize].is_static {
                contained = close(contained, &[&statics], &mut conditions);
            } else {
                for &needed in &statics[number as usize] {
                    add(&mut contained, next(&own, needed, &mut conditions));
                }
            }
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
            if used.is_empty() {
                contained.iter_mut().for_each(|one| one.order = 0);
            }
            for one in &used {
                found.using[one.program as usize].push(number);
            }
            found.contained.push(contained);
            found.used.push(used);
        }
        for (program, number) in programs.iter().zip(0..) {
            for part in &program.files {
                let when = conditions.add(part.when, &mut condition);
                for id in find(&part.path) {
                    let known = found.of_file.entry(id).or_default();
                    match known.iter_mut().find(|known| known.program == number) {
                        Some(known) => {
                            let conditions = &mut conditions.conditions;
                            let all = [known.when, when].map(|one| conditions.get(one).clone());
                            known.when = conditions.add(&Condition::any(all));
                        }
                        None => known.push(Linked {
                            program: number,
                            when,
                            is_exact: true,
                            order: 0,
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
        found.conditions = conditions.conditions;
        found.are_last = (0..programs.len() as Number)
            .map(|number| found.is_last(number))
            .collect();
        found
    }

    /// Whether something that is not known links this one, in some builds.
    fn is_last(&self, number: Number) -> bool {
        let containing = &self.containing[number as usize];
        if !self.are_static[number as usize] {
            return self.using[number as usize].is_empty();
        }
        let programs = containing.iter().chain(&self.using[number as usize]);
        let mut whens: Vec<[ConditionId; 2]> = Vec::new();
        for &program in programs.filter(|&&program| !self.are_static[program as usize]) {
            let lists = [&self.contained, &self.used].map(|lists| &lists[program as usize]);
            let mut lists = lists.into_iter().flatten();
            if let Some(part) = lists.find(|one| one.program == number) {
                whens.push([self.whens[program as usize], part.when]);
            }
        }
        whens.sort();
        whens.dedup();
        let whens = whens.iter().map(|parts| self.all_of(parts));
        let whens: Vec<_> = whens.collect();
        !cover(
            self.conditions.get(self.whens[number as usize]),
            &whens.iter().collect::<Vec<_>>(),
        )
    }

    fn all_of(&self, parts: &[ConditionId]) -> Condition {
        Condition::all(parts.iter().map(|&one| self.conditions.get(one).clone()))
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn name(&self, number: u32) -> &str {
        &self.names[number as usize]
    }

    /// Whether no program has both files. `false` when some programs of one of them are not known.
    pub fn have_no_common(&self, one: FileId, other: FileId) -> bool {
        if self.unknown.contains(&one) || self.unknown.contains(&other) {
            return false;
        }
        let own: HashSet<Number> = self.programs_of(one).collect();
        let mut others = self.programs_of(other).peekable();
        let are_known = !own.is_empty() && others.peek().is_some();
        are_known && others.all(|other| !own.contains(&other))
    }

    /// Among some definitions, those that the programs with this file have.
    pub fn choose(&self, file: FileId, candidates: Vec<Candidate>) -> Option<Arc<Chosen>> {
        let key = (Asker::Group(*self.groups.get(&file)?), candidates);
        self.known_or(key, |candidates| {
            let around = self.programs_of(file).collect();
            self.find(Some(file), around, true, candidates)
        })
    }

    /// The same for a header.
    pub fn choose_for(
        &self,
        header: &AroundHeader,
        candidates: Vec<Candidate>,
    ) -> Option<Arc<Chosen>> {
        let key = (Asker::Header(header.number), candidates);
        self.known_or(key, |candidates| {
            self.find(None, header.list.clone(), header.is_known, candidates)
        })
    }

    fn known_or(
        &self,
        key: Question,
        find: impl FnOnce(&[Candidate]) -> Option<Chosen>,
    ) -> Option<Arc<Chosen>> {
        if let Some(known) = self.known.read().expect(NO_CRASH).get(&key) {
            return known.clone();
        }
        let found = find(&key.1).map(Arc::new);
        let mut known = self.known.write().expect(NO_CRASH);
        known.entry(key).or_insert(found).clone()
    }

    /// Whether some definitions are there each time that one of the others is, in all the programs of a file. `header`
    /// is given when it is a header.
    pub fn are_enough(
        &self,
        file: FileId,
        header: Option<&AroundHeader>,
        kept: Vec<Candidate>,
        others: Vec<Candidate>,
    ) -> bool {
        let asker = match (header, self.groups.get(&file)) {
            (Some(header), _) => Asker::Header(header.number),
            (None, Some(group)) => Asker::Group(*group),
            (None, None) => return true,
        };
        let key = (asker, kept, others);
        if let Some(known) = self.known_choices.read().expect(NO_CRASH).get(&key) {
            return *known;
        }
        let around: HashSet<Number> = match header {
            Some(header) => header.list.iter().copied().collect(),
            None => self.programs_of(file).collect(),
        };
        let file = header.is_none().then_some(file);
        let parts = self.parts_of(file, key.1.iter().chain(&key.2));
        let covered = Covered::default();
        let mut same = HashSet::new();
        let is_enough = |program: Number| {
            let is_part = self.are_static[program as usize] && !self.are_last[program as usize];
            is_part
                || !same.insert(self.key(program, &parts, is_part))
                || self.is_enough_in(program, file, &key.1, &key.2, &covered)
        };
        let found = around.into_iter().all(is_enough);
        let mut known = self.known_choices.write().expect(NO_CRASH);
        *known.entry(key).or_insert(found)
    }

    fn is_enough_in(
        &self,
        program: Number,
        file: Option<FileId>,
        kept: &[Candidate],
        others: &[Candidate],
        covered: &Covered,
    ) -> bool {
        let contained = &self.contained[program as usize];
        let used = &self.used[program as usize];
        let all_parts = |one: &Candidate| {
            let mut parts = self.parts_with(one.place.file, contained);
            parts.extend(self.parts_with(one.place.file, used));
            parts
        };
        let sure = kept.iter().filter(|one| one.is_always);
        let sure: Vec<_> = sure.flat_map(all_parts).collect();
        let sure: Vec<_> = sure.iter().collect();
        let own_parts = file.map(|file| self.parts_with(file, contained));
        let own_parts = own_parts.unwrap_or_default();
        others.iter().flat_map(all_parts).all(|other| {
            let around = Around {
                program,
                own_parts: &own_parts,
                other: Some(other),
            };
            self.is_covered(&around, &sure, covered)
        })
    }

    /// The programs and the libraries that have one of these files, in order.
    fn parts_of<'c>(
        &self,
        file: Option<FileId>,
        candidates: impl Iterator<Item = &'c Candidate>,
    ) -> Vec<Number> {
        let files = candidates.map(|one| one.place.file).chain(file);
        let parts = files.filter_map(|file| self.of_file.get(&file)).flatten();
        let mut parts: Vec<Number> = parts.map(|one| one.program).collect();
        parts.sort();
        parts.dedup();
        parts
    }

    /// The programs that contain a file, some of them several times.
    fn programs_of(&self, file: FileId) -> impl Iterator<Item = Number> {
        let own = self.of_file.get(&file).into_iter().flatten();
        let containing = own.flat_map(|one| &self.containing[one.program as usize]);
        containing.copied()
    }

    /// The programs of a header, from the `.c` files that include it.
    pub fn around_header(&self, files: impl Iterator<Item = FileId>) -> AroundHeader {
        let (mut groups, mut list) = (HashSet::new(), HashSet::new());
        let mut is_known = true;
        for file in files {
            match self.groups.get(&file) {
                // The files of a group have the same programs.
                Some(group) if groups.insert(*group) => list.extend(self.programs_of(file)),
                Some(_) => {}
                None => is_known = false,
            }
        }
        let mut list: Vec<_> = list.into_iter().collect();
        list.sort();
        let mut headers = self.headers.write().expect(NO_CRASH);
        let next = headers.len() as u32;
        let number = *headers.entry((list.clone(), is_known)).or_insert(next);
        AroundHeader {
            list,
            is_known,
            number,
        }
    }

    /// `file` is not given for a header.
    fn find(
        &self,
        file: Option<FileId>,
        mut around: Vec<Number>,
        mut is_complete: bool,
        candidates: &[Candidate],
    ) -> Option<Chosen> {
        let mut chosen: Vec<(Place, Vec<u32>)> = Vec::new();
        let mut is_seen: HashSet<Number> = HashSet::new();
        let covered = Covered::default();
        // Hundreds of programs can have the same libraries. Only those with one of these files matter.
        let parts = self.parts_of(file, candidates.iter());
        let mut same: HashMap<Vec<Option<Linked>>, (Vec<Place>, bool)> = HashMap::new();
        let mut at = 0;
        while let Some(&program) = around.get(at) {
            at += 1;
            if !is_seen.insert(program) {
                continue;
            }
            let using = &self.using[program as usize];
            let is_last = self.are_last[program as usize];
            // The programs with a static library say what it gets. It is also made for others, with its own files.
            let is_part = self.are_static[program as usize] && !is_last;
            let key = self.key(program, &parts, is_part);
            let known = same
                .entry(key)
                .or_insert_with(|| self.find_in(program, file, candidates, is_part, &covered));
            let (places, is_sure) = &*known;
            if !is_sure && !is_part {
                // A shared library takes the rest from the programs that use it.
                around.extend(using);
            }
            // It can't be linked like this.
            is_complete &= !places.is_empty() || !is_last;
            for &place in places {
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
        let left_out = places.filter(|&place| is_complete && !is_taken(place));
        let left_out = left_out.collect();
        (!chosen.is_empty()).then_some(Chosen {
            taken: chosen,
            left_out,
            is_complete,
        })
    }

    /// All that matters in a program, when only some libraries have the files.
    fn key(&self, program: Number, parts: &[Number], is_part: bool) -> Vec<Option<Linked>> {
        let own = Linked {
            // The only one with its own files is the one that has some of these.
            program: if parts.contains(&program) {
                program
            } else {
                Number::MAX
            },
            when: self.whens[program as usize],
            is_exact: is_part,
            order: 0,
        };
        let mut key = vec![Some(own)];
        for list in [&self.contained, &self.used] {
            let list = &list[program as usize];
            let is_own = |one: &&Linked| one.program == program;
            // The first one can be the program itself, which is not in the order.
            let start = list.iter().take_while(is_own).count();
            let find = |part: &Number| {
                let at = list[start..].binary_search_by_key(part, |one| one.program);
                at.ok().map(|at| list[start + at])
            };
            key.extend(parts.iter().map(find));
        }
        key
    }

    /// The definitions that a program takes for a file, and whether there is one in all its builds with this file.
    /// With `is_part`, only its own files count.
    fn find_in(
        &self,
        program: Number,
        file: Option<FileId>,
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
        let own_parts = file.map(|file| self.parts_with(file, contained));
        let own_parts = own_parts.unwrap_or_default();
        let is_covered = |found: &[Found], with_weak: bool| {
            let sure = found.iter().map(|found| (found.candidate, &found.parts));
            let sure = sure.filter(|(one, _)| one.is_always && (with_weak || !one.is_weak));
            let sure: Vec<_> = sure.flat_map(|(_, parts)| parts).collect();
            let around = Around {
                program,
                own_parts: &own_parts,
                other: None,
            };
            self.is_covered(&around, &sure, covered)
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
        if !is_part {
            // A shared library only hides the static ones that come after it.
            let parts = found.iter().flat_map(|found| &found.parts);
            let last = parts.map(|part| part.part.order).max();
            let last = last.filter(|_| is_sure);
            let mut shared = in_part(&self.used[program as usize]);
            for found in &mut shared {
                let is_before = |part: &InPart| last.is_none_or(|last| part.part.order < last);
                found.parts.retain(is_before);
            }
            shared.retain(|found| !found.parts.is_empty());
            found.extend(shared);
            is_sure = is_sure || is_covered(&found, true);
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

    /// Whether one of these definitions is there in all these builds.
    fn is_covered(&self, around: &Around, sure: &[&InPart], covered: &Covered) -> bool {
        let always = ConditionId::ALWAYS;
        if sure.is_empty() {
            return false;
        }
        // `inside` is the library of who uses it: what is in the same one comes together.
        let is_covered = |own: [ConditionId; 2], inside: Option<Number>| {
            let other = around.other;
            let of_other = other.map_or([always; 2], |other| [other.part.when, other.when]);
            let known = [self.whens[around.program as usize], own[0], own[1]];
            let known = known.into_iter().chain(of_other);
            let inside = [inside, other.map(|other| other.part.program)];
            let whens =
                sure.iter()
                    .flat_map(|one| match inside.contains(&Some(one.part.program)) {
                        true => [always, one.when],
                        false => [one.part.when, one.when],
                    });
            let mut covered = covered.borrow_mut();
            let key: Vec<_> = known.chain(whens).collect();
            if let Some(known) = covered.get(&key) {
                return *known;
            }
            let (known, whens) = key.split_at(5);
            let whens: Vec<_> = whens.chunks(2).map(|parts| self.all_of(parts)).collect();
            let whens: Vec<_> = whens.iter().collect();
            let found = whens.contains(&&Condition::Always) || cover(&self.all_of(known), &whens);
            covered.insert(key, found);
            found
        };
        if around.own_parts.is_empty() {
            return is_covered([always; 2], None);
        }
        around.own_parts.iter().all(|own| {
            let of_part = match own.part.is_exact {
                true => own.part.when,
                false => always,
            };
            is_covered([of_part, own.when], Some(own.part.program))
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

    /// Whether two of these definitions are never in the same program.
    pub fn are_apart(&self, one: Place, other: Place) -> bool {
        if !self.is_complete {
            return false;
        }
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

impl Joined {
    fn add(
        &mut self,
        when: BuildWhen,
        condition: &mut impl FnMut(BuildWhen) -> Condition,
    ) -> ConditionId {
        // It is another one each time.
        if when == BuildWhen::Sometimes {
            return self.conditions.add(&condition(when));
        }
        let known = self.of_builds.entry(when);
        *known.or_insert_with(|| self.conditions.add(&condition(when)))
    }

    /// When two conditions are true.
    fn both(&mut self, one: ConditionId, other: ConditionId) -> ConditionId {
        match (one, other) {
            (ConditionId::ALWAYS, when) | (when, ConditionId::ALWAYS) => when,
            _ if one == other => one,
            _ => *self.both.entry((one, other)).or_insert_with(|| {
                let parts = [one, other].map(|one| self.conditions.get(one).clone());
                self.conditions.add(&Condition::all(parts))
            }),
        }
    }
}

/// Something that a library asks for.
fn next(one: &Linked, (program, when, order): Needed, conditions: &mut Joined) -> Linked {
    let when = conditions.both(one.when, when);
    Linked {
        program,
        when,
        is_exact: one.is_exact || when == ConditionId::ALWAYS,
        // What a library needs is at the place of this library.
        order: if one.order == 0 { order } else { one.order },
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
fn close(mut found: Vec<Linked>, needed: &[&Links], conditions: &mut Joined) -> Vec<Linked> {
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
