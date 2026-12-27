//! The names that come from the system, such as `printf` or `uint32_t`: from the compiler, or from the C library.
//!
//! Their headers are full of `#if`, for all the computers and all the compilers. But this compiler has one configuration,
//! and most of it is known: so only one place is given, when the others are for something else.

use std::collections::{HashMap, HashSet};

use c_linker::{FileId, Kind, LinkKind, Links, Place, Project, View};
use c_parser::{Condition, UseKind};

use crate::Around;
use crate::at::At;
use crate::definition::Sure;
use crate::types::{Known, Spot};

/// Some definitions or declarations, and when each one is there.
pub type Places = Vec<(Place, Condition)>;

/// The headers of the system that the project needs, in a project of their own.
#[derive(Clone, Copy)]
pub struct System<'p> {
    pub project: &'p Project,
    /// The path of a file that includes all of them.
    pub main: &'p str,
    /// The path of each header, from the one of its `#include`.
    pub headers: &'p HashMap<Box<str>, Box<str>>,
    /// What the project uses outside its folder, such as ESP-IDF for an application.
    pub framework: Option<&'p (dyn Framework + Sync)>,
}

/// Some headers that the project can include, even if none of its files does it yet. They are known by their paths.
pub trait Framework {
    /// How to write the `#include` of a header, and how many examples do it with `"`, then with `<`.
    fn written(&self, header: &str) -> Option<(&str, [usize; 2])>;
    /// How many files there are in the examples.
    fn count_examples(&self) -> usize;
    /// How many of them use a name.
    fn count_uses(&self, name: &str) -> usize;
    /// Among those that use a name, how many include each path.
    fn paths_with(&self, name: &str) -> HashMap<&str, usize>;
    /// Whether the compiler finds a header when it reads a file of the project.
    fn is_in_reach(&self, file: &str, header: &str) -> bool;
    /// The header that must be read before another one.
    fn needed_before(&self, header: &str) -> Option<&str>;
}

/// What a macro of the system is, when it is nearly always the same.
fn is_defined(name: &str) -> Option<bool> {
    const NEVER: [&str; 16] = [
        "_WIN32",
        "_MSC_VER",
        "__CYGWIN__",
        "__MINGW32__",
        "__APPLE__",
        "__cplusplus",
        "__GNUG__",
        "__OBJC__",
        "__ASSEMBLER__",
        "NDEBUG",
        "__STRICT_ANSI__",
        "__OPTIMIZE__",
        "__USE_EXTERN_INLINES",
        "__USE_TIME_BITS64",
        "__USE_FILE_OFFSET64",
        "__CORRECT_ISO_CPP_STRING_H_PROTO",
    ];
    const ALWAYS: [&str; 4] = ["__GNUC__", "__STDC__", "__REDIRECT", "__REDIRECT_NTH"];
    if NEVER.contains(&name) {
        return Some(false);
    }
    (ALWAYS.contains(&name) || name.starts_with("__USE_")).then_some(true)
}

/// Whether a macro says that a header was already read, or that another one already defined the same type. The first time,
/// it isn't there: the first place is as good as the next ones.
fn is_guard(name: &str) -> bool {
    let ends = ["_H", "_H_", "_H__", "_INCLUDED", "_defined", "_DEFINED"];
    ends.iter().any(|end| name.ends_with(end)) || name.starts_with("__need_")
}

/// The same for a test, such as `__WORDSIZE == 64`.
fn is_true(test: &str) -> Option<bool> {
    let starts = |starts: &[&str]| starts.iter().any(|start| test.starts_with(start));
    match test {
        "__STDC_HOSTED__" | "__WORDSIZE == 64" | "__BYTE_ORDER == __LITTLE_ENDIAN" => Some(true),
        "__WORDSIZE == 32" | "__BYTE_ORDER == __BIG_ENDIAN" => Some(false),
        "__STDC_VERSION__ > 201710L" => Some(false),
        _ if starts(&["__USE_FORTIFY_LEVEL >", "__GNUC__ <"]) => Some(false),
        _ if starts(&["__GNUC_PREREQ", "__GNUC__ >"]) => Some(true),
        _ => None,
    }
}

/// Whether some code is compiled here. `None` when it isn't known.
pub fn value(when: &Condition) -> Option<bool> {
    evaluate(when, &|part| match part {
        Condition::Defined(name) => is_defined(name),
        Condition::Test(test) => is_true(test),
        // Before the `#define` of a guard.
        Condition::Not(inside) => match &**inside {
            Condition::Defined(name) if is_guard(name) => Some(true),
            _ => None,
        },
        _ => None,
    })
}

/// The value of a condition, from the one of its parts.
fn evaluate(when: &Condition, value_of: &impl Fn(&Condition) -> Option<bool>) -> Option<bool> {
    // All of them must be `expected`; one that is the opposite is enough.
    let all = |parts: &[Condition], expected: bool| {
        let mut found = Some(expected);
        for part in parts {
            match evaluate(part, value_of) {
                Some(value) if value != expected => return Some(!expected),
                Some(_) => {}
                None => found = None,
            }
        }
        found
    };
    value_of(when).or_else(|| match when {
        Condition::Always => Some(true),
        Condition::Never => Some(false),
        Condition::Defined(_) | Condition::Test(_) => None,
        Condition::Not(inside) => evaluate(inside, value_of).map(|value| !value),
        Condition::All(parts) => all(parts, true),
        Condition::Any(parts) => all(parts, false),
    })
}

/// Whether a condition is true in all the builds: `A || !A && B || !A && !B`. `known` has the parts that have a value.
pub fn is_always<'c>(when: &'c Condition, known: &mut Vec<(&'c Condition, bool)>) -> bool {
    const MOST_PARTS: usize = 8;
    fn unknown<'c>(when: &'c Condition, known: &[(&Condition, bool)]) -> Option<&'c Condition> {
        match when {
            Condition::Always | Condition::Never => None,
            Condition::Defined(_) | Condition::Test(_) => {
                (!known.iter().any(|(part, _)| *part == when)).then_some(when)
            }
            Condition::Not(inside) => unknown(inside, known),
            Condition::All(parts) | Condition::Any(parts) => {
                parts.iter().find_map(|part| unknown(part, known))
            }
        }
    }
    let value_of = |part: &Condition| {
        let found = known.iter().find(|(known, _)| *known == part);
        found.map(|(_, value)| *value)
    };
    if let Some(value) = evaluate(when, &value_of) {
        return value;
    }
    let part = unknown(when, known).filter(|_| known.len() < MOST_PARTS);
    let Some(part) = part else {
        return false;
    };
    [true, false].into_iter().all(|value| {
        known.push((part, value));
        let is_always = is_always(when, known);
        known.pop();
        is_always
    })
}

/// The same without what is known: `!defined(_STDIO_H) && OTHER` is `OTHER`.
fn left(when: Condition) -> Condition {
    let rest = |parts: Vec<Condition>| {
        let parts = parts.into_iter().filter(|part| value(part).is_none());
        let mut parts: Vec<Condition> = parts.map(left).collect();
        if parts.len() == 1 {
            Err(parts.remove(0))
        } else {
            Ok(parts)
        }
    };
    match when {
        when if value(&when) == Some(true) => Condition::Always,
        Condition::All(parts) => rest(parts).map_or_else(|one| one, Condition::All),
        Condition::Any(parts) => rest(parts).map_or_else(|one| one, Condition::Any),
        when => when,
    }
}

/// What a name of the system leads to.
#[derive(Default)]
pub struct InSystem {
    /// The best one first.
    pub places: Places,
    /// Whether the file sees them. It isn't known for a header: then, it does.
    pub is_seen: bool,
    /// The same, but sure.
    is_included: bool,
    /// What the project has with the same name, but that is something else.
    pub hidden: Vec<Place>,
    /// All of it is.
    pub is_instead: bool,
}

impl InSystem {
    pub fn sure(&self) -> Sure {
        if !self.is_seen {
            Sure::CantTell
        } else if self.places.len() < 2 {
            Sure::Certain
        } else {
            Sure::DependsOnBuild
        }
    }
}

impl<'p> System<'p> {
    /// The header of an `#include`.
    pub fn header(&self, include: &str) -> Option<&'p str> {
        self.headers.get(include).map(|path| &**path)
    }

    /// The headers of the system that a file of the project sees.
    pub fn seen_from(&self, project: &Project, file: FileId) -> HashSet<FileId> {
        let files = project.headers_of(file).chain([file]);
        let includes = files.flat_map(|file| project.file(file).includes());
        let headers: HashSet<&str> = includes
            .filter_map(|include| self.header(&include.path))
            .collect();
        let headers = headers.into_iter();
        let files = headers.filter_map(|header| self.project.find_file(header));
        let files = files.flat_map(|file| self.project.headers_of(file).chain([file]));
        files.collect()
    }

    /// All that a name can be, when it is used in this way.
    pub fn find(&self, name: &str, kind: UseKind) -> Places {
        let project = self.project;
        let main = project.find_file(self.main);
        let (Some(id), Some(main)) = (project.find_name(name), main) else {
            return Vec::new();
        };
        let links = View::new(project, main).links_to(id, kind);
        let defined = links.list.iter();
        let defined = defined.map(|link| (link.place, link.condition.clone()));
        let mut found: Places = defined.collect();
        // The declaration of a function says more than its code, that the linker prefers.
        let is_function = |place: &Place| project.declared(*place).kind == Kind::Function;
        let has_code = found.iter().any(|(place, _)| is_function(place));
        let functions = project.declared_as(id).iter().copied();
        let functions = functions.filter(|place| has_code && is_function(place));
        for place in links.declared.iter().copied().chain(functions) {
            if !found.iter().any(|(known, _)| *known == place) {
                found.push((place, project.condition(place).into_owned()));
            }
        }
        found
    }

    /// The best ones among all that a name can be.
    fn best(&self, mut found: Places) -> Places {
        let project = self.project;
        // Behind the `#ifndef`s of the other types, the same place is there several times.
        let same_place = |place: Place| {
            let declared = project.declared(place);
            let others = project.declared_as(declared.name()).iter().copied();
            others.filter(move |&other| {
                other.file == place.file && project.declared(other).start() == declared.start()
            })
        };
        let value_of = |(place, when): &(Place, Condition)| {
            let mut others = same_place(*place).map(|other| value(&project.condition(other)));
            match value(when) {
                Some(false) => 2,
                None if !others.any(|other| other == Some(true)) => 1,
                _ => 0,
            }
        };
        keep_first(&mut found, value_of);
        // The declaration of a function says more than a macro with the same name, or than its code: this one is only
        // there to find mistakes, or to be faster.
        keep_first(&mut found, |(place, _)| {
            let declared = project.declared(*place);
            match declared.kind {
                Kind::Struct | Kind::Union | Kind::Enum if !declared.is_defined() => 3,
                Kind::Function if declared.is_defined() => 2,
                Kind::Macro => 1,
                _ => 0,
            }
        });
        let can_differ = |(place, _): &(Place, Condition)| {
            let declared = project.declared(*place);
            let is_type = matches!(declared.kind, Kind::Struct | Kind::Union | Kind::Enum);
            declared.kind == Kind::Macro || is_type && declared.is_defined()
        };
        if found.len() > 1 && !found.iter().any(can_differ) {
            // They all say the same thing. The header that is the most included is the usual one.
            let one = found
                .into_iter()
                .max_by_key(|&(place, _)| (self.count_includes(place), std::cmp::Reverse(place)));
            found = one.into_iter().collect();
        }
        if found.len() < 2 {
            found
                .iter_mut()
                .for_each(|(_, when)| *when = Condition::Always);
        }
        let found = found.into_iter().map(|(place, when)| (place, left(when)));
        found.collect()
    }

    /// How many headers include the one of a place.
    fn count_includes(&self, place: Place) -> usize {
        let path = self.project.file(place.file).path();
        let is_it = |include: &str| {
            let folder = path.strip_suffix(include);
            folder.is_some_and(|folder| folder.ends_with('/'))
        };
        let files = self.project.files();
        let files = files.filter(|&file| {
            let mut includes = self.project.file(file).includes().iter();
            includes.any(|include| is_it(&include.path))
        });
        files.count()
    }
}

/// Only keeps those with the lowest rank.
fn keep_first<T>(found: &mut Vec<T>, rank: impl Fn(&T) -> usize) {
    let best = found.iter().map(&rank).min();
    found.retain(|one| Some(rank(one)) == best);
}

impl Known<'_> {
    /// What a name is in the headers of the system, when a file uses it in this way. Only among these kinds of things.
    pub fn in_system(
        &self,
        file: Spot,
        name: &str,
        kind: UseKind,
        is_right: impl Fn(Kind) -> bool,
    ) -> InSystem {
        let Some(system) = self.code.system else {
            return InSystem::default();
        };
        let mut found = self.all_in_system(&system, name, kind);
        found.retain(|(place, _)| is_right(system.project.declared(*place).kind));
        let seen = Some(file).filter(|file| !file.is_system && !found.is_empty());
        let seen = seen.map(|file| self.seen_of_system(&system, file.file));
        let is_seen = |place: &Place| seen.as_ref().is_none_or(|seen| seen.contains(&place.file));
        // It can also be missing: the file is being written, or a header that the build makes includes it.
        let has_seen = found.iter().any(|(place, _)| is_seen(place));
        let is_test = kind == UseKind::Macro;
        if has_seen || is_test {
            found.retain(|(place, _)| is_seen(place));
        }
        // `#ifdef _WIN32`: what defines it for Windows is no answer.
        found.retain(|(_, when)| !is_test || value(when) != Some(false));
        // What a header needs is often in the files that include it.
        let is_header = !self.path(file).ends_with(".c");
        InSystem {
            places: system.best(found),
            is_seen: has_seen || is_header,
            is_included: has_seen,
            hidden: Vec::new(),
            is_instead: false,
        }
    }

    /// The same when the project already says something about this use of the name. `None` when it is enough.
    pub fn beside(
        &self,
        file: Spot,
        name: &str,
        kind: UseKind,
        links: &Links,
        is_right: impl Fn(Kind) -> bool,
    ) -> Option<InSystem> {
        let project = self.project(file);
        let is_type = |kind: Kind| matches!(kind, Kind::Struct | Kind::Union | Kind::Enum);
        if links.kind == LinkKind::Outside {
            // `struct timeval;` is only there to use the one of the system.
            let is_forward = |&place: &Place| is_type(project.declared(place).kind);
            let is_free = links.declared.iter().all(is_forward);
            let found = is_free.then(|| self.in_system(file, name, kind, is_right));
            let found = found.filter(|found| !found.places.is_empty());
            return found.map(|found| InSystem {
                hidden: links.declared.clone(),
                ..found
            });
        }
        // The linker can propose a macro or a type that the file doesn't include, when nothing else has this name.
        let is_far = |place: Place| {
            let declared = project.declared(place);
            let is_linked = matches!(declared.kind, Kind::Function | Kind::Variable);
            !(is_linked && !declared.is_static()) && !project.sees(file.file, place.file)
        };
        let places = links.list.iter().map(|link| link.place);
        let far: Vec<Place> = places.filter(|&place| is_far(place)).collect();
        if far.is_empty() && !can_be_in_system(project, links, kind) {
            return None;
        }
        let found = self.in_system(file, name, kind, is_right);
        let hidden = if found.is_included { far } else { Vec::new() };
        let mut left = links.clone();
        left.list.retain(|link| !hidden.contains(&link.place));
        let is_needed = left.list.is_empty() || can_be_in_system(project, &left, kind);
        let is_there = found.is_seen && !found.places.is_empty();
        (is_there && is_needed).then_some(InSystem { hidden, ..found })
    }

    /// The same for the name under the cursor.
    pub fn at_in_system(&self, around: &Around, view: &View, at: &At) -> Option<InSystem> {
        let name = at.name(around.code.project);
        let file = Spot::own(around.file);
        at.uses.iter().find_map(|used| {
            if around.is_system {
                let found = self.in_system(file, name, used.kind, |_| true);
                return (!found.places.is_empty()).then_some(InSystem {
                    is_instead: true,
                    ..found
                });
            }
            self.beside(file, name, used.kind, &*view.links(used)?, |_| true)
        })
    }
}

/// Whether a name can also come from the system: the definitions of the project are only for some builds, such as
/// `#define strcasecmp _stricmp` for Windows. `struct stat` is still the one of the system when `stat` is also a macro.
fn can_be_in_system(project: &Project, links: &Links, kind: UseKind) -> bool {
    let is_type = matches!(kind, UseKind::Struct | UseKind::Union | UseKind::Enum);
    let mut kinds = links
        .list
        .iter()
        .map(|link| project.declared(link.place).kind);
    let conditions = links.list.iter().map(|link| link.condition.clone());
    !is_always(&Condition::any(conditions), &mut Vec::new())
        || is_type && kinds.all(|kind| kind == Kind::Macro)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions_that_are_known() {
        let defined = |name: &str| Condition::Defined(name.into());
        let test = |text: &str| Condition::Test(text.into());
        let not = |inside: Condition| Condition::Not(Box::new(inside));
        assert_eq!(value(&Condition::Always), Some(true));
        assert_eq!(value(&defined("__cplusplus")), Some(false));
        assert_eq!(value(&not(defined("_STDIO_H"))), Some(true));
        // After the `#define` of the guard.
        assert_eq!(value(&defined("_STDIO_H")), None);
        assert_eq!(value(&not(defined("__off_t_defined"))), Some(true));
        assert_eq!(value(&defined("__USE_GNU")), Some(true));
        assert_eq!(value(&defined("OTHER")), None);
        assert_eq!(value(&test("__WORDSIZE == 64")), Some(true));
        assert_eq!(value(&test("__USE_FORTIFY_LEVEL > 1")), Some(false));
        let (yes, no, unknown) = (Condition::Always, defined("NDEBUG"), defined("OTHER"));
        let all = |parts: &[&Condition]| Condition::All(parts.iter().copied().cloned().collect());
        let any = |parts: &[&Condition]| Condition::Any(parts.iter().copied().cloned().collect());
        assert_eq!(value(&all(&[&yes, &unknown, &no])), Some(false));
        assert_eq!(value(&all(&[&yes, &unknown])), None);
        assert_eq!(value(&all(&[&yes, &yes])), Some(true));
        assert_eq!(value(&any(&[&no, &unknown, &yes])), Some(true));
        assert_eq!(value(&any(&[&no, &unknown])), None);
        assert_eq!(value(&any(&[&no, &no])), Some(false));
    }

    #[test]
    fn conditions_that_cover_everything() {
        let defined = |name: &str| Condition::Defined(name.into());
        let not = |inside: &Condition| inside.clone().negated();
        let is_always = |parts: &[Condition]| {
            is_always(&Condition::any(parts.iter().cloned()), &mut Vec::new())
        };
        let (a, b) = (defined("A"), defined("B"));
        assert!(is_always(&[a.clone(), not(&a)]));
        assert!(!is_always(&[a.clone(), b.clone()]) && !is_always(&[]));
        let third = Condition::all([not(&a), not(&b)]);
        let second = Condition::all([not(&a), b]);
        assert!(!is_always(&[a.clone(), second.clone()]));
        assert!(is_always(&[a, second, third]));
    }
}
