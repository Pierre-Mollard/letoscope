//! The type that a value must have where it is being written, and the names that have it.
//!
//! The types are compared as they are written: `struct page *`, `size_t`. It isn't what a compiler does, but the order of a
//! list doesn't need more, and it is quick enough for hundreds of names at each letter.

use std::ops::Range;
use std::sync::Arc;

use c_linker::{FileId, Kind, Place, View};
use c_parser::{
    Cursor, CursorKind, FieldOf, Other, Purpose, PurposeKind, Source, TokenKind, UseKind,
};

use crate::Code;
use crate::known::Known;
use crate::signature::signatures;
use crate::text::Text;
use c_linker::types::{EnumPlace, FileTypes, Follower, Spot};

/// A type, as it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    /// `page` for `struct page *`, `unsigned long`...
    base: String,
    /// The number of stars and of `[`.
    depth: isize,
    /// It points to a function: only its result is known.
    is_function: bool,
}

pub const QUALIFIERS: [&str; 14] = [
    "const",
    "volatile",
    "restrict",
    "struct",
    "union",
    "enum",
    "static",
    "extern",
    "inline",
    "register",
    "__inline",
    "__inline__",
    "auto",
    "typedef",
];

pub const NUMBERS: [&str; 11] = [
    "int", "char", "long", "short", "signed", "unsigned", "float", "double", "bool", "_Bool",
    "void",
];

impl Shape {
    /// The type of what `code` declares: `name`, or the last word when it isn't known, as for a parameter.
    pub fn new(code: &str, name: Option<&str>) -> Option<Self> {
        let source = Source::new(code.as_bytes());
        let tokens = source.tokens().into_iter();
        let tokens = tokens.filter(|token| token.kind.is_significant());
        let words = tokens.map(|token| {
            let text = String::from_utf8_lossy(&source.text(&token)).into_owned();
            (token.kind == TokenKind::Word, text)
        });
        let words = without_attributes(words.collect());
        let is = |at: usize, text: &str| words.get(at).is_some_and(|(_, word)| word == text);
        // The words before the first mark.
        let run = words.iter().take_while(|(is_word, _)| *is_word).count();
        let is_type = |(_, word): &&(bool, String)| !QUALIFIERS.contains(&&**word);
        let (end, after) = match name {
            Some(name) => {
                // `enum color color`: the first one is its type.
                let is_tag = |at: usize| ["struct", "union", "enum"].iter().any(|tag| is(at, tag));
                let mut places = 1..words.len();
                let end = places.find(|&at| is(at, name) && !is_tag(at - 1))?;
                (end, end + 1)
            }
            // `int`, `int a` or `int *a`: a name is after a type.
            None => {
                let end = words
                    .iter()
                    .position(|(_, word)| word == "[" || word == "(");
                let end = end.unwrap_or(words.len());
                let count = words[..end].iter().filter(is_type).count();
                let last = end.checked_sub(1)?;
                let is_name = words[last].0 && !NUMBERS.contains(&&*words[last].1);
                let end = if is_name && count > 1 { last } else { end };
                (end, end + usize::from(is_name && count > 1))
            }
        };
        let is_function =
            words[..end].iter().any(|(_, word)| word == "(") || is(end, "(") && is(end + 1, "*");
        let stars = (0..end)
            .rev()
            .take_while(|&at| is(at, "*") || QUALIFIERS.contains(&&*words[at].1));
        let stars = stars.filter(|&at| is(at, "*")).count();
        let mut arrays = 0;
        let mut at = after;
        while is(at, "[") {
            arrays += 1;
            at += words[at..].iter().position(|(_, word)| word == "]")? + 1;
        }
        // `int a, *b`: `a` is not a part of the type.
        let is_first = (run..end).all(|at| is(at, "*") || QUALIFIERS.contains(&&*words[at].1));
        let count = if is_first || is_function {
            run.min(end)
        } else {
            run.min(end).checked_sub(1)?
        };
        let mut base: Vec<&str> = words[..count]
            .iter()
            .filter(is_type)
            .map(|(_, word)| &**word)
            .collect();
        if base.iter().any(|word| NUMBERS.contains(word)) {
            base.retain(|word| NUMBERS.contains(word));
            if base.len() > 1 {
                base.retain(|word| *word != "int" && *word != "signed");
            }
        } else if base.len() > 1 {
            // A macro can be before the type.
            base.drain(..base.len() - 1);
        }
        (!base.is_empty()).then(|| Self {
            base: base.join(" "),
            // The star of `(*run)` only says that it is a pointer.
            depth: if is_function {
                0
            } else {
                (stars + arrays) as isize
            },
            is_function,
        })
    }

    fn is_number(&self) -> bool {
        self.depth == 0
            && NUMBERS.iter().any(|word| self.base.starts_with(word))
            && !self.is_nothing()
    }

    fn is_nothing(&self) -> bool {
        self.depth == 0 && self.base == "void"
    }
}

fn without_attributes(words: Vec<(bool, String)>) -> Vec<(bool, String)> {
    let mut left = Vec::with_capacity(words.len());
    let mut words = words.into_iter().peekable();
    while let Some(word) = words.next() {
        if !word.1.starts_with("__attribute") && word.1 != "__declspec" {
            left.push(word);
            continue;
        }
        let mut depth = 0;
        while let Some((_, mark)) = words.next_if(|(_, mark)| depth > 0 || mark == "(") {
            match &*mark {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
    }
    left
}

/// What is expected at a place.
#[derive(Debug)]
pub struct Expected {
    shape: Shape,
    /// Its values, when it is an enum.
    pub enums: Vec<EnumPlace>,
    /// `a` in `int a = `: its own value doesn't use it.
    pub declared: Option<String>,
}

impl Expected {
    /// `None` when nothing says it.
    pub fn find(
        code: &Code,
        known: &Known,
        file: FileId,
        text: &[u8],
        offset: usize,
    ) -> Option<Self> {
        let purpose = Purpose::read(text, offset)?;
        let finder = Finder {
            code,
            known,
            path: code.project.file(file).path(),
            file,
            text,
        };
        let declared = match &purpose.kind {
            PurposeKind::Like(other) if other.is_declared => Some(&text[other.name.clone()]),
            _ => None,
        };
        let declared = declared.map(|name| String::from_utf8_lossy(name).into_owned());
        let mut shape = match purpose.kind {
            PurposeKind::Like(other) => finder.of_other(&other)?,
            PurposeKind::Argument(_) => {
                let found = signatures(code, finder.path, text, offset)?;
                let first = found.iter().find(|one| one.active.is_some())?;
                Shape::new(
                    &first.label[first.parameters.get(first.active?)?.clone()],
                    None,
                )?
            }
            PurposeKind::Returned { head, name } => {
                let own = String::from_utf8_lossy(&text[name]);
                Shape::new(&String::from_utf8_lossy(&text[head]), Some(&own))?
            }
        };
        shape.depth -= isize::from(purpose.is_address);
        if shape.depth < 0 {
            return None;
        }
        let enums = if shape.depth == 0 && !shape.is_number() {
            finder.enums(&shape.base)
        } else {
            Vec::new()
        };
        Some(Self {
            shape,
            enums,
            declared,
        })
    }

    pub fn is_pointer(&self) -> bool {
        self.shape.depth > 0 || self.shape.is_function
    }

    /// Whether it is a pointer to a function.
    pub fn is_function(&self) -> bool {
        self.shape.is_function
    }

    /// The name of the type, when it isn't a pointer nor a number.
    pub fn type_name(&self) -> Option<&str> {
        let is_name = self.shape.depth == 0 && !self.shape.is_number();
        is_name.then_some(&*self.shape.base)
    }

    /// What it is worth to have this type.
    pub fn worth(&self, own: Option<&Shape>) -> f32 {
        let Some(own) = own else {
            return 1.0;
        };
        let wanted = &self.shape;
        let is_same = own.base == wanted.base && own.is_function == wanted.is_function;
        let is_number = wanted.is_number() || !self.enums.is_empty();
        match own.depth - wanted.depth {
            _ if wanted.is_function => {
                if own.is_function {
                    2.0
                } else {
                    0.7
                }
            }
            0 if is_same => 4.0,
            // With a `&`, a `*`, or a field of it.
            _ if is_same && !own.is_number() => 1.5,
            _ if own.is_nothing() => 0.2,
            // A pointer is not a number.
            _ if is_number && own.depth > 0 || own.is_number() && wanted.depth > 0 => 0.4,
            _ => 1.0,
        }
    }
}

struct Finder<'a, 'p> {
    code: &'a Code<'p>,
    known: &'a Known<'p>,
    path: &'a str,
    file: FileId,
    text: &'a [u8],
}

impl Finder<'_, '_> {
    /// The type of `a->b[1]`.
    fn of_other(&self, other: &Other) -> Option<Shape> {
        let name = String::from_utf8_lossy(&self.text[other.name.clone()]);
        let declared = self.declaration(&name, other)?;
        let mut shape = Shape::new(&declared, Some(&name))?;
        shape.depth -= other.depth as isize;
        Some(shape)
    }

    /// The code that declares the last name of a value.
    fn declaration(&self, name: &str, other: &Other) -> Option<String> {
        let start = other.name.start;
        if other.is_declared {
            return Some(Text::new(self.path, self.text).of_local(start));
        }
        let own = Spot::own(self.file);
        let cursor = Cursor::read(self.text, start, self.path, self.code.project.macros())?;
        if let CursorKind::Field(of @ FieldOf::Value(_)) = &cursor.kind {
            let types = Arc::new(FileTypes::new(cursor.types));
            let follower = Follower::new(self.known, Some((own, types)));
            let (place, _) = *follower.fields(own, name, of).first()?;
            let bytes = if place.file == own {
                Arc::from(self.text)
            } else {
                self.known.text(place.file)?
            };
            return Some(Text::new(self.known.path(place.file), &bytes).of_local(place.at));
        }
        if let Some(local) = cursor.locals.iter().find(|one| *one.name == *name) {
            return Some(Text::new(self.path, self.text).of_local(*local.declared.first()?));
        }
        let project = self.code.project;
        let id = project.find_name(name)?;
        let links = View::new(project, self.file).links_to(id, UseKind::Value);
        let mut places = links
            .list
            .iter()
            .map(|link| link.place)
            .chain(links.declared.iter().copied());
        let place = places.find(|&place| {
            matches!(
                project.declared(place).kind,
                Kind::Function | Kind::Variable
            )
        })?;
        let spot = Spot::own(place.file);
        let bytes = self.known.text(spot)?;
        Some(Text::new(self.known.path(spot), &bytes).of_declaration(project, place))
    }

    /// The enum with this name, or the one of a `typedef`.
    fn enums(&self, name: &str) -> Vec<EnumPlace> {
        let project = self.code.project;
        let Some(id) = project.find_name(name) else {
            return Vec::new();
        };
        let view = View::new(project, self.file);
        let mut ways = [UseKind::Enum, UseKind::Type].into_iter();
        let places = ways.find_map(|way| {
            let links = view.links_to(id, way);
            let places: Vec<Place> = links.list.iter().map(|link| link.place).collect();
            let has_values = |place: &Place| self.has_values(*place);
            let places: Vec<Place> = places.into_iter().filter(has_values).collect();
            (!places.is_empty()).then_some(places)
        });
        let places = places.unwrap_or_default().into_iter().take(1);
        let places = places.map(|place| EnumPlace {
            file: Spot::own(place.file),
            range: project.declared(place).range(),
            is_typed: false,
        });
        places.collect()
    }

    fn has_values(&self, place: Place) -> bool {
        let project = self.code.project;
        let around = project.declared(place);
        let range: Range<usize> = around.range();
        let is_right = matches!(around.kind, Kind::Enum | Kind::Typedef);
        is_right
            && project.places(place.file).any(|other| {
                let other = project.declared(other);
                other.kind == Kind::EnumValue && range.contains(&other.start())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_as_they_are_written() {
        let shape = |code: &str, name: Option<&str>| {
            Shape::new(code, name).map(|one| {
                let function = if one.is_function { " function" } else { "" };
                format!("{}{}{function}", one.base, "*".repeat(one.depth as usize))
            })
        };
        for (code, name, expected) in [
            ("struct page *alloc(int a)", "alloc", "page*"),
            (
                "static inline const struct page * const alloc(int a)",
                "alloc",
                "page*",
            ),
            ("unsigned long int size(void)", "size", "unsigned long"),
            ("int a", "a", "int"),
            ("int a, *b", "b", "int*"),
            ("int a, *b", "a", "int"),
            ("robj *list[2]", "list", "robj**"),
            ("void (*run)(int a)", "run", "void function"),
            ("SOME_MACRO size_t count", "count", "size_t"),
            ("__attribute__((unused)) size_t count", "count", "size_t"),
            ("enum color color = RED", "color", "color"),
        ] {
            assert_eq!(shape(code, Some(name)).as_deref(), Some(expected), "{code}");
        }
        for (code, expected) in [
            ("struct queue *q", "queue*"),
            ("struct queue *", "queue*"),
            ("const char *format", "char*"),
            ("size_t", "size_t"),
            ("size_t size", "size_t"),
            ("int", "int"),
            ("unsigned int flags", "unsigned"),
            ("int argv[]", "int*"),
            ("void (*run)(int a)", "void function"),
        ] {
            assert_eq!(shape(code, None).as_deref(), Some(expected), "{code}");
        }
        assert_eq!(shape("", None), None);
        assert_eq!(shape("...", None), None);
        assert_eq!(shape("a", Some("b")), None);
    }
}
