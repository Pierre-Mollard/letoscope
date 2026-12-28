//! The names that the C code shares with other languages: assembly, linker scripts and device trees. The linker has them all.

use c_linker::{Links, OtherKind, OtherName, OtherPlace, Project, Targets, View};

use crate::Code;
use crate::calls::{Call, Callable};
use crate::definition::{Definitions, Place, Sure, shown_condition};
use crate::known::Known;
use crate::outline::SymbolKind;
use crate::uses::{Search, Subject, Use};

/// The text under the cursor, when it is one that the other languages can have: `.compatible = "vendor,chip"`. With the field
/// that gets it, if it isn't a macro.
fn text_at<'p>(
    view: &View,
    project: &'p Project,
    offset: usize,
) -> Option<(&'p str, Option<&'p str>)> {
    let (text, field) = view.file().given_text_at(project, offset)?;
    let is_there = |place: &OtherPlace| is_for(project, *place, field);
    project
        .elsewhere(text)
        .iter()
        .any(is_there)
        .then_some((text, field))
}

fn is_for(project: &Project, place: OtherPlace, field: Option<&str>) -> bool {
    match project.other_name(place).1.kind {
        OtherKind::Text(own) => field.is_none_or(|field| field == own),
        OtherKind::Symbol => false,
    }
}

pub(crate) fn place_of(project: &Project, place: OtherPlace) -> Place {
    let (path, one) = project.other_name(place);
    Place {
        path: path.to_owned(),
        word: one.word(),
        when: None,
    }
}

/// From the text of a device in the C code, the device trees.
pub(crate) fn of_text(project: &Project, view: &View, offset: usize) -> Option<Definitions> {
    let (text, field) = text_at(view, project, offset)?;
    let places = project.elsewhere(text).iter().copied();
    let places = places.filter(|&place| is_for(project, place, field));
    let places: Vec<Place> = places.map(|place| place_of(project, place)).collect();
    Some(Definitions {
        name: text.to_owned(),
        sure: sure_with(places.len()),
        places,
        is_left_out: false,
    })
}

fn sure_with(count: usize) -> Sure {
    match count {
        0 => Sure::Outside,
        1 => Sure::Certain,
        _ => Sure::DependsOnBuild,
    }
}

/// Where a name of another language is defined: the function that some assembly calls, or the drivers of a device. `path` is
/// the file of the name.
pub fn definition_from(code: &Code, path: &str, name: &OtherName) -> Definitions {
    let project = code.project;
    let (sure, places) = match name.kind {
        OtherKind::Text(field) => {
            let drivers = project.given_texts(&name.name, field).into_iter();
            let places = drivers.map(|(file, start)| Place {
                path: project.file(file).path().to_owned(),
                word: start as usize..start as usize + name.name.len(),
                when: shown_condition(project.condition_at(file, start as usize)),
            });
            let places: Vec<_> = places.collect();
            (sure_with(places.len()), places)
        }
        OtherKind::Symbol => {
            let links = project.links_from(path, name);
            (links.kind, places_of(project, &links))
        }
    };
    let found = Definitions {
        name: name.name.to_string(),
        sure,
        places,
        is_left_out: false,
    };
    code.keep_build(found)
}

fn places_of(project: &Project, links: &Links) -> Vec<Place> {
    let own = links.list.iter().map(|link| Place {
        path: project.file(link.place.file).path().to_owned(),
        word: project.declared(link.place).word(),
        when: shown_condition(&link.condition),
    });
    let others = links
        .elsewhere
        .iter()
        .map(|&place| place_of(project, place));
    own.chain(others).collect()
}

/// Where the C code declares the function or the variable of another language: a path and an offset.
pub fn declaration_of(code: &Code, name: &OtherName) -> Option<(String, usize)> {
    let project = code.project;
    let declared = project.declared_as(project.find_name(&name.name)?).iter();
    let mut declared = declared.filter(|&&place| {
        let one = project.declared(place);
        name.kind == OtherKind::Symbol && one.is_symbol() && !one.is_static()
    });
    let place = *declared.next()?;
    let path = project.file(place.file).path().to_owned();
    Some((path, project.declared(place).start()))
}

/// All the places of a name of another language: in the C code, and in the other languages.
pub fn uses_from<'p>(code: &Code<'p>, name: &OtherName) -> Search<'p> {
    match name.kind {
        OtherKind::Text(field) => of_given_text(code, &name.name, Some(field)),
        OtherKind::Symbol => of_symbol(code, &name.name),
    }
}

/// From the text of a device in the C code.
pub(crate) fn uses_of_text<'p>(
    code: &Code<'p>,
    view: &View<'p>,
    offset: usize,
) -> Option<Search<'p>> {
    let (text, field) = text_at(view, code.project, offset)?;
    Some(of_given_text(code, text, field))
}

fn of_given_text<'p>(code: &Code<'p>, text: &str, field: Option<&str>) -> Search<'p> {
    let project = code.project;
    let others = project.elsewhere(text).iter().copied();
    let mut others = others
        .filter(|&place| is_for(project, place, field))
        .peekable();
    // A macro can be for any field.
    let field = field.or_else(|| match project.other_name(*others.peek()?).1.kind {
        OtherKind::Text(own) => Some(own),
        OtherKind::Symbol => None,
    });
    let places = project.given_texts(text, field.unwrap_or_default());
    let mut files: Vec<_> = places.iter().map(|(file, _)| *file).collect();
    files.dedup();
    let word = |start: u32| start as usize..start as usize + text.len();
    let places = places.into_iter().map(|(file, start)| (file, word(start)));
    Search {
        name: text.to_owned(),
        known: Known::new(*code),
        subject: Subject::Text(places.collect()),
        files,
        elsewhere: by_file(project, others),
    }
}

fn of_symbol<'p>(code: &Code<'p>, name: &str) -> Search<'p> {
    let project = code.project;
    let id = project.find_name(name);
    let declared = id
        .map_or(&[][..], |id| project.declared_as(id))
        .iter()
        .copied();
    let declared = declared.filter(|&place| {
        let one = project.declared(place);
        one.is_symbol() && !one.is_static()
    });
    let declared: Vec<_> = declared.collect();
    let is_defined = declared
        .iter()
        .any(|&place| project.declared(place).is_defined());
    let targets = id.map(|id| match is_defined {
        true => Targets::new(project, declared.iter().copied()),
        false => Targets::outside(id),
    });
    let targets: Vec<Targets> = targets.into_iter().collect();
    let using = targets.iter().flat_map(|targets| targets.files(project));
    let mut files: Vec<_> = using
        .chain(declared.iter().map(|place| place.file))
        .collect();
    files.sort();
    files.dedup();
    Search {
        name: name.to_owned(),
        known: Known::new(*code),
        subject: Subject::Name {
            targets,
            others: Vec::new(),
            declared,
            field: None,
        },
        files,
        elsewhere: symbols(project, name),
    }
}

/// Where the other languages have a function or a variable.
pub(crate) fn symbols(project: &Project, name: &str) -> Vec<(String, Vec<Use>)> {
    let places = project.elsewhere(name).iter().copied();
    let is_symbol = |place: &OtherPlace| project.other_name(*place).1.kind == OtherKind::Symbol;
    by_file(project, places.filter(is_symbol))
}

/// They are in the order of the files.
fn by_file(project: &Project, places: impl Iterator<Item = OtherPlace>) -> Vec<(String, Vec<Use>)> {
    let mut found: Vec<(String, Vec<Use>)> = Vec::new();
    for place in places {
        let (path, one) = project.other_name(place);
        if found.last().is_none_or(|(last, _)| last != path) {
            found.push((path.to_owned(), Vec::new()));
        }
        let list = &mut found.last_mut().expect("it was just added").1;
        list.push(Use {
            word: one.word(),
            is_declaration: one.is_definition,
            is_sure: true,
            through: None,
        });
    }
    found
}

/// Who calls a function in a file of another language: the last name that is defined before each use.
pub(crate) fn calls_in(project: &Project, path: &str, uses: &[Use]) -> Vec<Call> {
    let names = project.other_file(path).map_or(&[][..], |file| &file.names);
    let mut found: Vec<Call> = Vec::new();
    for used in uses.iter().filter(|used| !used.is_declaration) {
        let before = names.partition_point(|one| (one.start as usize) < used.word.start);
        let mut before = names[..before].iter().rev();
        let Some(around) = before.find(|one| one.is_definition) else {
            continue;
        };
        // `EXPORT_SYMBOL(f)` after `f`.
        if names
            .iter()
            .any(|one| one.word() == used.word && one.name == around.name)
        {
            continue;
        }
        if let Some(call) = found
            .iter_mut()
            .find(|call| call.other.word == around.word())
        {
            call.places.push(used.word.clone());
            continue;
        }
        found.push(Call {
            other: Callable {
                name: around.name.to_string(),
                kind: Some(SymbolKind::Function),
                path: path.to_owned(),
                word: around.word(),
                range: around.word().start..used.word.end,
                when: None,
            },
            places: vec![used.word.clone()],
            // It can also take its address.
            sure: Sure::CantTell,
            through: None,
            is_possible: false,
        });
    }
    found
}
