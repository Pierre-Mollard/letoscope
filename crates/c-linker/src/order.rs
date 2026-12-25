//! The definitions of a macro that are still there at a place, when the order of the lines
//! decides it: `#define`, `#undef` and `#include`, also in the headers.
//!
//! The lines are read again in the order of the compiler, but only in the files that lead to a
//! definition of the macro or to an `#undef`.

use std::collections::HashMap;
use std::rc::Rc;

use c_parser::{Condition, HeaderId, Seen};

use crate::condition::ConditionId;
use crate::logic::{are_opposite, can_be_true, cover, replace_test, tests};
use crate::names::NameId;
use crate::project::{FileId, Files, Place, Project};

/// With more definitions than this, they are not compared with each other.
const MAX_ACTIVE: usize = 40;

/// Beyond these numbers, it is given up: the files read, and the parts of a condition.
const MAX_READ: usize = 600;
const MAX_PARTS: usize = 40;

/// Beyond this, a header can be read again for nothing: it is faster than a long condition.
const MAX_KNOWN_PARTS: usize = 12;

/// The start of a test, in a condition, whose result is which header an `#include` is.
pub(crate) const CHOICE: char = '@';

/// What is known at a place.
#[derive(Debug, Default)]
pub(crate) struct Active {
    /// The definitions, and when each one is there.
    pub macros: Vec<(Place, Condition)>,
    /// `false` when the order isn't known: another definition is possible, or none.
    pub is_sure: bool,
}

/// The conditions are shared: they are long, and rarely change from a line to the next one.
type Macros = Vec<(Place, Rc<Condition>)>;

/// When each header with a guard was already read.
type Known = HashMap<FileId, Rc<Condition>>;

struct Reading<'p> {
    project: &'p Project,
    name: NameId,
    text: &'p str,
    /// The condition of the place.
    around: &'p Condition,
    is_for_c: bool,
    /// The files with a definition or an `#undef` that can still change something.
    changing: Rc<Vec<Changing<'p>>>,
    /// The definitions, and when each one is there.
    macros: Macros,
    is_sure: bool,
    /// Whether the macro is defined for sure: a default value then changes nothing.
    is_defined: bool,
    /// Whether some of the headers that an `#include` can be define the macro, and others don't: a
    /// default value is then for these ones.
    can_be_undefined: bool,
    /// Whether something outside the project can define it before.
    can_be_outside: bool,
    known: Rc<Known>,
    /// The last condition that was found possible.
    possible: Option<Rc<Condition>>,
    /// The files being read, each one included by the one before it.
    stack: Vec<FileId>,
    /// The headers that the file sees.
    seen: &'p Seen,
    /// Among the files being read, those that were chosen among several ones.
    chosen: Vec<FileId>,
    count: usize,
    is_given_up: bool,
}

/// A file that defines or removes the macro.
#[derive(Clone)]
pub(crate) struct Changing<'p> {
    pub file: FileId,
    /// The files that lead to it.
    pub leading: &'p Files,
    /// Whether it only defines the macro when nothing did it before: `#ifndef A`.
    pub is_default: bool,
    /// Whether it was not read once, because the macro was already defined.
    pub is_left_out: bool,
}

enum Line {
    Define(Place),
    Undefine,
    /// The number of the `#include`.
    Include(usize),
}

/// The macros named `name` at an offset of a file. `changing` are the other files that define it or
/// remove it. `None` when it is too long to find.
pub(crate) fn active_at<'p>(
    project: &'p Project,
    (file, offset): (FileId, usize),
    name: NameId,
    (around, is_for_c): (&'p Condition, bool),
    changing: &[Changing<'p>],
) -> Option<Active> {
    let mut reading = Reading {
        project,
        name,
        text: project.name(name),
        around,
        is_for_c,
        changing: Rc::new(changing.to_vec()),
        macros: Vec::new(),
        is_sure: true,
        is_defined: false,
        can_be_undefined: false,
        can_be_outside: true,
        known: Rc::default(),
        possible: None,
        stack: Vec::new(),
        seen: project.seen_from(file),
        chosen: Vec::new(),
        count: 0,
        is_given_up: false,
    };
    reading.read(file, &Rc::new(Condition::Always), Some(offset));
    if reading.is_given_up {
        return None;
    }
    let macros = std::mem::take(&mut reading.macros).into_iter();
    let macros = macros.map(|(place, when)| (place, Rc::unwrap_or_clone(when)));
    Some(Active {
        macros: macros.collect(),
        is_sure: reading.is_sure,
    })
}

/// Whether a file only defines a macro when nothing did it before.
pub(crate) fn is_default(project: &Project, file: FileId, name: NameId) -> bool {
    let is_removed = project.undefined_in(name).binary_search(&file).is_ok();
    let name_there = project.marked(name, file);
    let mut macros = project.macros_in(file, name);
    !is_removed
        && macros.all(|place| {
            let condition = project.global_condition(project.declared(place).condition, file);
            let condition = replace_test(&condition, &name_there, &Condition::Always);
            !can_be_true(&[&condition], &[])
        })
}

impl<'p> Reading<'p> {
    /// Reads a file, up to an offset or to its end.
    fn read(&mut self, file: FileId, when: &Rc<Condition>, end: Option<usize>) {
        let content = self.project.file(file);
        self.count += 1;
        self.is_given_up |= self.count > MAX_READ;
        if self.is_given_up || self.stack.contains(&file) {
            return;
        }
        let mut when = when.clone();
        if content.is_guarded {
            if let Some(before) = self.known.get(&file).cloned() {
                if self.is_implied(&when, &before) {
                    return;
                }
                let after = if self.is_implied(&before, &when) {
                    when.clone()
                } else {
                    Rc::new(Condition::any([(*before).clone(), (*when).clone()]))
                };
                if self.is_exact(file) {
                    self.set_known(file, after);
                    when = self.both(&when, Rc::unwrap_or_clone(before).negated());
                } else if count_parts(&after) <= MAX_KNOWN_PARTS {
                    self.set_known(file, after);
                }
            } else {
                self.set_known(file, when.clone());
            }
        }
        let mut left_out = self.changing.iter().filter(|one| one.is_left_out);
        if left_out.any(|one| one.file == file) {
            // Nothing says whether it was already read before the macro was removed.
            self.is_sure = false;
        }
        self.stack.push(file);
        for (start, line) in self.lines(file) {
            if self.is_given_up || end.is_some_and(|end| start >= end) {
                break;
            }
            self.read_line(file, start, &line, &when);
        }
        self.stack.pop();
    }

    /// Whether the condition of a header must say that it was not already read. Not when it only
    /// leads to headers with a guard: they say it themselves, and conditions stay short.
    fn is_exact(&self, file: FileId) -> bool {
        let has_guard = |file: FileId| self.project.file(file).is_guarded;
        let mut changing = self.changing.iter();
        changing.any(|one| one.file == file || !has_guard(one.file) && one.leading.contains(file))
    }

    /// Once a header with a guard is always read, it changes nothing any more: what only leads to
    /// it is not read again.
    fn set_known(&mut self, file: FileId, when: Rc<Condition>) {
        let is_changing = self.changing.iter().any(|one| one.file == file);
        if is_changing && self.is_implied(&Condition::Always, &when) {
            Rc::make_mut(&mut self.changing).retain(|one| one.file != file);
        }
        Rc::make_mut(&mut self.known).insert(file, when);
    }

    /// The lines of a file that can change the macro, in order.
    fn lines(&self, file: FileId) -> Vec<(usize, Line)> {
        let project = self.project;
        let content = project.file(file);
        let own = project.macros_in(file, self.name);
        let defined = own.map(|place| (project.declared(place).start(), Line::Define(place)));
        let undefined = content.undefined.iter();
        let undefined = undefined.filter(|(name, _)| *name == self.name);
        let undefined = undefined.map(|&(_, start)| (start as usize, Line::Undefine));
        let included = content.included.iter().zip(&content.includes.list);
        let included = included.enumerate().filter_map(|(number, (one, path))| {
            let included = &one.possible.headers;
            let mut headers = included
                .iter()
                .filter_map(|&header| project.file_of(header));
            let leads = |file| self.changing.iter().any(|one| one.leading.contains(file));
            let line = Line::Include(number);
            headers.any(leads).then_some((path.start, line))
        });
        let mut lines: Vec<_> = defined.chain(undefined).chain(included).collect();
        lines.sort_by_key(|&(start, _)| start);
        lines
    }

    fn leads(&self, file: FileId) -> bool {
        let mut changing = self.changing.iter();
        changing.any(|one| !(one.is_default && self.is_defined) && one.leading.contains(file))
    }

    /// An `#include` is not read, because the macro is already defined.
    fn leave_out(&mut self, files: &[FileId]) {
        let is_new = |one: &Changing| {
            !one.is_left_out && files.iter().any(|&file| one.leading.contains(file))
        };
        if self.changing.iter().any(is_new) {
            for one in Rc::make_mut(&mut self.changing) {
                one.is_left_out |= is_new(one);
            }
        }
    }

    /// The headers that an `#include` can be, for the file that is compiled. The folders where a
    /// compiler looks don't change: once `<asm/page.h>` is the one of an architecture, the next
    /// headers come from the same one.
    fn possible(&self, file: FileId, number: usize) -> Vec<FileId> {
        let headers = &self.project.file(file).included[number].possible.headers;
        let files = |headers: &mut dyn Iterator<Item = &HeaderId>| -> Vec<FileId> {
            let files = headers.filter_map(|&header| self.project.file_of(header));
            files.collect()
        };
        if headers.len() < 2 {
            return files(&mut headers.iter());
        }
        let mut found = files(&mut headers.iter().filter(|&&header| self.seen.contains(header)));
        if found.is_empty() {
            found = files(&mut headers.iter());
        }
        for &chosen in self.chosen.iter().rev() {
            let closeness = |&file: &FileId| self.project.closeness(chosen, file);
            let best = found.iter().map(closeness).max();
            found.retain(|file| Some(closeness(file)) == best);
        }
        found
    }

    fn read_line(&mut self, file: FileId, start: usize, line: &Line, when: &Rc<Condition>) {
        let project = self.project;
        let mut headers = Vec::new();
        if let Line::Include(number) = line {
            headers = self.possible(file, *number);
            if !headers.iter().any(|&file| self.leads(file)) {
                self.leave_out(&headers);
                return;
            }
        }
        let own = match line {
            Line::Define(place) => project.declared(*place).condition,
            Line::Undefine => project.file(file).condition_at(start),
            Line::Include(number) => project.file(file).included[*number].condition,
        };
        if self.is_for_c && !project.is_for_c(own) {
            return;
        }
        let when = if own == ConditionId::ALWAYS {
            when.clone()
        } else {
            let own = project.global_condition(own, file);
            let own = self.with_active(own, &project.marked(self.name, file));
            self.both(when, own)
        };
        if !self.is_possible(&when) {
            return;
        }
        match line {
            Line::Define(place) => {
                self.remove(&when);
                self.define(*place, when);
                self.set_defined();
            }
            Line::Undefine => {
                self.remove(&when);
                self.set_defined();
            }
            Line::Include(number) => {
                let possible = &project.file(file).included[*number].possible;
                self.include(&headers, possible.can_be_missing, &when);
            }
        }
    }

    /// Reads a header. When it can be several ones, what each of them gives is kept.
    fn include(&mut self, files: &[FileId], can_be_missing: bool, when: &Rc<Condition>) {
        if let ([file], false) = (files, can_be_missing) {
            self.read(*file, when, None);
            return;
        }
        if files.is_empty() {
            return;
        }
        let macros = std::mem::take(&mut self.macros);
        let is_covered = self.is_covered(&macros);
        let known = self.known.clone();
        let changing = self.changing.clone();
        let mut all = Vec::new();
        // What is read after each one.
        let mut after = Vec::new();
        let mut are_defined = Vec::new();
        if can_be_missing {
            are_defined.push(self.is_defined);
            all.push(macros.clone());
            after.push((known.clone(), changing.clone()));
        }
        for &file in files {
            self.macros.clone_from(&macros);
            self.known.clone_from(&known);
            self.changing.clone_from(&changing);
            self.is_defined = !self.can_be_undefined && is_covered;
            if self.leads(file) {
                self.chosen.push(file);
                self.read(file, when, None);
                self.chosen.pop();
            } else {
                self.leave_out(&[file]);
            }
            are_defined.push(self.is_defined);
            let found = std::mem::take(&mut self.macros);
            if !all.contains(&found) {
                all.push(found);
            }
            after.push((self.known.clone(), self.changing.clone()));
            if self.is_given_up {
                break;
            }
        }
        self.join(known, changing, &after);
        self.is_sure &= all.len() == 1;
        self.can_be_undefined |= are_defined.contains(&true) && are_defined.contains(&false);
        for (place, when) in all.into_iter().flatten() {
            self.define(place, when);
        }
        self.set_defined();
    }

    /// Adds a definition, or another case of one that is already there.
    fn define(&mut self, place: Place, when: Rc<Condition>) {
        let mut known = self.macros.iter();
        let Some(at) = known.position(|(known, _)| *known == place) else {
            self.macros.push((place, when));
            return;
        };
        let known = self.macros[at].1.clone();
        let project = self.project;
        // `A && B` or `A && !B` is `A`: usually, the condition written around the definition.
        let own = project.global_condition(project.declared(place).condition, place.file);
        let is_always = |one: &Condition| cover(one, &[&known, &when]);
        let all = [Condition::Always, own].into_iter().find(is_always);
        let either = || Condition::any([known, when].map(|one| (*one).clone()));
        self.macros[at].1 = Rc::new(all.unwrap_or_else(either));
    }

    fn set_defined(&mut self) {
        self.is_defined = !self.can_be_undefined && self.is_covered(&self.macros);
    }

    /// Whether one of these definitions is there in all the builds.
    fn is_covered(&self, macros: &Macros) -> bool {
        let conditions: Vec<_> = macros.iter().map(|(_, when)| &**when).collect();
        cover(self.around, &conditions)
    }

    /// After an `#include` that can be several headers: what was already read is what all of them
    /// read. For the rest, nothing says it.
    fn join(
        &mut self,
        mut known: Rc<Known>,
        mut changing: Rc<Vec<Changing<'p>>>,
        after: &[(Rc<Known>, Rc<Vec<Changing<'p>>>)],
    ) {
        let (first, _) = after.first().expect("there is a header");
        let is_same_known = after.iter().all(|(known, _)| Rc::ptr_eq(known, first));
        let mut all = after.iter();
        if is_same_known && all.all(|(_, one)| Rc::ptr_eq(one, &changing)) {
            self.known = first.clone();
            self.changing = changing;
            return;
        }
        if is_same_known {
            known.clone_from(first);
        } else {
            let is_same = |file: &FileId, when: &Rc<Condition>| {
                let mut all = after.iter().map(|(known, _)| known.get(file));
                all.all(|other| other == Some(when))
            };
            let same = first.iter().filter(|(file, when)| is_same(file, when));
            let same = same.map(|(&file, when)| (file, when.clone()));
            Rc::make_mut(&mut known).extend(same);
        }
        Rc::make_mut(&mut changing).retain_mut(|one| {
            let mut left = after.iter().map(|(_, changing)| {
                let mut changing = changing.iter();
                changing.find(|other| other.file == one.file)
            });
            let is_left_out = left.clone().flatten().any(|one| one.is_left_out);
            let mut read = after.iter().map(|(known, _)| known.get(&one.file));
            let first = read.next().flatten();
            one.is_left_out |= is_left_out || read.any(|other| other != first);
            left.any(|one| one.is_some())
        });
        self.known = known;
        self.changing = changing;
    }

    fn is_possible(&mut self, when: &Rc<Condition>) -> bool {
        let known = self.possible.as_ref();
        if known.is_some_and(|known| Rc::ptr_eq(known, when)) {
            return true;
        }
        self.is_given_up |= count_parts(when) > MAX_PARTS;
        let is_possible = match &**when {
            Condition::Always => true,
            Condition::Never => false,
            _ if self.is_given_up => true,
            when => can_be_true(&[self.around, when], &[]),
        };
        if is_possible {
            self.possible = Some(when.clone());
        }
        is_possible
    }

    /// Whether `other` is always true when `when` is, at the place where the macro is used.
    fn is_implied(&self, when: &Condition, other: &Condition) -> bool {
        *other == Condition::Always
            || std::ptr::eq(when, other)
            || when == other
            || !can_be_true(&[self.around, when], &[other])
    }

    /// When both are true. What is already known is left out: conditions are long enough.
    fn both(&self, when: &Rc<Condition>, own: Condition) -> Rc<Condition> {
        if self.is_implied(when, &own) {
            when.clone()
        } else if self.is_implied(&own, when) {
            Rc::new(own)
        } else {
            Rc::new(Condition::all([(**when).clone(), own]))
        }
    }

    /// Nothing defines the macro any more under a condition.
    fn remove(&mut self, when: &Condition) {
        if *when == Condition::Always {
            self.macros.clear();
            self.can_be_outside = false;
            self.can_be_undefined = false;
            return;
        }
        if self.macros.len() > MAX_ACTIVE {
            self.is_sure = false;
            return;
        }
        let mut macros = std::mem::take(&mut self.macros);
        for (_, known) in &mut macros {
            if !are_opposite(known, when) {
                *known = self.both(known, when.clone().negated());
            }
        }
        macros.retain(|(_, known)| self.is_possible(known));
        self.macros = macros;
    }

    /// `#ifndef A` depends on what defined `A` before. `name` is how `A` is written here.
    fn with_active(&self, condition: Condition, name: &str) -> Condition {
        if !tests(&condition, name) {
            return condition;
        }
        // The mark says that it is before everything: the code can test the macro after it.
        let outside = Condition::Defined(format!("{}@", self.text));
        let outside = self.can_be_outside.then_some(outside);
        let known = self.macros.iter().map(|(_, when)| (**when).clone());
        let mut is_defined = Condition::any(outside.into_iter().chain(known));
        if self.can_be_undefined {
            // Nothing says which header it is.
            let unknown = Condition::Defined(CHOICE.into());
            is_defined = Condition::all([is_defined, unknown]);
        }
        replace_test(&condition, name, &is_defined)
    }
}

fn count_parts(condition: &Condition) -> usize {
    match condition {
        Condition::Not(inner) => count_parts(inner),
        Condition::All(parts) | Condition::Any(parts) => parts.iter().map(count_parts).sum(),
        _ => 1,
    }
}
