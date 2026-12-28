//! Where a name is defined.

use std::collections::HashSet;
use std::ops::Range;

use c_linker::{FileId, Kind, Link, LinkKind, OtherPlace, Project, View};
use c_parser::Condition;

use crate::Code;
use crate::at::At;
use crate::elsewhere;
use crate::field::{FieldAt, is_after_access};
use crate::known::Known;
use crate::local::Local;
use crate::uses::{announced, defined};
use c_linker::system::InSystem;
use c_linker::types::Spot;

/// How sure an answer is, from the best one.
pub use c_linker::LinkKind as Sure;

/// What a name leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definitions {
    /// The name, or the path of an `#include`.
    pub name: String,
    pub sure: Sure,
    /// The best one first. When the definition is outside the project, where it is declared.
    pub places: Vec<Place>,
    /// They are all in other builds than the one that is selected.
    pub is_left_out: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// From the folder of the project. It starts with `/` in a header of the system.
    pub path: String,
    /// The offsets of the name, in bytes. For an `#include`, the start of the file.
    pub word: Range<usize>,
    /// When the name leads there, if it isn't always.
    pub when: Option<String>,
}

pub type Links = Vec<(c_linker::Place, Condition)>;

/// Where the name at this offset of a file is defined, or the file that an `#include` gives. `code` is the text of
/// the file, as the project knows it. `None` when there is no name there.
pub fn definition(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Definitions> {
    in_all_builds(code, path, text, offset).map(|found| code.keep_build(found))
}

fn in_all_builds(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Definitions> {
    let around = code.around(path)?;
    let (code, file) = (around.code, around.file);
    let view = View::new(code.project, file);
    let known = Known::new(code);
    if let Some(found) = elsewhere::of_text(code.project, &view, offset) {
        return Some(found);
    }
    match what_is_at(&view, text, offset, &known)? {
        Found::Name(at) => {
            let mut found = of_name(code.project, &view, &at)?;
            if let Some(system) = known.at_in_system(&around, &view, &at) {
                add_system(&code, &mut found, &system);
            }
            Some(found)
        }
        Found::Include => of_include(&code, &view, text, offset),
        Found::Local(local) => Some(of_local(code.project, file, local)),
        Found::Field(field) => Some(of_field(&known, field)),
    }
}

/// Where the name at this offset of a file is announced: the prototypes of a function, the `extern` of a variable. Those
/// that the file sees come alone. Without any, it is the same as [`definition`].
pub fn declaration(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Definitions> {
    let around = code.around(path)?;
    let (project, file) = (around.code.project, around.file);
    let view = View::new(project, file);
    let known = Known::new(around.code);
    let Found::Name(at) = what_is_at(&view, text, offset, &known)? else {
        return definition(code, path, text, offset);
    };
    let used = at.uses.iter().filter_map(|used| {
        let links = view.links(used)?;
        Some((used.name(), None, links.as_ref().clone()))
    });
    let own = at.declared.iter().map(|&place| {
        let declared = project.declared(place);
        (declared.name(), Some(place), view.links_of(declared))
    });
    let all: Vec<_> = used.chain(own).collect();
    let seen = all.iter().flat_map(|(_, _, links)| &links.declared);
    let mut places: Vec<_> = seen.copied().collect();
    if places.iter().all(|place| at.declared.contains(place)) {
        let all = all.iter().flat_map(|(name, own, links)| {
            announced(project, *name, &defined(project, *own, links), links)
        });
        places = all.collect();
    }
    places.sort();
    places.dedup();
    // From one of them, the others.
    if places.iter().any(|place| !at.declared.contains(place)) {
        places.retain(|place| !at.declared.contains(place));
    }
    if places.is_empty() {
        return definition(code, path, text, offset);
    }
    let kind = all.iter().map(|(_, _, links)| links.kind).max()?;
    let places = places.into_iter().map(|place| Place {
        path: project.file(place.file).path().to_owned(),
        word: project.declared(place).word(),
        when: shown_condition(&project.condition(place)),
    });
    Some(Definitions {
        name: at.name(project).to_owned(),
        // Several definitions can share a declaration.
        sure: if kind == LinkKind::CantTell {
            Sure::CantTell
        } else {
            Sure::Certain
        },
        places: places.collect(),
        is_left_out: false,
    })
}

fn add_system(code: &Code, found: &mut Definitions, system: &InSystem) {
    let Some(project) = code.system.map(|system| system.project) else {
        return;
    };
    let own = |place: &c_linker::Place| {
        let path = code.project.file(place.file).path();
        (path, code.project.declared(*place).word())
    };
    let is_hidden = |one: &Place| {
        let mut hidden = system.hidden.iter().map(own);
        system.is_instead || hidden.any(|(path, word)| one.path == path && one.word == word)
    };
    found.places.retain(|one| !is_hidden(one));
    found.sure = if found.places.is_empty() {
        system.sure()
    } else {
        found.sure.max(Sure::DependsOnBuild)
    };
    let places = system.places.iter().map(|(place, when)| Place {
        path: project.file(place.file).path().to_owned(),
        word: project.declared(*place).word(),
        when: shown_condition(when),
    });
    found.places.extend(places);
}

/// What the cursor is on.
pub enum Found<'p> {
    /// Something that the linker follows.
    Name(At<'p>),
    Include,
    Local(Local),
    Field(FieldAt),
}

pub fn what_is_at<'p>(
    view: &View<'p>,
    code: &[u8],
    offset: usize,
    known: &Known<'p>,
) -> Option<Found<'p>> {
    let (project, file) = (known.code.project, view.id());
    let at = At::find(project, view, offset);
    let field = || FieldAt::find(known, Spot::own(file), code, offset);
    // `a->run(b)`: the linker only knows which functions are stored in a field with this name.
    if at.as_ref().is_some_and(At::is_field) {
        let field = field().filter(|field| !field.is_guess);
        return field.map(Found::Field).or(at.map(Found::Name));
    }
    if let Some(at) = at {
        return Some(Found::Name(at));
    }
    if of_include(&known.code, view, code, offset).is_some() {
        return Some(Found::Include);
    }
    let local = || Local::find(project, file, code, offset);
    if is_after_access(code, offset) {
        return field()
            .map(Found::Field)
            .or_else(|| local().map(Found::Local));
    }
    local()
        .map(Found::Local)
        .or_else(|| field().map(Found::Field))
}

pub fn of_field(known: &Known, field: FieldAt) -> Definitions {
    let sure = field.places.iter().map(|(_, sure)| *sure).max();
    let places = field.places.iter().map(|(place, _)| Place {
        path: known.path(place.file).to_owned(),
        word: place.at..place.at + field.name.len(),
        when: known.condition_at(place),
    });
    Definitions {
        places: places.collect(),
        name: field.name,
        sure: sure.unwrap_or(Sure::CantTell),
        is_left_out: false,
    }
}

/// With several declarations, each one is on a side of an `#if`.
fn of_local(project: &Project, file: FileId, local: Local) -> Definitions {
    let is_alone = local.declared.len() < 2;
    let places = local.declared.into_iter().map(|word| Place {
        path: project.file(file).path().to_owned(),
        when: shown_condition(project.condition_at(file, word.start)),
        word,
    });
    Definitions {
        name: local.name,
        sure: if is_alone {
            Sure::Certain
        } else {
            Sure::DependsOnBuild
        },
        places: places.collect(),
        is_left_out: false,
    }
}

fn of_name(project: &Project, view: &View, at: &At) -> Option<Definitions> {
    let mut others = Vec::new();
    let used = at.uses.iter().filter_map(|used| view.links(used));
    let used = used.map(|links| {
        others.extend(&links.elsewhere);
        (links.kind, of_links(project, &links))
    });
    let mut all: Vec<(Sure, Links)> = used.collect();
    let declared = at.declared.iter();
    let declared = declared.map(|&place| from_declaration(project, view, place, &mut others));
    all.extend(declared);
    others.sort();
    others.dedup();
    // What is found in the project is enough. It is only as sure as the weakest answer.
    let is_inside = |sure: Sure| sure < Sure::Outside;
    let inside = all.iter().map(|(sure, _)| *sure);
    let inside = inside.filter(|&sure| is_inside(sure)).max();
    let sure = inside.or_else(|| all.iter().map(|(sure, _)| *sure).min())?;
    all.retain(|(own, _)| is_inside(*own) == is_inside(sure));
    // A macro can make a function `static` or not: this is still one place.
    let mut known = HashSet::new();
    let places = all.into_iter().flat_map(|(_, found)| found);
    let places = places.filter_map(|(place, when)| {
        let word = project.declared(place).word();
        known.insert((place.file, word.start)).then(|| Place {
            path: project.file(place.file).path().to_owned(),
            word,
            when: shown_condition(&when),
        })
    });
    let others = others.into_iter();
    let places = places.chain(others.map(|place| elsewhere::place_of(project, place)));
    Some(Definitions {
        name: at.name(project).to_owned(),
        sure,
        places: places.collect(),
        is_left_out: false,
    })
}

/// From a declaration, its definition. From a definition, where it is announced, or itself.
fn from_declaration(
    project: &Project,
    view: &View,
    own: c_linker::Place,
    others: &mut Vec<OtherPlace>,
) -> (Sure, Links) {
    let declared = project.declared(own);
    let links = view.links_of(declared);
    let (sure, mut found) = if declared.is_defined() {
        let announced = links.declared.iter();
        let announced = announced.map(|&place| (place, Condition::Always));
        (Sure::Certain, announced.collect())
    } else {
        others.extend(&links.elsewhere);
        (links.kind, of_links(project, &links))
    };
    found.retain(|(place, _)| *place != own);
    if found.is_empty() && (declared.is_defined() || links.elsewhere.is_empty()) {
        found.push((own, Condition::Always));
    }
    (sure, found)
}

/// The definitions, then the declarations when they say something more.
pub fn of_links(project: &Project, links: &c_linker::Links) -> Links {
    let list = links.list.iter();
    let mut found: Links = list
        .map(|link| (link.place, link.condition.clone()))
        .collect();
    // A name can be a macro in some builds, and a function that is only declared in the others.
    let is_macro = |link: &Link| project.declared(link.place).kind == Kind::Macro;
    if links.kind != LinkKind::Certain
        && links.elsewhere.is_empty()
        && links.list.iter().all(is_macro)
    {
        let declared = links.declared.iter();
        found.extend(declared.map(|&place| (place, project.condition(place).into_owned())));
    }
    found
}

pub fn shown_condition(when: &Condition) -> Option<String> {
    (*when != Condition::Always).then(|| when.to_string())
}

pub fn of_include(code: &Code, view: &View, text: &[u8], offset: usize) -> Option<Definitions> {
    let is_end = |byte: &u8| *byte == b'\n';
    let before = text.get(..offset)?;
    let start = before.iter().rposition(is_end).map_or(0, |end| end + 1);
    let mut includes = view.file().includes().iter();
    let include = includes.find(|include| (start..=offset).contains(&include.start))?;
    let (kind, files) = view.include_at(include.start)?;
    let places = files.iter().map(|(file, when)| Place {
        path: code.project.file(*file).path().to_owned(),
        word: 0..0,
        when: shown_condition(when),
    });
    let mut places: Vec<Place> = places.collect();
    let mut sure = kind;
    let system = code.system.filter(|_| places.is_empty());
    if let Some(path) = system.and_then(|system| system.header(&include.path)) {
        sure = Sure::Certain;
        places.push(Place {
            path: path.to_owned(),
            word: 0..0,
            when: None,
        });
    }
    Some(Definitions {
        name: include.path.to_string(),
        sure,
        places,
        is_left_out: false,
    })
}
