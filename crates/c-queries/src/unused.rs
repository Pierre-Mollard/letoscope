//! What nothing uses any more once some code is gone, and how to delete it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

use c_linker::{FileId, Kind, NameId, Place, Project};
use c_parser::UseKind;

use crate::Code;
use crate::text::Text;
use crate::uses::uses;
use crate::versions::lines_of;

/// A function, a variable or a macro that nothing uses any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unused {
    pub name: String,
    /// `function`, `variable` or `macro`.
    pub what: &'static str,
    /// The file of its definition, and where its name is.
    pub path: String,
    pub start: usize,
}

/// What goes away in a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Deleted {
    /// In order: whole lines, with the comment before each thing.
    pub ranges: Vec<Range<usize>>,
    /// The places that stay, and why.
    pub left: Vec<(usize, &'static str)>,
}

fn contains(ranges: &[Range<usize>], at: usize) -> bool {
    ranges.iter().any(|range| range.contains(&at))
}

/// What only some parts of the files used: the parts that go away.
pub fn unused_without(code: &Code, gone: &BTreeMap<String, Vec<Range<usize>>>) -> Vec<Unused> {
    let project = code.project;
    let of_file = |file: FileId| {
        gone.get(project.file(file).path())
            .map_or(&[][..], Vec::as_slice)
    };
    let mut names: HashSet<NameId> = HashSet::new();
    for path in gone.keys() {
        let Some(file) = project.find_file(path) else {
            continue;
        };
        let uses = project.file(file).uses().iter();
        let uses = uses.filter(|used| !used.is_local() && contains(of_file(file), used.start()));
        names.extend(uses.map(|used| used.name()));
    }
    let mut found = Vec::new();
    for name in names {
        let places = project.declared_as(name).iter().filter(|&&place| {
            let one = project.declared(place);
            let can_be = matches!(one.kind, Kind::Function | Kind::Variable | Kind::Macro);
            can_be && one.is_defined() && !contains(of_file(place.file), one.word().start)
        });
        let places: Vec<Place> = places.copied().collect();
        let Some(first) = places.first() else {
            continue;
        };
        let is_used = project.used_in(name).iter().any(|&file| {
            let mut uses = project.file(file).uses().iter();
            uses.any(|used| {
                let is_it =
                    used.name() == name && !used.is_local() && used.kind != UseKind::FieldCall;
                // A function that only calls itself.
                let is_inside = places.iter().any(|place| {
                    place.file == file && project.declared(*place).range().contains(&used.start())
                });
                is_it && !is_inside && !contains(of_file(file), used.start())
            })
        });
        // The start of a program, or a name that something else than C uses.
        let text = project.name(name);
        if is_used || text == "main" || !project.elsewhere(text).is_empty() {
            continue;
        }
        let one = project.declared(*first);
        found.push(Unused {
            name: text.to_owned(),
            what: match one.kind {
                Kind::Function => "function",
                Kind::Macro => "macro",
                _ => "variable",
            },
            path: project.file(first.file).path().to_owned(),
            start: one.word().start,
        });
    }
    found.sort_by(|one, other| (&one.path, one.start).cmp(&(&other.path, other.start)));
    found
}

/// The definition of a name in a file.
fn defined_in(project: &Project, path: &str, name: &str) -> Option<Place> {
    let file = project.find_file(path)?;
    let name = project.find_name(name)?;
    let mut places = project.places(file);
    places.find(|&place| {
        let one = project.declared(place);
        one.name() == name && one.is_defined()
    })
}

/// Deletes some things, each one from its name and the file of its definition: all its definitions and its declarations. One that is
/// still used by something else stays.
pub fn delete(code: &Code, things: &[(String, String)]) -> BTreeMap<String, Deleted> {
    let project = code.project;
    let mut found: BTreeMap<String, Deleted> = BTreeMap::new();
    let mut used: Vec<(String, usize)> = Vec::new();
    let mut texts: HashMap<String, std::sync::Arc<[u8]>> = HashMap::new();
    for (name, path) in things {
        let Some(place) = defined_in(project, path, name) else {
            continue;
        };
        let Some(text) = (code.read)(path) else {
            continue;
        };
        let start = project.declared(place).word().start;
        let Some(mut search) = uses(code, path, &text, start) else {
            continue;
        };
        search.join();
        for number in 0..search.count() {
            let (path, list) = search.in_file(number);
            let Some(file) = project.find_file(path) else {
                continue;
            };
            let text = texts.entry(path.to_owned());
            let text = text
                .or_insert_with(|| (code.read)(path).unwrap_or_default())
                .clone();
            for one in list.list {
                if !one.is_declaration {
                    used.push((path.to_owned(), one.word.start));
                    continue;
                }
                let mut places = project.places(file).map(|place| project.declared(place));
                let Some(declared) = places.find(|declared| declared.word() == one.word) else {
                    continue;
                };
                let own = found.entry(path.to_owned()).or_default();
                let is_alone = declared.kind != Kind::Variable || {
                    let statement = Text::new(path, &text).around(one.word.start);
                    is_only_one(&text[statement])
                };
                match is_alone {
                    true => {
                        let mut lines = lines_of(path, &text, declared);
                        lines.end = (lines.end + 1).min(text.len());
                        own.ranges.push(lines);
                    }
                    false => own
                        .left
                        .push((one.word.start, "it is declared with others")),
                }
            }
        }
    }
    for (path, at) in used {
        let own = found.entry(path).or_default();
        if !contains(&own.ranges, at) {
            own.left.push((at, "it is still used there"));
        }
    }
    for (path, own) in &mut found {
        own.ranges.sort_by_key(|range| range.start);
        let mut joined: Vec<Range<usize>> = Vec::new();
        for range in own.ranges.drain(..) {
            match joined.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => joined.push(range),
            }
        }
        // Only one of the empty lines around stays.
        if let Some(text) = texts.get(path) {
            for range in &mut joined {
                let is_after_empty = range.start == 0 || text[..range.start].ends_with(b"\n\n");
                if is_after_empty && text.get(range.end) == Some(&b'\n') {
                    range.end += 1;
                }
            }
        }
        own.ranges = joined;
        own.left.sort();
        own.left.dedup();
    }
    found
}

/// Whether `static int a = f(1, 2);` declares only one thing.
fn is_only_one(statement: &[u8]) -> bool {
    let mut depth = 0usize;
    for byte in statement {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return false,
            _ => {}
        }
    }
    true
}
