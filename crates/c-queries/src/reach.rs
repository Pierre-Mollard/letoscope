//! Where something is used, only to count it.

use c_linker::{FileId, Kind};
use c_parser::{Condition, UseKind};

use crate::uses::{Search, uses};
use crate::{Code, Thing};

/// The uses of something, cut into files as [`Search`].
pub struct ReachSearch<'p> {
    code: Code<'p>,
    search: Search<'p>,
}

/// The uses of one file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileReach {
    pub path: String,
    pub uses: usize,
    /// The condition of each use that isn't always there.
    pub conditions: Vec<String>,
}

/// What is left of something that is gone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Left {
    /// The files that still use its name, and where.
    pub places: Vec<(String, usize)>,
    /// Something else with this name is still there.
    pub has_other: bool,
}

/// The uses of what is at a place. `None` when there is no name.
pub fn reach<'p>(
    code: &Code<'p>,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<ReachSearch<'p>> {
    let search = uses(code, path, text, offset)?;
    Some(ReachSearch {
        code: *code,
        search,
    })
}

impl ReachSearch<'_> {
    pub fn count(&self) -> usize {
        self.search.count()
    }

    pub fn in_file(&self, number: usize) -> FileReach {
        let project = self.code.project;
        let (path, found) = self.search.in_file(number);
        let file = project.find_file(path);
        let uses = found.list.iter().filter(|one| !one.is_declaration);
        let mut reach = FileReach {
            path: path.to_owned(),
            ..FileReach::default()
        };
        for one in uses {
            reach.uses += 1;
            let when = file.map(|file| project.condition_at(file, one.word.start));
            let when = when.filter(|when| **when != Condition::Always);
            reach.conditions.extend(when.map(ToString::to_string));
        }
        reach
    }
}

/// What still uses a name that a change has removed.
pub fn left_of(code: &Code, name: &str) -> Left {
    /// More places than this say nothing more.
    const MOST: usize = 50;
    let project = code.project;
    let mut left = Left::default();
    let Some(id) = project.find_name(name) else {
        return left;
    };
    let mut places = project.declared_as(id).iter();
    if places.any(|&place| project.declared(place).is_defined()) {
        left.has_other = true;
        return left;
    }
    let in_file = |&file: &FileId| {
        let content = project.file(file);
        let uses = content.uses().iter();
        let uses = uses.filter(move |used| {
            used.name() == id && !used.is_local() && used.kind != UseKind::FieldCall
        });
        uses.map(|used| (content.path().to_owned(), used.start()))
    };
    left.places = project
        .used_in(id)
        .iter()
        .flat_map(in_file)
        .take(MOST)
        .collect();
    left
}

/// Where something is defined, when nothing in the project uses it. Only what can be useless: not a type.
pub fn unused(code: &Code, name: &str) -> Option<(String, usize)> {
    let project = code.project;
    let id = project.find_name(name)?;
    if !project.used_in(id).is_empty() {
        return None;
    }
    let mut places = project
        .declared_as(id)
        .iter()
        .map(|&place| (place.file, project.declared(place)));
    let (file, one) = places.find(|(_, one)| {
        one.is_defined() && matches!(one.kind, Kind::Function | Kind::Variable | Kind::Macro)
    })?;
    Some((project.file(file).path().to_owned(), one.word().start))
}

impl Thing {
    /// `function`, `macro`, `variable` or `type`.
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            Kind::Function => "function",
            Kind::Macro => "macro",
            Kind::Variable => "variable",
            _ => "type",
        }
    }
}
