//! What a name is: its code, its comment, and when it is there.

use std::ops::Range;
use std::rc::Rc;

use c_linker::{Kind, OtherPlace, Place, View};
use c_parser::{Condition, Cursor};

use crate::Code;
use crate::at::At;
use crate::attributes::{Attributes, plain};
use crate::definition::{Found, Links, Sure, of_include, of_links, shown_condition, what_is_at};
use crate::doc::Doc;
use crate::expand::becomes;
use crate::field::FieldAt;
use crate::forms::{self, Waiting};
use crate::given::{declaring, include_of, uses_of_include};
use crate::known::Known;
use crate::local::Local;
use crate::measure::{Measured, Measurer, Why, measured};
use crate::text::Text;
use c_linker::system::InSystem;
use c_linker::types::Spot;
use c_linker::words::word_around;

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
    /// Its size, its place in a structure, or its value when it needs the sizes. Twice when 32 and 64 bits aren't the same.
    pub measured: Vec<Measured>,
    /// What its attributes say, a sentence for each one.
    pub notes: Vec<String>,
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
    if let Some(found) = of_attribute(path, text, offset) {
        return Some(found);
    }
    let Some(found) = what_is_at(&view, text, offset, &known) else {
        let file = Spot {
            is_system: around.is_system,
            file: around.file,
        };
        return of_size(&known, file, path, text, offset);
    };
    match found {
        Found::Name(at) => {
            let mut found = of_name(&known, &view, &at, text, around.is_system)?;
            let system = known.at_in_system(&around, &view, &at);
            if let Some(system) = &system {
                add_system(&known, &mut found, system);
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
                measured: Vec::new(),
                notes: Vec::new(),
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
    let of_text = |word: &Range<usize>| {
        // In a function that is being written, the end can be far.
        const LONGEST: usize = 2000;
        let range = text.around(word.start);
        let declaration = code.get(range).filter(|one| one.len() < LONGEST);
        let Some(declaration) = declaration else {
            return Vec::new();
        };
        let file = Spot::own(view.id());
        measured(known, |measurer| {
            let size = measurer.of_text(file, declaration, &local.name);
            Measured::of_size(size)
        })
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
        measured: of_text(word),
        notes: Vec::new(),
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
                measured: measured(known, |measurer| {
                    let layout = measurer.layout_around(place.file, place.at);
                    let found = layout.as_ref().and_then(|layout| layout.at(place.at));
                    let hole = found.zip(layout.as_ref());
                    Measured {
                        field: found.cloned(),
                        hole: hole.map_or(0, |(field, layout)| layout.hole_after(field)),
                        ..Measured::default()
                    }
                }),
                notes: Vec::new(),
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

/// The size and the value of what a place declares.
fn of_place(known: &Known, is_system: bool, place: Place) -> Vec<Measured> {
    let file = Spot {
        is_system,
        file: place.file,
    };
    let kind = known.project_of(file).declared(place).kind;
    if matches!(kind, Kind::Function | Kind::Macro) {
        return Vec::new();
    }
    measured(known, |measurer| {
        let value = measurer.value_of(file, place);
        let depends_on_build = (value == Err(Why::Build)).then_some("value");
        let value = value.ok();
        if kind == Kind::EnumValue {
            return Measured {
                value,
                depends_on_build,
                ..Measured::default()
            };
        }
        let (size, layout) = measurer.of_place(file, place);
        Measured {
            value,
            layout: layout.map(|layout| (*layout).clone()),
            ..Measured::of_size(size)
        }
    })
}

/// What the attributes of some declarations of the same name say.
fn notes_of(known: &Known, is_system: bool, places: &[Place]) -> Vec<String> {
    let attributes = Attributes::new(known);
    let mut found: Vec<String> = Vec::new();
    for &place in places {
        let file = Spot {
            is_system,
            file: place.file,
        };
        let project = known.project_of(file);
        let all = match project.declared(place).kind {
            Kind::Macro => Rc::new(attributes.of_macro(file, project.name_of(place))),
            _ => attributes.of(file, place),
        };
        for note in all.iter().filter_map(|one| one.meaning.shown()) {
            if !found.contains(&note) {
                found.push(note);
            }
        }
    }
    found
}

/// The word of an attribute: `packed` in `__attribute__((packed))`.
fn of_attribute(path: &str, text: &[u8], offset: usize) -> Option<Hover> {
    let word = word_around(text, offset)?;
    let name = String::from_utf8_lossy(&text[word.clone()]).into_owned();
    let is_there = matches!(
        Waiting::find(text, word.start),
        Some(Waiting::Attribute { .. })
    );
    let about = forms::about_attribute(plain(&name)).filter(|_| is_there)?;
    Some(Hover {
        word: word.clone(),
        name: name.clone(),
        sure: Sure::Certain,
        shown: vec![Shown {
            path: path.to_owned(),
            start: word.start,
            code: name,
            comment: None,
            when: None,
            inside: None,
            becomes: None,
            value: None,
            measured: Vec::new(),
            notes: vec![about.to_owned()],
        }],
        count: 1,
        others: 0,
        is_left_out: false,
        include: None,
        used: Vec::new(),
    })
}

/// The local names that some code uses.
struct Locals<'t> {
    path: &'t str,
    text: &'t [u8],
    offset: usize,
}

impl Locals<'_> {
    fn add(&self, measurer: &mut Measurer, known: &Known, file: Spot, code: &str) {
        let is_letter = |one: char| one.is_alphanumeric() || one == '_';
        let words: Vec<&str> = code.split(|one| !is_letter(one)).collect();
        let macros = known.project_of(file).macros();
        let Some(cursor) = Cursor::read(self.text, self.offset, self.path, macros) else {
            return;
        };
        let text = Text::new(self.path, self.text);
        for local in cursor
            .locals
            .iter()
            .filter(|one| words.contains(&&*one.name))
        {
            for &at in &local.declared {
                if let Some(code) = self.text.get(text.around(at)) {
                    measurer.set_local(&local.name, file, code);
                }
            }
        }
    }
}

/// `sizeof(struct a)`, `_Alignof(int)` or `offsetof(struct a, b)`, from its first word.
fn of_size(known: &Known, file: Spot, path: &str, text: &[u8], offset: usize) -> Option<Hover> {
    let word = word_around(text, offset)?;
    let name = String::from_utf8_lossy(&text[word.clone()]).into_owned();
    let is_right = [
        "sizeof",
        "_Alignof",
        "alignof",
        "__alignof__",
        "offsetof",
        "__builtin_offsetof",
    ];
    if !is_right.contains(&&*name) {
        return None;
    }
    let rest = &text[word.end..];
    let open = rest.iter().position(|byte| !byte.is_ascii_whitespace())?;
    let mut depth = 0;
    let close = rest.iter().skip(open).position(|byte| {
        depth += i32::from(*byte == b'(') - i32::from(*byte == b')');
        depth == 0
    })?;
    if rest[open] != b'(' {
        return None;
    }
    let code = String::from_utf8_lossy(&text[word.start..word.end + open + close + 1]).into_owned();
    let locals = Locals { path, text, offset };
    let measured = measured(known, |measurer| {
        locals.add(measurer, known, file, &code);
        let value = measurer.value(file, code.as_bytes());
        Measured {
            value: value.ok(),
            ..Measured::default()
        }
    });
    (!measured.is_empty()).then(|| Hover {
        word: word.clone(),
        name,
        sure: Sure::Certain,
        shown: vec![Shown {
            path: path.to_owned(),
            start: word.start,
            code,
            comment: None,
            when: None,
            inside: None,
            becomes: None,
            value: None,
            measured,
            notes: Vec::new(),
        }],
        count: 1,
        others: 0,
        is_left_out: false,
        include: None,
        used: Vec::new(),
    })
}

/// The value of a macro that needs the sizes, the types or the `enum`s: `sizeof(struct a) * 2`.
fn of_macro(known: &Known, file: Spot, code: &str, locals: &Locals) -> Vec<Measured> {
    let is_plain = |value: i128| value.to_string() == code;
    measured(known, |measurer| {
        locals.add(measurer, known, file, code);
        Measured {
            value: measurer
                .value(file, code.as_bytes())
                .ok()
                .filter(|value| !is_plain(*value)),
            ..Measured::default()
        }
    })
}

fn add_system(known: &Known, found: &mut Hover, system: &InSystem) {
    let code = &known.code;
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
            measured: of_place(known, true, *place),
            notes: notes_of(known, true, &[*place]),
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
        let file = Spot {
            is_system,
            file: view.id(),
        };
        let locals = Locals {
            path: view.file().path(),
            text: code_text,
            offset: at.word(project).start,
        };
        let measured = if declared.kind == Kind::Macro {
            let definition = bytes.get(declared.word().end..declared.range().end);
            let definition = definition.map(String::from_utf8_lossy).unwrap_or_default();
            // `#define A(b)` needs its arguments.
            let own = (!definition.starts_with('(')).then(|| definition.trim());
            let text = becomes.as_ref().map(|one| &*one.text).or(own);
            text.map_or(Vec::new(), |text| of_macro(types, file, text, &locals))
        } else {
            of_place(types, is_system, *place)
        };
        Some(Shown {
            path: path.to_owned(),
            start: project.declared(*place).start(),
            code: text.of_declaration(project, *place),
            comment: own.or_else(of_announced),
            when: shown_condition(when),
            inside: None,
            // The one of the preprocessor has no type: `~0u` is -1 there.
            value: becomes
                .as_ref()
                .and_then(|one| one.value)
                .filter(|_| measured.is_empty()),
            becomes: becomes.map(|one| one.text),
            measured,
            notes: {
                let others = announced.iter().filter(|_| declared.kind != Kind::Macro);
                let all: Vec<Place> = others.copied().chain([*place]).collect();
                notes_of(types, is_system, &all)
            },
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
            measured: Vec::new(),
            notes: Vec::new(),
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
