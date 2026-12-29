//! The type of a name: from `struct queue *list`, where `struct queue` is defined.

use c_linker::Kind;

use crate::Code;
use crate::definition::{Definitions, Place, Sure, definition};
use crate::text::Text;

/// `typedef`s of `typedef`s.
const MOST_TYPEDEFS: usize = 10;

/// The declarations of a name that are looked at.
const MOST_PLACES: usize = 20;

/// Where the type of the variable, of the field or of the parameter at this offset is defined. For a function, it is the
/// type of what it returns. `None` when it is a type of the language, such as `int`, or when nothing is known of it.
pub fn type_definition(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Definitions> {
    let own = definition(code, path, text, offset)?;
    let mut found: Option<Definitions> = None;
    for place in own.places.iter().take(MOST_PLACES) {
        let Some(one) = type_of(code, (path, text), place, 0) else {
            continue;
        };
        let Some(known) = &mut found else {
            found = Some(one);
            continue;
        };
        for place in one.places {
            let mut places = known.places.iter();
            if !places.any(|other| (&other.path, &other.word) == (&place.path, &place.word)) {
                known.places.push(place);
            }
        }
        known.sure = known.sure.max(one.sure);
    }
    let mut found = found?;
    if found.places.len() > 1 && found.sure == Sure::Certain {
        found.sure = Sure::DependsOnBuild;
    }
    Some(found)
}

fn type_of(code: &Code, own: (&str, &[u8]), place: &Place, depth: usize) -> Option<Definitions> {
    let kind = kind_at(code, place);
    let itself = |place: &Place| Definitions {
        name: String::new(),
        sure: Sure::Certain,
        places: vec![place.clone()],
        is_left_out: false,
    };
    match kind {
        Some(Kind::Macro) => return None,
        Some(Kind::Struct | Kind::Union | Kind::Enum) => return Some(itself(place)),
        Some(Kind::EnumValue) => return enum_around(code, place).map(|place| itself(&place)),
        _ => {}
    }
    let read;
    let text = match own {
        (path, text) if path == place.path => text,
        _ => {
            read = (code.read)(&place.path)?;
            &read
        }
    };
    let words = Text::new(&place.path, text).words_of_type(place.word.start);
    let is_typedef = kind == Some(Kind::Typedef);
    let mut words = words.into_iter().filter_map(|word| {
        let mut found = definition(code, &place.path, text, word)?;
        found.places.retain(|place| {
            let kind = kind_at(code, place);
            kind.is_some_and(is_type)
        });
        (!found.places.is_empty()).then_some(found)
    });
    let Some(mut found) = words.next() else {
        // `typedef struct { ... } node_t` or `typedef int size`
        return is_typedef.then(|| itself(place));
    };
    let is_same = found
        .places
        .iter()
        .any(|one| one.path == place.path && one.word == place.word);
    if depth > MOST_TYPEDEFS || is_same {
        return Some(found);
    }
    // Each `typedef` leads to its own type.
    let mut places = Vec::new();
    for one in std::mem::take(&mut found.places) {
        let next = match kind_at(code, &one) {
            Some(Kind::Typedef) => type_of(code, own, &one, depth + 1),
            _ => None,
        };
        match next {
            Some(next) => {
                found.sure = found.sure.max(next.sure);
                let when = one.when;
                places.extend(next.places.into_iter().map(|place| Place {
                    when: place.when.or_else(|| when.clone()),
                    ..place
                }));
            }
            None => places.push(one),
        }
    }
    found.places = places;
    Some(found)
}

fn is_type(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Typedef | Kind::Struct | Kind::Union | Kind::Enum
    )
}

/// What the project declares there. `None` for a field, a parameter or a local variable.
fn kind_at(code: &Code, place: &Place) -> Option<Kind> {
    let around = code.around(&place.path)?;
    let project = around.code.project;
    let mut declared = project
        .places(around.file)
        .map(|place| project.declared(place));
    let declared = declared.find(|one| one.word() == place.word)?;
    Some(declared.kind)
}

/// `enum color` for `BLUE`
fn enum_around(code: &Code, place: &Place) -> Option<Place> {
    let around = code.around(&place.path)?;
    let project = around.code.project;
    let all = project
        .places(around.file)
        .map(|place| project.declared(place));
    let all = all.filter(|one| one.kind == Kind::Enum && one.range().contains(&place.word.start));
    let found = all.min_by_key(|one| one.range().len())?;
    Some(Place {
        word: found.word(),
        ..place.clone()
    })
}
