//! Questions by name, and not by place: a coding agent has no cursor.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;

use c_linker::pointers::StoredIn;
use c_linker::types::{FieldPlace, Spot};
use c_linker::{Declared, FileId, Kind, LinkKind, Place, Project, Targets, View};
use c_parser::UseKind;

use crate::Code;
use crate::definition::shown_condition;
use crate::known::Known;

/// Something that has a name outside the functions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    /// `function`, `macro`, `struct`...
    pub what: &'static str,
    /// From the folder of the project. It starts with `/` in a header of the system.
    pub path: String,
    pub word: Range<usize>,
    pub range: Range<usize>,
    pub is_defined: bool,
    pub is_static: bool,
    pub when: Option<String>,
    /// Its first lines as one, without the body.
    pub head: String,
}

/// The names that a file and another one share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedNames {
    pub path: String,
    pub names: Vec<String>,
}

/// What a file uses in the others, and what they use in it: the ones that share the most names first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileLinks {
    pub uses: Vec<SharedNames>,
    pub used_by: Vec<SharedNames>,
}

fn what_is(kind: Kind) -> &'static str {
    match kind {
        Kind::Function => "function",
        Kind::Variable => "variable",
        Kind::Macro => "macro",
        Kind::Typedef => "typedef",
        Kind::Struct => "struct",
        Kind::Union => "union",
        Kind::Enum => "enum",
        Kind::EnumValue => "value of an enum",
    }
}

/// `static int run(struct loop *loop)`: on one line, and not too long.
fn head_of(text: &[u8], one: &Declared) -> String {
    const LONGEST: usize = 240;
    let range = one.range().start.min(one.word().start)..one.range().end.max(one.word().end);
    let text = text.get(range).unwrap_or_default();
    // The content of a type or of a function starts there. A macro is shown with what it becomes.
    let end = match one.kind {
        Kind::Macro => None,
        _ => text.iter().position(|byte| *byte == b'{'),
    };
    let head = String::from_utf8_lossy(&text[..end.unwrap_or(text.len())]);
    let words: Vec<&str> = head
        .split_whitespace()
        .filter(|word| *word != "\\")
        .collect();
    let mut head = words.join(" ");
    if head.len() > LONGEST {
        let end = (0..=LONGEST).rev().find(|at| head.is_char_boundary(*at));
        head.truncate(end.unwrap_or_default());
        head.push_str("...");
    }
    head
}

fn named_at(code: &Code, project: &Project, place: Place) -> Named {
    let one = project.declared(place);
    let path = project.file(place.file).path();
    let text = (code.read)(path);
    Named {
        name: project.name(one.name()).to_owned(),
        what: what_is(one.kind),
        path: path.to_owned(),
        word: one.word(),
        range: one.range(),
        is_defined: one.is_defined(),
        is_static: one.is_static(),
        when: shown_condition(&project.condition(place)),
        head: text.map_or_else(String::new, |text| head_of(&text, one)),
    }
}

/// All that has a name, the definitions first. `path` only keeps the files whose path ends like this. Without any in the project,
/// those of the headers of the system.
pub fn named(code: &Code, name: &str, path: Option<&str>) -> Vec<Named> {
    let find = |project: &Project| {
        let places = project
            .find_name(name)
            .map_or(&[][..], |name| project.declared_as(name));
        let is_right = |place: &&Place| is_file(project.file(place.file).path(), path);
        let found = places
            .iter()
            .filter(is_right)
            .map(|&place| named_at(code, project, place));
        let mut found: Vec<Named> = found.collect();
        // The same place on several sides of an `#if` inside it.
        let mut seen = HashSet::new();
        found.retain(|one| seen.insert((one.path.clone(), one.word.start)));
        found.sort_by_key(|one| !one.is_defined);
        found
    };
    let found = find(code.project);
    match code.system.filter(|_| found.is_empty()) {
        Some(system) => find(system.project),
        None => found,
    }
}

/// A field of a structure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedField {
    /// `struct file_operations`
    pub structure: String,
    pub path: String,
    pub word: Range<usize>,
    pub when: Option<String>,
    /// Its type can be the one of a function: the others have nothing to search.
    pub can_be_function: bool,
}

/// The files with a structure that can have a field with this name. A common one is in thousands of them.
pub fn files_with_field(code: &Code, name: &str, path: Option<&str>) -> Vec<FileId> {
    let project = code.project;
    let files = project
        .find_name(name)
        .map_or(&[][..], |name| project.with_field(name));
    let files = files.iter().copied();
    files
        .filter(|&file| is_file(project.file(file).path(), path))
        .collect()
}

/// The structures of a file that have a field with this name.
pub fn fields_named(code: &Code, name: &str, file: FileId) -> Vec<NamedField> {
    let project = code.project;
    let known = Known::new(*code);
    let own = project.file(file).path();
    let Some(types) = known.file(Spot::own(file)) else {
        return Vec::new();
    };
    let fields = types.types.structures.iter().flat_map(|one| &one.fields);
    let fields = fields.filter(|field| field.name.as_deref() == Some(name));
    let found = fields.map(|field| {
        let place = FieldPlace {
            file: Spot::own(file),
            at: field.at,
        };
        let stored = StoredIn {
            name: name.to_owned(),
            places: vec![place],
        };
        NamedField {
            structure: types
                .structure_of(field.at)
                .unwrap_or_else(|| "a structure without a name".into()),
            path: own.to_owned(),
            word: field.at..field.at + name.len(),
            when: shown_condition(project.condition_at(file, field.at)),
            can_be_function: stored.can_be_function(&known),
        }
    });
    found.collect()
}

/// Whether the path of a file ends like the one that is asked.
fn is_file(own: &str, path: Option<&str>) -> bool {
    path.is_none_or(|path| {
        let rest = own.strip_suffix(path.trim_start_matches("./"));
        rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
    })
}

/// What the code of a part of a file needs: each name that it uses, with the best of its definitions, or its declaration. The
/// local names are left out. Then the names that nothing explains.
pub fn needed_by(code: &Code, path: &str, range: &Range<usize>) -> (Vec<Named>, Vec<String>) {
    let project = code.project;
    let Some(file) = project.find_file(path) else {
        return (Vec::new(), Vec::new());
    };
    let view = View::new(project, file);
    let (mut found, mut unknown) = (Vec::new(), BTreeSet::new());
    let mut seen = HashSet::new();
    for used in view.file().uses() {
        let is_there = range.contains(&used.start()) && !used.is_local();
        if !is_there || used.kind == UseKind::FieldCall || !seen.insert(used.name()) {
            continue;
        }
        let Some(links) = view.links(used) else {
            continue;
        };
        let defined = links.list.first().map(|link| link.place);
        match defined.or_else(|| links.declared.first().copied()) {
            Some(place) => {
                let own =
                    place.file == file && range.contains(&project.declared(place).word().start);
                if !own {
                    found.push(named_at(code, project, place));
                }
            }
            None => {
                unknown.insert(project.name(used.name()).to_owned());
            }
        }
    }
    // What the system has is well known: only its name.
    (found, unknown.into_iter().collect())
}

/// What links a file to the others. `None` when it isn't in the project.
pub fn file_links(code: &Code, path: &str) -> Option<FileLinks> {
    let project = code.project;
    let file = project.find_file(path)?;
    let view = View::new(project, file);
    let mut uses: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    let path_of = |place: Place| project.file(place.file).path().to_owned();
    for used in view.file().uses() {
        if used.kind == UseKind::FieldCall {
            continue;
        }
        let Some(links) = view
            .links(used)
            .filter(|links| links.kind != LinkKind::CantTell)
        else {
            continue;
        };
        let defined = links.list.iter().map(|link| link.place);
        for place in defined.chain(links.declared.iter().copied()) {
            if place.file != file {
                uses.entry(path_of(place))
                    .or_default()
                    .insert(project.name(used.name()));
            }
        }
    }
    // A header counts for what it announces, but its functions are in the `.c` file.
    let own = project
        .places(file)
        .filter(|&place| !project.declared(place).is_static() || path.ends_with(".h"));
    let targets = Targets::new(project, own);
    let mut used_by: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for other in targets
        .files(project)
        .into_iter()
        .filter(|&other| other != file)
    {
        let names = View::new(project, other).uses_of(&targets).into_iter();
        let names = names.filter(|one| one.kind != LinkKind::CantTell);
        let names: BTreeSet<&str> = names.map(|one| project.name(one.used.name())).collect();
        if !names.is_empty() {
            used_by.insert(project.file(other).path().to_owned(), names);
        }
    }
    let in_order = |all: BTreeMap<String, BTreeSet<&str>>| {
        let all = all.into_iter().map(|(path, names)| SharedNames {
            path,
            names: names.into_iter().map(str::to_owned).collect(),
        });
        let mut all: Vec<_> = all.collect();
        all.sort_by_key(|one| std::cmp::Reverse(one.names.len()));
        all
    };
    Some(FileLinks {
        uses: in_order(uses),
        used_by: in_order(used_by),
    })
}
