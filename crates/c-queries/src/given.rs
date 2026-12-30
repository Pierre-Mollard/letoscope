//! What the `#include`s of a file give to it.

use std::ops::Range;

use c_linker::{FileId, Kind, Links, Place, Project, View};
use c_parser::IncludedPath;

use crate::Code;
use crate::definition::of_include;
use crate::system::System;

/// What a file uses of an `#include`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IncludeUses {
    /// The path of the header, as it is written.
    pub path: String,
    /// The offsets of the names, in order.
    pub places: Vec<Range<usize>>,
    /// The names, from the one that is used the most, and how many times.
    pub names: Vec<(String, usize)>,
}

/// The headers that a line leads to, here or in the system.
struct Line<'v> {
    include: &'v IncludedPath,
    files: Vec<FileId>,
    in_system: Vec<FileId>,
}

struct Lines<'p, 'v> {
    project: &'p Project,
    system: Option<System<'p>>,
    all: Vec<Line<'v>>,
}

/// How a header comes from a line.
#[derive(PartialEq)]
enum From {
    Itself,
    Another,
}

impl<'p, 'v> Lines<'p, 'v> {
    fn new(code: &Code<'p>, view: &'v View<'p>) -> Self {
        let (project, system) = (code.project, code.system);
        let in_system = |path: &str| {
            let system = system?;
            system.project.find_file(system.header(path)?)
        };
        let lines = view.file().includes().iter();
        let lines = lines.filter(|include| !include.is_given);
        let lines = lines.map(|include| {
            let files = view.include_at(include.start);
            let files = files.map_or_else(Vec::new, |(_, files)| files);
            let files: Vec<FileId> = files.into_iter().map(|(file, _)| file).collect();
            let mut others: Vec<FileId> = Vec::new();
            if files.is_empty() {
                others.extend(in_system(&include.path));
            }
            // `<stdio.h>` in `queue.h`
            for &file in &files {
                for header in project.headers_of(file).chain([file]) {
                    let includes = project.file(header).includes().iter();
                    others.extend(includes.filter_map(|one| in_system(&one.path)));
                }
            }
            others.sort();
            others.dedup();
            Line {
                include,
                files,
                in_system: others,
            }
        });
        Self {
            project,
            system,
            all: lines.collect(),
        }
    }

    /// Whether a line gives what is in a header, and how.
    fn from(&self, line: &Line, header: FileId, is_system: bool) -> Option<From> {
        let (project, files) = match (is_system, self.system) {
            (true, system) => (system?.project, &line.in_system),
            (false, _) => (self.project, &line.files),
        };
        if files.contains(&header) {
            // In the system, it can come through a header of the project.
            return Some(match is_system && !line.files.is_empty() {
                true => From::Another,
                false => From::Itself,
            });
        }
        let is_seen = files.iter().any(|&file| project.sees(file, header));
        is_seen.then_some(From::Another)
    }

    /// The line for a header. When several ones bring it with others, none of them is the right one.
    fn line_of(&self, header: FileId, is_system: bool) -> Option<&Line<'v>> {
        let found = self.all.iter();
        let found = found.filter_map(|line| Some((line, self.from(line, header, is_system)?)));
        let found: Vec<_> = found.collect();
        let itself = found.iter().find(|(_, how)| *how == From::Itself);
        let only = found.first().filter(|_| found.len() == 1);
        itself.or(only).map(|(line, _)| *line)
    }
}

/// Where a name is declared, for the files that use it: `struct queue;` doesn't give the content of the structure.
pub fn declaring(project: &Project, links: &Links) -> Vec<Place> {
    let defined: Vec<Place> = links.list.iter().map(|link| link.place).collect();
    let is_type = |place: &Place| {
        let kind = project.declared(*place).kind;
        matches!(kind, Kind::Struct | Kind::Union | Kind::Enum)
    };
    if defined.iter().any(is_type) {
        return defined;
    }
    defined
        .into_iter()
        .chain(links.declared.iter().copied())
        .collect()
}

/// The line that gives a name to a file: `#include "queue.h"`. `places` are where it is declared, in the project then in the
/// system. `None` when it is in the file itself, or when nothing gives it.
pub fn include_of<'p>(
    code: &Code<'p>,
    view: &View<'p>,
    places: &[Place],
    in_system: &[Place],
) -> Option<String> {
    if places.iter().any(|place| place.file == view.id()) {
        return None;
    }
    let lines = Lines::new(code, view);
    let own = places.iter().map(|place| (place.file, false));
    let mut all = own.chain(in_system.iter().map(|place| (place.file, true)));
    let line = all.find_map(|(file, is_system)| lines.line_of(file, is_system))?;
    let include = line.include;
    Some(match include.is_local {
        true => format!("#include \"{}\"", include.path),
        false => format!("#include <{}>", include.path),
    })
}

/// What the file uses of the `#include` at this offset: what is declared in its header, and in those that only come with it.
/// The fields are not in it. `None` when there is no `#include` there.
pub fn uses_of_include(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<IncludeUses> {
    let around = code.around(path)?;
    let code = &around.code;
    let view = View::new(code.project, around.file);
    of_include(code, &view, text, offset)?;
    let is_end = |byte: &u8| *byte == b'\n';
    let start = text[..offset]
        .iter()
        .rposition(is_end)
        .map_or(0, |end| end + 1);
    let lines = Lines::new(code, &view);
    let own = lines
        .all
        .iter()
        .position(|line| (start..=offset).contains(&line.include.start))?;
    let is_from_there =
        |file: FileId, is_system: bool| match lines.from(&lines.all[own], file, is_system) {
            Some(From::Itself) => true,
            Some(From::Another) => {
                let mut others = lines.all.iter().enumerate();
                others.all(|(at, line)| at == own || lines.from(line, file, is_system).is_none())
            }
            None => false,
        };
    let mut found = IncludeUses {
        path: lines.all[own].include.path.to_string(),
        ..IncludeUses::default()
    };
    let mut used: Vec<_> = view
        .file()
        .uses()
        .iter()
        .filter(|used| !used.is_local())
        .collect();
    used.sort_by_key(|used| used.start());
    for used in used {
        let Some(links) = view.links(used) else {
            continue;
        };
        let places = declaring(code.project, &links);
        let is_there = match places.is_empty() {
            false => places.iter().any(|place| is_from_there(place.file, false)),
            true => code.system.is_some_and(|system| {
                let name = system.project.find_name(code.project.name(used.name()));
                let places = name.map_or(&[][..], |name| system.project.declared_as(name));
                places.iter().any(|place| is_from_there(place.file, true))
            }),
        };
        // A macro can write the same word several times.
        if !is_there || found.places.last() == Some(&used.word()) {
            continue;
        }
        found.places.push(used.word());
        let name = code.project.name(used.name());
        match found.names.iter_mut().find(|(known, _)| *known == *name) {
            Some((_, count)) => *count += 1,
            None => found.names.push((name.to_owned(), 1)),
        }
    }
    found
        .names
        .sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    Some(found)
}
