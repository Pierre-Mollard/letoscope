//! What the names of a function are, outside of it.

use std::rc::Rc;

use c_linker::types::Spot;
use c_linker::{Kind, LinkKind, Place};
use c_parser::UseKind;

use super::Types;
use crate::attributes::Meaning;
use crate::expand::is_given;
use crate::measure::{INT, Type, TypedSignature};

/// A variable, or the value of an `enum`.
#[derive(Clone)]
pub struct Global {
    pub kind: Type,
    pub value: Option<i128>,
    pub is_variable: bool,
    /// Where a value of an `enum` is.
    pub member: Option<(Spot, usize)>,
}

/// A function, from its declarations.
pub struct Called {
    pub name: String,
    /// `None` when only its name is known.
    pub result: Option<Type>,
    /// `None` when they say nothing: `int f()`.
    pub parameters: Option<Vec<Type>>,
    /// `...`
    pub is_open: bool,
    pub format: Option<Format>,
    /// It is only in the headers of the system: this computer has its own.
    pub is_outside: bool,
}

/// It takes a text as the one of `printf`. The numbers of its arguments, from 0.
#[derive(Clone, Copy)]
pub struct Format {
    pub is_read: bool,
    pub text: usize,
    pub first: usize,
}

/// Those of the C library, whose headers often say nothing.
const FORMATS: [(&str, bool, usize); 9] = [
    ("printf", false, 0),
    ("fprintf", false, 1),
    ("dprintf", false, 1),
    ("sprintf", false, 1),
    ("snprintf", false, 2),
    ("asprintf", false, 1),
    ("scanf", true, 0),
    ("fscanf", true, 1),
    ("sscanf", true, 1),
];

/// Those that take the size of what they work on, as the last argument.
pub const MEMORY: [&str; 6] = [
    "memset", "memcpy", "memmove", "memcmp", "strncpy", "strncmp",
];

impl Types<'_, '_> {
    /// A function that the file sees. `None` when its declarations don't agree.
    pub fn function(&self, name: &str) -> Option<Rc<Called>> {
        if let Some(known) = self.functions.borrow().get(name) {
            return known.clone();
        }
        let found = self.find_function(name).map(Rc::new);
        self.functions
            .borrow_mut()
            .insert(name.to_owned(), found.clone());
        found
    }

    /// A function of the C library that is known by its name. Some libraries put it in a macro, with more checks around it.
    pub fn is_usual(&self, name: &[u8]) -> bool {
        let mut names = FORMATS.iter().map(|(name, ..)| name).chain(&MEMORY);
        names.any(|one| one.as_bytes() == name) && !self.is_macro(&String::from_utf8_lossy(name))
    }

    /// The C library has its functions as macros too, that do the same thing: `printf`.
    pub fn is_only_of_system(&self, name: &str) -> bool {
        let project = self.known.code.project;
        let id = project.find_name(name);
        id.is_none_or(|id| project.declared_as(id).is_empty()) && self.function(name).is_some()
    }

    fn places_of(&self, name: &str) -> Option<Vec<(Spot, Place)>> {
        let project = self.known.code.project;
        let expander = self.measurer.expander(self.file);
        let view = expander.view();
        let links = project
            .find_name(name)
            .map(|id| view.links_to(id, UseKind::Call));
        if let Some(links) = links {
            let list = links.list.iter().map(|link| link.place);
            let all: Vec<Place> = list.chain(links.declared.iter().copied()).collect();
            let is_function = |place: &Place| project.declared(*place).kind == Kind::Function;
            if links.kind == LinkKind::CantTell || !all.iter().all(is_function) {
                return None;
            }
            if !all.is_empty() {
                let seen = all.into_iter().filter(|place| is_given(view, place.file));
                let mut seen: Vec<_> = seen.map(|place| (Spot::own(place.file), place)).collect();
                seen.dedup();
                return Some(seen).filter(|seen| !seen.is_empty());
            }
        }
        let is_function = |kind| kind == Kind::Function;
        let found = self
            .known
            .in_system(self.file, name, UseKind::Call, is_function);
        let places = found.places.iter().map(|(place, _)| {
            let file = Spot {
                is_system: true,
                file: place.file,
            };
            (file, *place)
        });
        Some(places.collect())
    }

    fn find_function(&self, name: &str) -> Option<Called> {
        /// More declarations than this are not compared.
        const MOST: usize = 6;
        let short = name.strip_prefix("__builtin_").unwrap_or(name);
        let known = FORMATS.iter().find(|(one, ..)| *one == short);
        // Several files can have their own `memset`: it is still the usual one.
        let is_usual = known.is_some() || MEMORY.contains(&short);
        let places = match self.places_of(name) {
            None if is_usual => Vec::new(),
            places => places?,
        };
        let is_outside = places.iter().all(|(file, _)| file.is_system);
        let mut format = None;
        for &(file, place) in places.iter().take(MOST) {
            for one in self.attributes.of(file, place).iter() {
                if let Meaning::Format {
                    is_read,
                    text,
                    first: Some(first),
                } = one.meaning
                {
                    format = Some(Format {
                        is_read,
                        text: text.checked_sub(1)?,
                        first: first.checked_sub(1)?,
                    });
                }
            }
        }
        if let Some(&(_, is_read, text)) = known.filter(|_| is_outside && format.is_none()) {
            format = Some(Format {
                is_read,
                text,
                first: text + 1,
            });
        }
        let nothing = |format| Called {
            name: name.to_owned(),
            result: None,
            parameters: None,
            is_open: true,
            format,
            is_outside: true,
        };
        if places.is_empty() {
            return is_usual.then(|| nothing(format));
        }
        if places.len() > MOST {
            return None;
        }
        self.measurer.start_again();
        let mut first = None;
        let mut shape = None;
        for &(file, place) in &places {
            let Some(head) = self.head_of(file, place) else {
                return format.map(|format| nothing(Some(format)));
            };
            let read = self.measurer.typed_signature(file, head.clone(), place);
            let Ok(found) = read else {
                return format.map(|format| nothing(Some(format)));
            };
            // One that does nothing can forget a `const`.
            let consts = |one: &TypedSignature| -> Vec<bool> {
                let all = one.parameters.iter().flatten().cloned();
                all.map(|kind| kind.inside().is_ok_and(|one| one.is_const()))
                    .collect()
            };
            let known = first.as_ref();
            if known.is_some_and(|known| consts(known) != consts(&found)) {
                return format.map(|format| nothing(Some(format)));
            }
            if places.len() > 1 {
                let own = self.measurer.signature(file, head, place).ok()?;
                let own = (own.result, own.parameters, own.is_open);
                if shape.as_ref().is_some_and(|known| *known != own) {
                    return None;
                }
                shape = Some(own);
            }
            first.get_or_insert(found);
        }
        let found = first?;
        Some(Called {
            name: name.to_owned(),
            result: Some(found.result),
            parameters: found.parameters,
            is_open: found.is_open,
            format,
            is_outside,
        })
    }

    /// The code of a function before its `{`.
    fn head_of(&self, file: Spot, place: Place) -> Option<std::ops::Range<usize>> {
        let declared = self.known.project_of(file).declared(place);
        let (range, word) = (declared.range(), declared.word());
        if !declared.is_defined() {
            return Some(range);
        }
        let bytes = self.known.text(file)?;
        let mut rest = bytes.get(word.end..range.end)?.iter();
        let open = rest.position(|byte| *byte == b'{')?;
        Some(range.start..word.end + open)
    }

    pub fn global(&self, name: &str) -> Option<Global> {
        if let Some(known) = self.globals.borrow().get(name) {
            return known.clone();
        }
        let found = self.find_global(name);
        self.globals
            .borrow_mut()
            .insert(name.to_owned(), found.clone());
        found
    }

    /// `extern int a;`, when nothing in the project defines it.
    fn announced(&self, name: &str) -> Option<Global> {
        let project = self.known.code.project;
        let expander = self.measurer.expander(self.file);
        let view = expander.view();
        let id = project.find_name(name)?;
        let links = view.links_to(id, UseKind::Value);
        let [place] = links.declared[..] else {
            return None;
        };
        // Each chip can have its own one, with its own type.
        if project.declared_as(id).len() > 1 {
            return None;
        }
        let is_right = project.declared(place).kind == Kind::Variable && is_given(view, place.file);
        let kind = self.measurer.typed(Spot::own(place.file), place);
        Some(Global {
            kind: kind.ok().filter(|_| is_right)?,
            value: None,
            is_variable: true,
            member: None,
        })
    }

    fn find_global(&self, name: &str) -> Option<Global> {
        self.measurer.start_again();
        let places = self.measurer.find(self.file, name, UseKind::Value).ok()?;
        let kind_of =
            |(file, place): &(Spot, Place)| self.known.project_of(*file).declared(*place).kind;
        let is_value = |one: &(Spot, Place)| kind_of(one) == Kind::EnumValue;
        if !places.is_empty() && places.iter().all(is_value) {
            let mut values = places
                .iter()
                .map(|&(file, place)| self.measurer.value_of(file, place).ok());
            let first = values.next()?;
            let value = first.filter(|_| values.all(|one| one == first));
            let member = match places[..] {
                [(file, place)] => {
                    Some((file, self.known.project_of(file).declared(place).start()))
                }
                _ => None,
            };
            return Some(Global {
                kind: Type::number(self.file, INT),
                value,
                is_variable: false,
                member,
            });
        }
        let [(file, place)] = places[..] else {
            return places.is_empty().then(|| self.announced(name)).flatten();
        };
        /// A table of values: reading all of it takes seconds.
        const LONGEST: usize = 20_000;
        let declared = self.known.project_of(file).declared(place);
        if declared.range().len() > LONGEST {
            return None;
        }
        let kind = self.measurer.typed(file, place).ok()?;
        let value = kind.is_const() && kind.derived.is_empty();
        let value = value.then(|| self.measurer.value_of(file, place).ok());
        Some(Global {
            kind,
            value: value.flatten(),
            is_variable: true,
            member: None,
        })
    }
}
