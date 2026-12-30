//! Which `#include`s of a file are useful.

use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use c_parser::{Condition, HeaderId, Includes, Seen, UseKind, is_header};

use crate::file::{Declared, Kind};
use crate::logic;
use crate::names::NameId;
use crate::project::{FileId, Place, Project};
use crate::view::{LinkKind, View};

/// How many files that include a header are looked at, to know what they need.
const MAX_USERS: usize = 500;

/// Whether an `#include` is useful.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Usefulness {
    /// The file uses something that the header declares, or defines it, or the header is a part of
    /// its code.
    Used,
    /// The header can be useful, but it is not sure: the file uses a field that several
    /// structures have, the header changes something without giving a name, it can also be another
    /// one, or not all the files that include this one can be looked at.
    CantTell,
    /// The file only uses headers that this one includes, and nothing else gives them.
    ForItsIncludes,
    /// The file is a header that doesn't use it, but some files that include it rely on it.
    ForOthers,
    /// Everything works without it, as long as [`IncludeUse::if_stays`] is there.
    Useless,
    /// The same, but a comment says to keep it: `// IWYU pragma: keep`.
    Kept,
    /// The header is not in the project.
    Outside,
}

/// What an `#include` is good for.
#[derive(Clone, Debug)]
pub struct IncludeUse {
    /// The offset of the `#include`.
    pub start: usize,
    pub usefulness: Usefulness,
    /// The names that need it, in the order of the project. For [`Usefulness::ForItsIncludes`],
    /// they come from the headers that it includes.
    pub names: Vec<NameId>,
    /// The headers that contain them, for [`Usefulness::ForItsIncludes`]. For
    /// [`Usefulness::ForOthers`], the first file found that relies on it.
    pub from: Vec<FileId>,
    /// For [`Usefulness::Useless`], the other `#include`s that give the same things, and that have to stay
    /// then: where they start, in the order of the file.
    pub if_stays: Vec<usize>,
}

/// An `#include` line.
struct Line<'p> {
    /// The file that contains it.
    from: FileId,
    start: usize,
    condition: &'p Condition,
    /// A comment says so.
    is_kept: bool,
    /// It can also be a header that is not in the project.
    is_doubtful: bool,
    /// The headers it can be.
    headers: Vec<FileId>,
    /// All those that it gives, except through the file itself.
    seen: Seen,
    /// Those that it always gives: there is no condition on the way, and no choice.
    sure: OnceCell<HashSet<FileId>>,
}

/// For each line, a name that a file which includes this one only gets through it, and this file.
struct Others {
    /// From the header itself.
    own: Vec<Option<(NameId, FileId)>>,
    /// From what the header includes.
    included: Vec<Option<(NameId, FileId)>>,
    /// Whether all the files were looked at.
    is_complete: bool,
}

/// The names that each header gives, and whether it is sure.
#[derive(Default)]
struct Given {
    names: HashMap<FileId, HashMap<NameId, bool>>,
}

impl Given {
    fn add(&mut self, file: FileId, name: NameId, is_sure: bool) {
        *self.names.entry(file).or_default().entry(name).or_default() |= is_sure;
    }

    fn names(&self, file: FileId, is_sure: bool) -> impl Iterator<Item = NameId> {
        let names = self.names.get(&file).into_iter().flatten();
        names.filter_map(move |(&name, &sure)| (sure == is_sure).then_some(name))
    }
}

impl<'p> Line<'p> {
    fn answer(&self, usefulness: Usefulness) -> IncludeUse {
        IncludeUse {
            start: self.start,
            usefulness,
            names: Vec::new(),
            from: Vec::new(),
            if_stays: Vec::new(),
        }
    }

    fn gives(&self, project: &Project, file: FileId) -> bool {
        let header = project.header_of(file);
        let is_seen = |header: HeaderId| self.seen.contains(header);
        self.headers.contains(&file) || header.is_some_and(is_seen)
    }

    fn always_gives(&self, project: &Project, file: FileId) -> bool {
        let find = || {
            let mut found = HashSet::new();
            let mut left = Vec::new();
            let mut add = |headers: &[FileId], left: &mut Vec<FileId>| {
                if let &[header] = headers
                    && header != self.from
                    && found.insert(header)
                {
                    left.push(header);
                }
            };
            add(&self.headers, &mut left);
            while let Some(file) = left.pop() {
                for (condition, headers) in project.included_in(file) {
                    if *condition == Condition::Always {
                        add(&headers, &mut left);
                    }
                }
            }
            found
        };
        self.sure.get_or_init(find).contains(&file)
    }

    /// All the headers that it gives, directly or not.
    fn given(&self, project: &Project) -> Vec<FileId> {
        let files = self.seen.iter();
        let files = files.filter_map(|header| project.file_of(header));
        files.collect()
    }
}

/// Whether another line always gives a header when this one is there.
fn is_in_another<'p>(
    project: &'p Project,
    lines: &[Line<'p>],
    number: usize,
    file: FileId,
) -> bool {
    let line = &lines[number];
    let others = lines.iter().enumerate();
    let others = others.filter(|(other, line)| {
        *other != number && line.gives(project, file) && line.always_gives(project, file)
    });
    let others: Vec<_> = others.map(|(_, line)| line.condition).collect();
    !others.is_empty() && logic::cover(line.condition, &others)
}

/// Anyone can write `struct queue;`: it doesn't need a header.
fn is_only_named(declared: &Declared) -> bool {
    declared.is_tag() && !declared.is_defined()
}

impl<'p> View<'p> {
    /// What each `#include` of the file is good for, in the order of the file.
    pub fn include_uses(&self) -> Vec<IncludeUse> {
        self.include_uses_until(&|| false).unwrap_or_default()
    }

    /// The same, or `None` once `is_cancelled`: all the files that include a header are looked at, and it can take
    /// seconds.
    pub fn include_uses_until(&self, is_cancelled: &dyn Fn() -> bool) -> Option<Vec<IncludeUse>> {
        let lines = self.lines();
        let mut given = Given::default();
        self.add_names(&mut given);
        self.add_fields(&mut given);
        self.add_own_macros(&lines, &mut given);
        self.add_defined(&mut given);
        self.add_needs(&lines, &mut given);
        self.add_defaults(&lines, &mut given);
        let mut answers: Vec<_> = lines
            .iter()
            .map(|line| self.own_use(line, &given))
            .collect();
        let is_asked: Vec<_> = answers.iter().map(Option::is_none).collect();
        let others = self.needed_by_others(&lines, &is_asked, is_cancelled)?;
        for (number, answer) in answers.iter_mut().enumerate() {
            answer.get_or_insert_with(|| self.other_use(&lines, number, &given, &others));
        }
        let mut answers: Vec<_> = answers.into_iter().flatten().collect();
        self.add_pairs(&lines, &given, &mut answers);
        Some(answers)
    }

    /// What a line is good for, when the file uses the header itself.
    fn own_use(&self, line: &Line, given: &Given) -> Option<IncludeUse> {
        if line.headers.is_empty() {
            return Some(line.answer(Usefulness::Outside));
        }
        let names = |is_sure| {
            let names = line.headers.iter();
            let names = names.flat_map(|&file| given.names(file, is_sure));
            names.collect::<BTreeSet<_>>()
        };
        let mut names = [
            (Usefulness::Used, names(true)),
            (Usefulness::CantTell, names(false)),
        ]
        .into_iter();
        if let Some((usefulness, names)) = names.find(|(_, names)| !names.is_empty()) {
            return Some(IncludeUse {
                names: names.into_iter().collect(),
                ..line.answer(usefulness)
            });
        }
        self.is_code(line).then(|| line.answer(Usefulness::Used))
    }

    /// What a line is good for, when the file doesn't use the header itself.
    fn other_use(
        &self,
        lines: &[Line<'p>],
        number: usize,
        given: &Given,
        others: &Others,
    ) -> IncludeUse {
        let project = self.project();
        let line = &lines[number];
        let for_others = |(name, user)| IncludeUse {
            names: vec![name],
            from: vec![user],
            ..line.answer(Usefulness::ForOthers)
        };
        if let Some(need) = others.own[number] {
            return for_others(need);
        }
        // What another `#include` gives doesn't need this one.
        let from = given.names.keys().copied();
        let from = from.filter(|&file| {
            line.gives(project, file) && !is_in_another(project, lines, number, file)
        });
        let mut from: Vec<_> = from.collect();
        from.sort();
        if !from.is_empty() {
            let names = from
                .iter()
                .flat_map(|file| given.names[file].keys().copied());
            let names: BTreeSet<_> = names.collect();
            return IncludeUse {
                names: names.into_iter().collect(),
                from,
                ..line.answer(Usefulness::ForItsIncludes)
            };
        }
        if let Some(need) = others.included[number] {
            return for_others(need);
        }
        let mut headers = line.headers.iter();
        let is_sure = others.is_complete
            && !line.is_doubtful
            && !headers.any(|&file| project.sets_the_system(file))
            && !self.does_more(lines, number);
        line.answer(match is_sure {
            true if line.is_kept => Usefulness::Kept,
            true => Usefulness::Useless,
            false => Usefulness::CantTell,
        })
    }

    fn lines(&self) -> Vec<Line<'p>> {
        let project = self.project();
        let own = project.header_of(self.id());
        let includes = self.file().includes().iter();
        let included = self.file().included.iter();
        // Those of `-include` are not lines.
        let lines = includes
            .zip(included)
            .filter(|(include, _)| !include.is_given);
        let lines = lines.map(|(include, included)| {
            let is_exact = included.possible.is_exact;
            let headers = self.include_at(include.start);
            let headers = headers.map_or(Vec::new(), |(_, headers)| headers);
            let headers = headers.into_iter().map(|(header, _)| header).collect();
            // The same choices as in this file, for the headers that can be several ones.
            let alone = Includes {
                path: self.file().includes.path.clone(),
                list: vec![include.clone()],
                ..Includes::default()
            };
            let headers_of = project.headers();
            let seen = match own {
                Some(own) => headers_of.seen_without(&alone, own),
                None => headers_of.seen_from(&alone),
            };
            Line {
                from: self.id(),
                start: include.start,
                condition: project.condition_at(self.id(), include.start),
                is_kept: include.is_kept,
                is_doubtful: included.possible.can_be_missing
                    || (include.is_from_system() && !is_exact),
                headers,
                seen,
                sure: OnceCell::new(),
            }
        });
        lines.collect()
    }

    /// Whether the content of what is included is a part of the code of this file: it is in the
    /// middle of something, or it is not a real header.
    fn is_code(&self, line: &Line) -> bool {
        let is_code = |&file: &FileId| !is_header(self.project().file(file).path());
        let mut declared = self.file().declared().iter();
        line.headers.iter().any(is_code)
            || declared.any(|one| one.kind != Kind::Macro && one.range().contains(&line.start))
    }

    /// Whether a line does something that no name of the file shows: only its headers have a
    /// `#pragma`, remove a macro, or give the content of a type.
    fn does_more(&self, lines: &[Line<'p>], number: usize) -> bool {
        let project = self.project();
        let mut given = lines[number].given(project).into_iter();
        given.any(|file| {
            let content = project.file(file);
            let sees = |user: &FileId| *user == self.id() || self.sees(*user);
            let is_used = |name: NameId| {
                let mut users = project.used_in(name).iter();
                users.any(|user| *user != file && sees(user))
            };
            let does_more = content.acts_alone
                || content.undefined.iter().any(|&(name, _)| is_used(name))
                || self.needs_content(file);
            does_more && !is_in_another(project, lines, number, file)
        })
    }

    /// Whether the file uses something made with a type whose content is in this header: `p` in
    /// `sizeof(*p)`, for `extern struct s *p;` in another one.
    fn needs_content(&self, header: FileId) -> bool {
        let project = self.project();
        let types = project.file(header).declared().iter();
        let mut types = types.filter(|one| one.is_tag() && one.is_defined());
        types.any(|one| {
            let mut users = project.used_in(one.name()).iter();
            users.any(|&user| {
                user != header && user != self.id() && self.sees(user) && {
                    let mut all = project.file(user).declared().iter();
                    all.any(|made| {
                        let is_with_content =
                            matches!(made.kind, Kind::Variable | Kind::Typedef | Kind::Macro);
                        is_with_content
                            && project
                                .used_in(made.name())
                                .binary_search(&self.id())
                                .is_ok()
                            && project.uses_inside(user, made.range(), one.name())
                    })
                }
            })
        })
    }

    /// When two lines give the same thing, one of them has to stay.
    fn add_pairs(&self, lines: &[Line<'p>], given: &Given, answers: &mut [IncludeUse]) {
        let project = self.project();
        // The same header twice.
        for number in 1..lines.len() {
            let line = &lines[number];
            let is_same = |other: &&Line| {
                line.headers == other.headers && logic::cover(line.condition, &[other.condition])
            };
            let is_guarded = |file: &FileId| project.file(*file).is_guarded;
            let is_alone = line.headers.len() == 1 && line.headers.iter().all(is_guarded);
            let same = lines[..number].iter().find(is_same).filter(|_| is_alone);
            if let Some(same) = same {
                let is_useless = matches!(
                    answers[number].usefulness,
                    Usefulness::Used | Usefulness::Useless | Usefulness::ForItsIncludes
                );
                if is_useless && !line.is_kept {
                    answers[number] = IncludeUse {
                        if_stays: vec![same.start],
                        ..line.answer(Usefulness::Useless)
                    };
                }
            }
        }
        let is_useless = |one: &IncludeUse| one.usefulness == Usefulness::Useless;
        let useless: Vec<_> = answers.iter().map(is_useless).collect();
        for number in 0..lines.len() {
            if !useless[number] || !answers[number].if_stays.is_empty() {
                continue;
            }
            let needed = given.names.keys().copied();
            let needed = needed.filter(|&file| lines[number].gives(project, file));
            // For each file, the other lines that give it, when all of them are useless too.
            let others = needed.filter_map(|file| {
                let lines = lines.iter().enumerate();
                let others =
                    lines.filter(|(other, line)| *other != number && line.gives(project, file));
                let others: Vec<_> = others.map(|(other, _)| other).collect();
                others.iter().all(|&other| useless[other]).then_some(others)
            });
            let mut others: Vec<_> = others.filter(|others| !others.is_empty()).collect();
            // First the files that only one line gives: this line can also give the others.
            others.sort_by(|one, other| (one.len(), one).cmp(&(other.len(), other)));
            let mut stay: Vec<usize> = Vec::new();
            for others in others {
                if !others.iter().any(|other| stay.contains(other)) {
                    stay.push(others[0]);
                }
            }
            stay.sort_unstable();
            answers[number].if_stays = stay.into_iter().map(|line| lines[line].start).collect();
        }
    }

    /// What the files that include this one only get through each line of this file. `is_asked` says
    /// which lines matter.
    fn needed_by_others(
        &self,
        lines: &[Line<'p>],
        is_asked: &[bool],
        is_cancelled: &dyn Fn() -> bool,
    ) -> Option<Others> {
        let project = self.project();
        let mut others = Others {
            own: vec![None; lines.len()],
            included: vec![None; lines.len()],
            is_complete: true,
        };
        let Some(own) = project.header_of(self.id()) else {
            return Some(others);
        };
        others.is_complete = !project.is_seen_by_others(self.id());
        let mut lines_of: HashMap<FileId, Vec<usize>> = HashMap::new();
        for (number, line) in lines.iter().enumerate().filter(|(at, _)| is_asked[*at]) {
            for file in line.given(project) {
                lines_of.entry(file).or_default().push(number);
            }
        }
        // Whether a header only comes from this line.
        let mut is_only_here = HashMap::new();
        for (count, user) in self.includers().enumerate() {
            let mut answers = others.own.iter().zip(is_asked);
            if answers.all(|(found, is_asked)| found.is_some() || !is_asked) {
                break;
            }
            if is_cancelled() {
                return None;
            }
            if count == MAX_USERS {
                others.is_complete = false;
                break;
            }
            if !project.seen_from(user).contains(own) {
                continue;
            }
            let has = project
                .headers()
                .seen_without(&project.file(user).includes, own);
            let is_missing = |file: FileId| {
                file != user && !project.header_of(file).is_some_and(|id| has.contains(id))
            };
            let missing = lines_of.keys().copied().filter(|&file| is_missing(file));
            let missing: HashSet<_> = missing.collect();
            if missing.is_empty() {
                continue;
            }
            for (name, file) in View::new(project, user).names_from(&missing) {
                for &number in &lines_of[&file] {
                    let is_here = is_only_here
                        .entry((number, file))
                        .or_insert_with(|| !is_in_another(project, lines, number, file));
                    let found = if lines[number].headers.contains(&file) {
                        &mut others.own[number]
                    } else {
                        &mut others.included[number]
                    };
                    if *is_here && found.is_none() {
                        *found = Some((name, user));
                    }
                }
            }
        }
        Some(others)
    }

    /// The files that include this one, directly or not, the closest first.
    pub fn includers(&self) -> impl Iterator<Item = FileId> {
        let project = self.project();
        let mut known = HashSet::from([self.id()]);
        let mut left = VecDeque::from([self.id()]);
        std::iter::from_fn(move || {
            let file = left.pop_front()?;
            for &(from, _) in project.included_by(file) {
                if known.insert(from) {
                    left.push_back(from);
                }
            }
            Some(file)
        })
        .skip(1)
    }

    /// The names of these files that this one uses.
    fn names_from(&self, files: &HashSet<FileId>) -> Vec<(NameId, FileId)> {
        let project = self.project();
        let mut known = HashSet::new();
        let mut found = Vec::new();
        for used in self.file().uses() {
            let declared = project.declared_as(used.name()).iter();
            let mut useful = declared.filter(|place| !is_only_named(project.declared(**place)));
            if used.is_local() || !useful.any(|place| files.contains(&place.file)) {
                continue;
            }
            let links = self.links(used);
            let Some(links) = links.filter(|links| links.kind != LinkKind::CantTell) else {
                continue;
            };
            let list = links.list.iter().map(|link| link.place);
            let places = list.chain(links.declared.iter().copied());
            let places = places.filter(|place| files.contains(&place.file));
            let names = places.map(|place| (used.name(), place.file));
            found.extend(names.filter(|one| known.insert(*one)));
        }
        found
    }

    /// The names used in the file.
    fn add_names(&self, given: &mut Given) {
        for used in self.file().uses() {
            if used.kind == UseKind::FieldCall {
                continue;
            }
            let Some(links) = self.links(used) else {
                continue;
            };
            let list = links.list.iter().map(|link| link.place);
            for place in list.chain(links.declared.iter().copied()) {
                let is_useful = !is_only_named(self.project().declared(place));
                if is_useful && place.file != self.id() && self.sees(place.file) {
                    given.add(place.file, used.name(), links.kind != LinkKind::CantTell);
                }
            }
        }
    }

    /// The fields used in the file. When several headers have a structure with this field, it can
    /// be any of them.
    fn add_fields(&self, given: &mut Given) {
        let project = self.project();
        for &field in &self.file().fields {
            let files = project.with_field(field);
            if files.binary_search(&self.id()).is_ok() {
                continue;
            }
            let files: Vec<_> = files.iter().filter(|&&file| self.sees(file)).collect();
            for &&file in &files {
                given.add(file, field, files.len() == 1);
            }
        }
    }

    /// The macros that the file defines for a header: `#define NAME a`, then `#include "list.h"`.
    fn add_own_macros(&self, lines: &[Line<'p>], given: &mut Given) {
        let project = self.project();
        let macros = self.file().declared().iter();
        for one in macros.filter(|one| one.kind == Kind::Macro) {
            for &user in project.used_in(one.name()) {
                let mut after = lines.iter().filter(|line| line.start > one.start());
                if user != self.id() && after.any(|line| line.gives(project, user)) {
                    given.add(user, one.name(), true);
                }
            }
        }
    }

    /// The macros of a header that another one only defines when nothing did it before.
    fn add_defaults(&self, lines: &[Line<'p>], given: &mut Given) {
        let project = self.project();
        let value = |place: Place| project.declared(place).value;
        for (number, line) in lines.iter().enumerate() {
            for file in line.given(project) {
                for &name in &project.needs(file).defaults {
                    let all = project.declared_as(name);
                    for place in all {
                        let mut own = all.iter().filter(|own| own.file == file);
                        let is_first = project.declared(*place).kind == Kind::Macro
                            && place.file != file
                            && own.any(|own| value(*own) != value(*place))
                            && !line.gives(project, place.file);
                        let mut others = lines.iter().enumerate();
                        let is_given = is_first
                            && others.any(|(other, line)| {
                                other != number && line.gives(project, place.file)
                            });
                        if is_given {
                            given.add(place.file, name, true);
                        }
                    }
                }
            }
        }
    }

    /// The headers that declare what the file defines: `queue.h` for `queue.c`.
    fn add_defined(&self, given: &mut Given) {
        let project = self.project();
        for one in self.file().declared() {
            let is_shared = one.is_defined() && !one.is_static();
            if !is_shared || !matches!(one.kind, Kind::Function | Kind::Variable) {
                continue;
            }
            for place in project.declared_as(one.name()) {
                let is_known = place.file != self.id() && !project.declared(*place).is_defined();
                if is_known && self.sees(place.file) {
                    given.add(place.file, one.name(), true);
                }
            }
        }
    }

    /// What the headers of one line need from those of another line, because they don't include it
    /// themselves.
    fn add_needs(&self, lines: &[Line<'p>], given: &mut Given) {
        let project = self.project();
        for (number, line) in lines.iter().enumerate() {
            let mut needs = HashSet::new();
            for file in line.given(project) {
                needs.extend(project.needs(file).names.iter().copied());
            }
            for name in needs {
                let mut places = project.declared_as(name).iter();
                if places.any(|place| line.gives(project, place.file)) {
                    continue;
                }
                for place in project.declared_as(name) {
                    if is_only_named(project.declared(*place)) {
                        continue;
                    }
                    let mut others = lines.iter().enumerate();
                    let is_in_other = others
                        .any(|(other, line)| other != number && line.gives(project, place.file));
                    if is_in_other {
                        given.add(place.file, name, true);
                    }
                }
            }
        }
    }
}
