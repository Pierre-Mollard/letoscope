//! What a name is: its code, its comment, and when it is there.

use std::ops::Range;

use c_linker::{Kind, OtherPlace, Place, View};
use c_parser::Condition;

use crate::Code;
use crate::at::At;
use crate::definition::{Found, Links, Sure, of_include, of_links, shown_condition, what_is_at};
use crate::doc::Doc;
use crate::expand::becomes;
use crate::field::FieldAt;
use crate::given::{declaring, include_of, uses_of_include};
use crate::known::Known;
use crate::local::Local;
use crate::text::Text;
use c_linker::system::InSystem;
use c_linker::types::Spot;

/// With more definitions than this, only the first ones are shown.
const MOST_SHOWN: usize = 4;

/// What is shown about a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hover {
    /// The offsets of the word under the cursor.
    pub word: Range<usize>,
    pub name: String,
    pub sure: Sure,
    /// The best one first. Not all of them when there are too many.
    pub shown: Vec<Shown>,
    /// How many there are.
    pub count: usize,
    /// How many others are in other builds than the one that is selected.
    pub others: usize,
    /// All of them are in other builds.
    pub is_left_out: bool,
    /// The line of the file that gives the name, when it isn't the one of the header that is shown: `#include "all.h"`.
    pub include: Option<String>,
    /// On an `#include`, what the file uses of it, and how many times.
    pub used: Vec<(String, usize)>,
}

/// A definition of the name, or a declaration when it is defined outside the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub path: String,
    /// The offset of the name.
    pub start: usize,
    /// The signature of a function, the content of a type, a macro... Empty for a file.
    pub code: String,
    /// The comment written with it, or else with its declaration.
    pub comment: Option<String>,
    /// When it is there, if it isn't always.
    pub when: Option<String>,
    /// The structure of a field.
    pub inside: Option<String>,
    /// What a macro becomes there, once all the macros that are in it are replaced too.
    pub becomes: Option<String>,
    /// Its value, when it is a constant.
    pub value: Option<i64>,
}

/// What the name at this offset of a file is. `code` is the text of the file, as the project knows it.
pub fn hover(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Hover> {
    in_all_builds(code, path, text, offset).map(|found| code.keep_shown(found))
}

fn in_all_builds(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Hover> {
    let around = code.around(path)?;
    let (code, project) = (around.code, around.code.project);
    let view = View::new(project, around.file);
    let known = Known::new(code);
    match what_is_at(&view, text, offset, &known)? {
        Found::Name(at) => {
            let mut found = of_name(&known, &view, &at, text, around.is_system)?;
            let system = known.at_in_system(&around, &view, &at);
            if let Some(system) = &system {
                add_system(&code, &mut found, system);
            }
            let links = at.uses.iter().filter_map(|used| view.links(used));
            let mut places: Vec<Place> = at.declared.clone();
            for links in links {
                places.extend(declaring(project, &links));
            }
            let in_system = system.iter().flat_map(|system| &system.places);
            let in_system: Vec<Place> = in_system.map(|(place, _)| *place).collect();
            found.include = include_of(&code, &view, &places, &in_system).filter(|include| {
                let path = include.split(['"', '<', '>']).nth(1).unwrap_or_default();
                !found.shown.iter().any(|one| one.path.ends_with(path))
            });
            Some(found)
        }
        Found::Include => {
            let found = of_include(&code, &view, text, offset)?;
            let shown = found.places.iter().take(MOST_SHOWN).map(|place| Shown {
                path: place.path.clone(),
                start: 0,
                code: String::new(),
                comment: None,
                when: place.when.clone(),
                inside: None,
                becomes: None,
                value: None,
            });
            Some(Hover {
                word: offset..offset,
                name: found.name,
                sure: found.sure,
                shown: shown.collect(),
                count: found.places.len(),
                others: 0,
                is_left_out: false,
                include: None,
                used: uses_of_include(&code, path, text, offset)
                    .map(|found| found.names)
                    .unwrap_or_default(),
            })
        }
        Found::Local(local) => Some(of_local(&known, &view, text, &local)),
        Found::Field(field) => Some(of_field(&known, &field)),
    }
}

/// What the header says of a parameter of the function that is defined at this offset.
fn of_announced(known: &Known, view: &View, name: &str, at: usize) -> Option<String> {
    let project = known.code.project;
    let mut around = project.places(view.id()).filter(|&place| {
        let declared = project.declared(place);
        declared.kind == Kind::Function && declared.is_defined() && declared.range().contains(&at)
    });
    let declared = project.declared(around.next()?);
    let code = known.text(Spot::own(view.id()))?;
    // Not a variable in its code.
    let head = code.get(declared.start()..at)?;
    if head.contains(&b'{') {
        return None;
    }
    view.links_of(declared).declared.iter().find_map(|&place| {
        let bytes = known.text(Spot::own(place.file))?;
        let text = Text::new(project.file(place.file).path(), &bytes);
        let comment = text.comment(&project.declared(place).range())?;
        let doc = Doc::read(&comment)?;
        Some(format!("@brief {}", doc.parameter(name)?))
    })
}

fn of_local(known: &Known, view: &View, code: &[u8], local: &Local) -> Hover {
    let project = known.code.project;
    let path = view.file().path();
    let text = Text::new(path, code);
    let of_parameter = |word: &Range<usize>| {
        let own = text.comment_of_part(&local.name, word.start);
        own.or_else(|| of_announced(known, view, &local.name, word.start))
    };
    let shown = local.declared.iter().map(|word| Shown {
        path: path.to_owned(),
        start: word.start,
        code: text.of_local(word.start),
        comment: of_parameter(word),
        when: shown_condition(project.condition_at(view.id(), word.start)),
        inside: None,
        becomes: None,
        value: None,
    });
    let is_alone = local.declared.len() < 2;
    Hover {
        word: local.word.clone(),
        name: local.name.clone(),
        sure: if is_alone {
            Sure::Certain
        } else {
            Sure::DependsOnBuild
        },
        shown: shown.take(MOST_SHOWN).collect(),
        count: local.declared.len(),
        others: 0,
        is_left_out: false,
        include: None,
        used: Vec::new(),
    }
}

fn of_field(known: &Known, field: &FieldAt) -> Hover {
    let shown = field
        .places
        .iter()
        .take(MOST_SHOWN)
        .filter_map(|(place, _)| {
            let path = known.path(place.file);
            let bytes = known.text(place.file)?;
            let text = Text::new(path, &bytes);
            let types = known.file(place.file);
            Some(Shown {
                path: path.to_owned(),
                start: place.at,
                code: text.of_local(place.at),
                comment: text
                    .comment(&text.around(place.at))
                    .or_else(|| text.comment_of_part(&field.name, place.at)),
                when: known.condition_at(place),
                inside: types.and_then(|types| types.structure_of(place.at)),
                becomes: None,
                value: None,
            })
        });
    let sure = field.places.iter().map(|(_, sure)| *sure).max();
    Hover {
        word: field.word.clone(),
        name: field.name.clone(),
        sure: sure.unwrap_or(Sure::CantTell),
        shown: shown.collect(),
        count: field.places.len(),
        others: 0,
        is_left_out: false,
        include: None,
        used: Vec::new(),
    }
}

fn add_system(code: &Code, found: &mut Hover, system: &InSystem) {
    let Some(project) = code.system.map(|system| system.project) else {
        return;
    };
    let own = |place: &Place| {
        let path = code.project.file(place.file).path();
        (path, code.project.declared(*place).start())
    };
    let is_hidden = |one: &Shown| {
        let mut hidden = system.hidden.iter().map(own);
        system.is_instead || hidden.any(|(path, start)| one.path == path && one.start == start)
    };
    let count = found.shown.len();
    found.shown.retain(|one| !is_hidden(one));
    found.count -= count - found.shown.len();
    found.sure = if found.shown.is_empty() {
        found.count = 0;
        system.sure()
    } else {
        found.sure.max(Sure::DependsOnBuild)
    };
    found.count += system.places.len();
    let shown = system.places.iter().filter_map(|(place, when)| {
        let declared = project.declared(*place);
        let path = project.file(place.file).path();
        let bytes = (code.read)(path)?;
        let text = Text::new(path, &bytes);
        Some(Shown {
            path: path.to_owned(),
            start: declared.start(),
            code: text.of_declaration(project, *place),
            comment: text.comment(&declared.range()),
            when: shown_condition(when),
            inside: None,
            becomes: None,
            value: None,
        })
    });
    let left = MOST_SHOWN.saturating_sub(found.shown.len());
    found.shown.extend(shown.take(left));
}

fn of_name(
    types: &Known,
    view: &View,
    at: &At,
    code_text: &[u8],
    is_system: bool,
) -> Option<Hover> {
    let code = &types.code;
    let (project, read) = (code.project, code.read);
    let mut found: Links = Vec::new();
    // Where it is announced: the comment is often there.
    let mut announced: Vec<Place> = Vec::new();
    // In other languages.
    let mut elsewhere: Vec<OtherPlace> = Vec::new();
    let mut sure = None;
    let mut add = |own: Sure, links: Links| {
        let is_better = own < Sure::Outside;
        let was_better = sure.is_some_and(|sure| sure < Sure::Outside);
        if is_better && !was_better {
            found.clear();
        }
        if is_better || !was_better {
            found.extend(links);
            sure = Some(if is_better && was_better {
                own.max(sure.unwrap_or(own))
            } else {
                own
            });
        }
    };
    // What is under the cursor comes first.
    for &own in &at.declared {
        let declared = project.declared(own);
        let links = view.links_of(declared);
        announced.extend(&links.declared);
        if declared.is_defined() {
            add(
                Sure::Certain,
                vec![(own, project.condition(own).into_owned())],
            );
            continue;
        }
        elsewhere.extend(&links.elsewhere);
        let mut definitions = of_links(project, &links);
        if definitions.is_empty() {
            definitions.push((own, Condition::Always));
        }
        announced.push(own);
        add(links.kind, definitions);
    }
    for used in &at.uses {
        let Some(links) = view.links(used) else {
            continue;
        };
        announced.extend(&links.declared);
        elsewhere.extend(&links.elsewhere);
        let mut definitions = of_links(project, &links);
        // The signature and the comment are not in the assembly.
        if definitions.is_empty() && !links.elsewhere.is_empty() {
            let declared = links.declared.iter().take(1);
            definitions.extend(declared.map(|&place| (place, Condition::Always)));
        }
        add(links.kind, definitions);
    }
    let sure = sure?;
    let start = |place: Place| (place.file, project.declared(place).start());
    let mut known = Vec::new();
    found.retain(|(place, _)| {
        let is_new = !known.contains(&start(*place));
        known.push(start(*place));
        is_new
    });
    // Only the first ones are shown.
    let others = code.in_build(|selected| {
        let is_out = |(place, _): &(Place, Condition)| selected.has(*place) == Some(false);
        let count = found.iter().filter(|one| is_out(one)).count();
        if count < found.len() {
            found.retain(|one| !is_out(one));
            return count;
        }
        0
    });
    announced.sort();
    announced.dedup();
    let show = |(place, when): &(Place, Condition)| {
        let path = project.file(place.file).path();
        let bytes = read(path)?;
        let text = Text::new(path, &bytes);
        let declared = project.declared(*place);
        let own = text.comment(&declared.range()).or_else(|| {
            let is_value = declared.kind == Kind::EnumValue;
            let name = project.name(declared.name());
            is_value.then(|| text.comment_of_part(name, declared.start()))?
        });
        let of_announced = || {
            announced.iter().find_map(|other| {
                let path = project.file(other.file).path();
                let bytes = read(path)?;
                Text::new(path, &bytes).comment(&project.declared(*other).range())
            })
        };
        let becomes = (declared.kind == Kind::Macro).then(|| {
            let definition = bytes.get(declared.start()..declared.range().end)?;
            let word = at.word(project);
            becomes(
                types,
                Spot {
                    is_system,
                    file: view.id(),
                },
                code_text,
                word,
                definition,
            )
        });
        let becomes = becomes.flatten();
        Some(Shown {
            path: path.to_owned(),
            start: project.declared(*place).start(),
            code: text.of_declaration(project, *place),
            comment: own.or_else(of_announced),
            when: shown_condition(when),
            inside: None,
            value: becomes.as_ref().and_then(|one| one.value),
            becomes: becomes.map(|one| one.text),
        })
    };
    elsewhere.sort();
    elsewhere.dedup();
    let show_other = |&place: &OtherPlace| {
        let (path, one) = project.other_name(place);
        let bytes = read(path)?;
        let is_end = |byte: &u8| *byte == b'\n';
        let start = bytes.get(..one.word().start)?.iter().rposition(is_end);
        let line = bytes
            .get(start.map_or(0, |end| end + 1)..)?
            .split(is_end)
            .next()?;
        Some(Shown {
            path: path.to_owned(),
            start: one.word().start,
            code: String::from_utf8_lossy(line).trim().to_owned(),
            comment: None,
            when: None,
            inside: None,
            value: None,
            becomes: None,
        })
    };
    let count = found.len() + elsewhere.len();
    let shown = found.iter().filter_map(show);
    let shown = shown.chain(elsewhere.iter().filter_map(show_other));
    let shown = shown.take(MOST_SHOWN).collect();
    Some(Hover {
        word: at.word(project),
        name: at.name(project).to_owned(),
        sure,
        shown,
        count,
        others: others.unwrap_or(0),
        is_left_out: false,
        include: None,
        used: Vec::new(),
    })
}
