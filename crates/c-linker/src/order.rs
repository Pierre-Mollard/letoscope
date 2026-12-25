//! The definitions of a macro that are still there at a place, when the order of the lines
//! decides it: `#define`, `#undef` and `#include`, also in the headers.
//!
//! The lines are read again in the order of the compiler, but only in the files that lead to a
//! definition of the macro or to an `#undef`.

use std::collections::HashMap;
use std::sync::Arc;

use c_parser::Condition;

use crate::file::Kind;
use crate::logic::{are_opposite, can_be_true, replace_test, tests};
use crate::names::NameId;
use crate::project::{FileId, Files, Place, Project};

/// With more definitions than this, they are not compared with each other.
const MAX_ACTIVE: usize = 40;

/// Beyond these numbers, it is given up: the files read, and the parts of a condition.
const MAX_READ: usize = 1000;
const MAX_PARTS: usize = 60;

/// What is known at a place.
#[derive(Debug, Default)]
pub(crate) struct Active {
    /// The definitions, and when each one is there.
    pub macros: Vec<(Place, Condition)>,
    /// `false` when the order isn't known: another definition is possible, or none.
    pub is_sure: bool,
}

struct Reading<'p> {
    project: &'p Project,
    name: NameId,
    text: &'p str,
    /// The condition of the place.
    around: &'p Condition,
    is_for_c: bool,
    /// The files that lead to each file with a definition or an `#undef`.
    leading: &'p [Arc<Files>],
    active: Active,
    /// Whether something outside the project can define it before.
    can_be_outside: bool,
    /// When each header with a guard was already read.
    known: HashMap<FileId, Condition>,
    /// The files being read, each one included by the one before it.
    stack: Vec<FileId>,
    count: usize,
    is_given_up: bool,
}

enum Line {
    Define(Place),
    Undefine,
    /// The number of the `#include`.
    Include(usize),
}

/// The macros named `name` at an offset of a file. `leading` are the files that lead to each file
/// that defines or removes it. `None` when it is too long to find.
pub(crate) fn active_at(
    project: &Project,
    (file, offset): (FileId, usize),
    name: NameId,
    (around, is_for_c): (&Condition, bool),
    leading: &[Arc<Files>],
) -> Option<Active> {
    let mut reading = Reading {
        project,
        name,
        text: project.name(name),
        around,
        is_for_c,
        leading,
        active: Active {
            macros: Vec::new(),
            is_sure: true,
        },
        can_be_outside: true,
        known: HashMap::new(),
        stack: Vec::new(),
        count: 0,
        is_given_up: false,
    };
    reading.read(file, &Condition::Always, Some(offset));
    (!reading.is_given_up).then_some(reading.active)
}

impl<'p> Reading<'p> {
    /// Reads a file, up to an offset or to its end.
    fn read(&mut self, file: FileId, when: &Condition, end: Option<usize>) {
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
                    Condition::any([before.clone(), when.clone()])
                };
                self.known.insert(file, after);
                when = self.both(&when, before.negated());
            } else {
                self.known.insert(file, when.clone());
            }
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

    /// The lines of a file that can change the macro, in order.
    fn lines(&self, file: FileId) -> Vec<(usize, Line)> {
        let project = self.project;
        let content = project.file(file);
        let places = project.declared_as(self.name);
        let first = places.partition_point(|place| place.file < file);
        let own = places[first..]
            .iter()
            .take_while(|place| place.file == file);
        let own = own.map(|&place| (project.declared(place), place));
        let own = own.filter(|(declared, _)| declared.kind == Kind::Macro);
        let defined = own.map(|(declared, place)| (declared.start(), Line::Define(place)));
        let undefined = content.undefined.iter();
        let undefined = undefined.filter(|(name, _)| *name == self.name);
        let undefined = undefined.map(|&(_, start)| (start as usize, Line::Undefine));
        let included = content.included.iter().zip(&content.includes.list);
        let included = included.enumerate().filter_map(|(number, (one, path))| {
            let mut headers = one.possible.headers.iter();
            let leads = headers.any(|&header| {
                let file = project.file_of(header);
                file.is_some_and(|file| self.leads(file))
            });
            let line = Line::Include(number);
            leads.then_some((path.start, line))
        });
        let mut lines: Vec<_> = defined.chain(undefined).chain(included).collect();
        lines.sort_by_key(|&(start, _)| start);
        lines
    }

    fn leads(&self, file: FileId) -> bool {
        self.leading.iter().any(|files| files.contains(file))
    }

    fn read_line(&mut self, file: FileId, start: usize, line: &Line, when: &Condition) {
        let project = self.project;
        let own = match line {
            Line::Define(place) => project.declared(*place).condition,
            Line::Undefine => project.file(file).condition_at(start),
            Line::Include(number) => project.file(file).included[*number].condition,
        };
        if self.is_for_c && !project.is_for_c(own) {
            return;
        }
        let own = project.global_condition(own, file);
        let own = self.with_active(own, &project.marked(self.name, file));
        let when = self.both(when, own);
        if !self.is_possible(&when) {
            return;
        }
        match line {
            Line::Define(place) => {
                self.remove(&when);
                self.active.macros.push((*place, when));
            }
            Line::Undefine => self.remove(&when),
            Line::Include(number) => self.include(file, *number, &when),
        }
    }

    /// Reads a header. When it can be several ones, what each of them gives is kept.
    fn include(&mut self, file: FileId, number: usize, when: &Condition) {
        let possible = &self.project.file(file).included[number].possible;
        let headers = possible.headers.iter();
        let mut files = headers.filter_map(|&header| self.project.file_of(header));
        if let ([_], false) = (&possible.headers[..], possible.can_be_missing) {
            if let Some(file) = files.next() {
                self.read(file, when, None);
            }
            return;
        }
        let before = std::mem::take(&mut self.active.macros);
        let mut all = Vec::new();
        if possible.can_be_missing {
            all.push(before.clone());
        }
        for file in files {
            self.active.macros.clone_from(&before);
            if self.leads(file) {
                self.read(file, when, None);
            }
            let found = std::mem::take(&mut self.active.macros);
            if !all.contains(&found) {
                all.push(found);
            }
        }
        self.active.is_sure &= all.len() == 1;
        for (place, when) in all.into_iter().flatten() {
            let mut known = self.active.macros.iter_mut();
            match known.find(|(known, _)| *known == place) {
                Some((_, known)) => *known = Condition::any([known.clone(), when]),
                None => self.active.macros.push((place, when)),
            }
        }
    }

    fn is_possible(&mut self, when: &Condition) -> bool {
        self.is_given_up |= count_parts(when) > MAX_PARTS;
        match when {
            Condition::Always => true,
            Condition::Never => false,
            _ if self.is_given_up => true,
            when => can_be_true(&[self.around, when], &[]),
        }
    }

    /// Whether `other` is always true when `when` is, at the place where the macro is used.
    fn is_implied(&self, when: &Condition, other: &Condition) -> bool {
        *other == Condition::Always || when == other || !can_be_true(&[self.around, when], &[other])
    }

    /// When both are true. What is already known is left out: conditions are long enough.
    fn both(&self, when: &Condition, own: Condition) -> Condition {
        if self.is_implied(when, &own) {
            when.clone()
        } else if self.is_implied(&own, when) {
            own
        } else {
            Condition::all([when.clone(), own])
        }
    }

    /// Nothing defines the macro any more under a condition.
    fn remove(&mut self, when: &Condition) {
        if *when == Condition::Always {
            self.active.macros.clear();
            self.can_be_outside = false;
            return;
        }
        if self.active.macros.len() > MAX_ACTIVE {
            self.active.is_sure = false;
            return;
        }
        let mut macros = std::mem::take(&mut self.active.macros);
        for (_, known) in &mut macros {
            if !are_opposite(known, when) {
                *known = self.both(known, when.clone().negated());
            }
        }
        macros.retain(|(_, known)| self.is_possible(known));
        self.active.macros = macros;
    }

    /// `#ifndef A` depends on what defined `A` before. `name` is how `A` is written here.
    fn with_active(&self, condition: Condition, name: &str) -> Condition {
        if !tests(&condition, name) {
            return condition;
        }
        // The mark says that it is before everything: the code can test the macro after it.
        let outside = Condition::Defined(format!("{}@", self.text));
        let outside = self.can_be_outside.then_some(outside);
        let known = self.active.macros.iter().map(|(_, when)| when.clone());
        replace_test(
            &condition,
            name,
            &Condition::any(outside.into_iter().chain(known)),
        )
    }
}

fn count_parts(condition: &Condition) -> usize {
    match condition {
        Condition::Not(inner) => count_parts(inner),
        Condition::All(parts) | Condition::Any(parts) => parts.iter().map(count_parts).sum(),
        _ => 1,
    }
}
