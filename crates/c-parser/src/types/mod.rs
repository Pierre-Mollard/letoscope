//! The types, as they are written: what the names of a file are, the fields of its structures, and which structure each
//! `a->b` is about. The types of the other files are not known: their names are given, to look for them.
//!
//! - `reader` cuts the code into declarations and expressions.
//! - A macro can hide a declaration. So the declarations and the structures are read in the text without macros, and
//!   the expressions in the file, where they are written.

mod reader;

use std::borrow::Cow;
use std::ops::Range;

use crate::code::Code;
pub use crate::cursor::Block;
use crate::cursor::closed_blocks;
use crate::directive::{DirectiveKind, Directives};
use crate::file::{Asked, read_file};
use crate::macros::{Macros, starts_condition};
use crate::source::Source;
use crate::token::Token;
use crate::uses::LocalNames;
pub(crate) use reader::Reader;

/// What a file says about types. All the offsets are in the file.
///
/// [`CFile`](crate::CFile) leaves it out. It is read apart, for one file at a time: reading a project costs nothing more.
#[derive(Debug, Default)]
pub struct Types {
    /// Each place where a field is written, except in its structure. In no order. The same place can be there several
    /// times, in the arguments of a macro.
    pub fields: Vec<FieldUse>,
    /// The calls whose arguments can be the name of a field.
    pub calls: Vec<Expression>,
    /// The names that are alone in a list of values, without the name of their field: `f` in `{ 1, f }`. And those that a
    /// macro puts in a field, when only the macro says which one: `f` in `HANDLER(f)`, that becomes `{ .run = f }`.
    pub placed: Vec<Placed>,
    pub structures: Vec<Structure>,
    /// The variables, the parameters, the functions and the types defined with `typedef`.
    pub declared: Vec<TypedName>,
    pub macros: Vec<MacroValue>,
}

/// A field, where it is used.
#[derive(Clone, Debug)]
pub struct FieldUse {
    pub name: Token,
    pub of: FieldOf,
}

/// A name that goes in a structure.
#[derive(Clone, Debug)]
pub struct Placed {
    pub name: Token,
    /// The whole name, when a macro makes it from the one that is written: `a_show` from `a`.
    pub full: Option<Box<str>>,
    /// A structure, or an array when it is in a list of values.
    pub of: Expression,
    pub field: PlacedIn,
}

/// The place of a name in its structure.
#[derive(Clone, Debug)]
pub enum PlacedIn {
    /// The number of the value in the list, from 0.
    Number(usize),
    Field(Written),
}

#[derive(Clone, Debug)]
pub enum FieldOf {
    /// The structure: `*a` in `a->b`, `a` in `a.b`.
    Value(Expression),
    /// Maybe not a field: an argument of a call, such as `list` in `container_of(a, struct foo, list)`. The numbers are the
    /// one of the call in its list, and the one of the argument.
    Argument(usize, usize),
}

/// `struct a { ... }` or `union { ... }`.
#[derive(Clone, Debug)]
pub struct Structure {
    /// The offset of its name, or of `struct` when it has none.
    pub at: usize,
    pub name: Option<Box<str>>,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug)]
pub struct Field {
    /// `None` for a structure inside another one, whose fields belong to both.
    pub name: Option<Box<str>>,
    /// The offset of its name. When a macro gives it, the one of the macro.
    pub at: usize,
    pub kind: Type,
}

/// A name declared with a type.
#[derive(Clone, Debug)]
pub struct TypedName {
    pub name: Box<str>,
    /// The offset of the name. When a macro gives it, the one of the macro.
    pub at: usize,
    pub kind: Type,
}

/// `foo_t *a[3]` is an array of pointers to `foo_t`.
#[derive(Clone, Debug)]
pub struct Type {
    pub base: Base,
    /// What is around the base, from the outside: the array, then the pointer.
    pub derived: Vec<Derived>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Derived {
    Pointer,
    Array,
    Function,
}

#[derive(Clone, Debug)]
pub enum Base {
    /// `int`, or something that is not understood.
    Other,
    /// Defined there: see [`Structure::at`].
    Structure(usize),
    /// `struct foo`, or the same for a union or an enum.
    Tag(Written),
    /// `enum { A, B }`, without a name: the offsets of its braces.
    Enum(Range<usize>),
    /// `foo_t`
    Name(Written),
    /// `typeof(a)`
    Of(Box<Expression>),
}

/// A name in an expression or in a type.
#[derive(Clone, Debug)]
pub struct Written {
    /// Empty when a macro makes it: it is then what is declared at the same places.
    pub name: Box<str>,
    /// Its offset. `None` when the definition of a macro gives it.
    pub at: Option<usize>,
    /// For a local name, where it is declared: see [`LocalName::declared`](crate::LocalName::declared).
    pub declared: Vec<usize>,
}

/// What matters of an expression, to know its type.
#[derive(Clone, Debug)]
pub enum Expression {
    Unknown,
    Name(Written),
    /// `(foo_t *)a`
    Typed(Type),
    /// `a.b`. `a->b` is the field of `*a`.
    Field(Box<Expression>, Box<str>),
    /// `*a` or `a[1]`
    Target(Box<Expression>),
    /// `&a`
    Address(Box<Expression>),
    Call(Box<Expression>, Vec<Argument>),
    /// The value of this number in `{ a, b }`, for an array or a structure.
    Element(Box<Expression>, usize),
}

/// What is given to a call, or what a macro becomes: a value, a type, or the name of a field.
#[derive(Clone, Debug)]
pub struct Argument {
    pub value: Expression,
    pub kind: Option<Type>,
    /// When it is only one word.
    pub word: Option<Box<str>>,
}

/// What a macro becomes, when it is an expression.
#[derive(Clone, Debug)]
pub struct MacroValue {
    /// The offset of its name.
    pub at: usize,
    /// `None` when it is used without parentheses.
    pub parameters: Option<Vec<Box<str>>>,
    pub value: Argument,
    /// The fields that are used in it. A field can be a parameter.
    pub fields: Vec<(Box<str>, FieldOf)>,
    /// See [`Types::calls`].
    pub calls: Vec<Expression>,
}

/// What is declared in a text, macros replaced or not.
#[derive(Debug, Default)]
pub(crate) struct Definitions {
    pub structures: Vec<Structure>,
    pub declared: Vec<TypedName>,
    pub placed: Vec<Placed>,
}

impl Types {
    /// The parameters are those of [`CFile::read_with`](crate::CFile::read_with).
    pub fn read(source: &Source, path: &str, macros: &Macros) -> Self {
        Self::read_locals(source, path, macros).0
    }

    /// The same, without what is inside some functions, or inside the lists of values of some variables: it takes most of the
    /// time. `is_needed` is asked for each of them, with its offsets.
    pub fn read_some(
        source: &Source,
        path: &str,
        macros: &Macros,
        is_needed: impl Fn(&Block) -> bool,
    ) -> Self {
        let mut text = Cow::Borrowed(source.bytes());
        for block in closed_blocks(source) {
            if !is_needed(&block) {
                text.to_mut()[block.range].fill(b' ');
            }
        }
        Self::read(&Source::of_file(path, &text), path, macros)
    }

    /// What [`Types::placed`] is for a file that has no meaning alone, such as a table that another file includes once it
    /// defined some macros. `before` is this other file until its `#include`, and `path` its path.
    pub fn placed_after(
        source: &Source,
        before: &Source,
        path: &str,
        macros: &Macros,
    ) -> Vec<Placed> {
        let mut text = Vec::new();
        let mut open: usize = 0;
        let tokens = before.tokens();
        let code = Code {
            source: before,
            tokens: &tokens,
        };
        for line in Directives::read(before, &tokens).list {
            if starts_condition(code, &line) {
                open += 1;
            } else if matches!(line.kind, DirectiveKind::Endif) {
                open = open.saturating_sub(1);
            }
            text.extend_from_slice(&before.bytes()[line.start..line.end]);
            text.push(b'\n');
        }
        // The file is inside these ones.
        for _ in 0..open {
            text.extend_from_slice(b"#endif\n");
        }
        let count = text.len();
        text.extend_from_slice(source.bytes());
        let mut placed = Self::read(&Source::of_file(path, &text), path, macros).placed;
        let place = |at: usize| at.checked_sub(count);
        placed.retain_mut(|one| {
            let name = one.name.without_before(count);
            one.name = name.unwrap_or(one.name);
            one.restore(&place, &|_| 0);
            name.is_some()
        });
        placed
    }

    /// The same, with the local names.
    pub(crate) fn read_locals(source: &Source, path: &str, macros: &Macros) -> (Self, LocalNames) {
        let tokens = source.tokens();
        let directives = Directives::read(source, &tokens);
        let found = read_file(source, &tokens, &directives, path, macros, Asked::Types);
        let reader = Reader::new(source, &tokens, &directives, &found.uses);
        let mut definitions = found.definitions.unwrap_or_else(|| reader.definitions());
        definitions.placed.retain(Placed::is_new);
        let (mut fields, calls) = reader.fields();
        let mut values = Vec::new();
        for directive in &directives.list {
            if let DirectiveKind::Define(defined) = &directive.kind {
                values.push(reader.value_of(defined, &mut fields));
            }
        }
        let types = Self {
            fields,
            calls,
            placed: definitions.placed,
            structures: definitions.structures,
            declared: definitions.declared,
            macros: values,
        };
        (types, found.uses.locals)
    }
}

impl Definitions {
    /// Puts the offsets of a text without macros back in the file. `place` gives the offset when it is written there,
    /// `call` the macro that gives it, and `name` the name that is written, with the whole one when a macro makes it.
    pub fn restore(
        &mut self,
        place: &dyn Fn(usize) -> Option<usize>,
        call: &dyn Fn(usize) -> usize,
        name: NameOf,
    ) {
        let near = |at: usize| place(at).unwrap_or_else(|| call(at));
        for structure in &mut self.structures {
            structure.at = near(structure.at);
            for field in &mut structure.fields {
                field.at = near(field.at);
                field.kind.restore(place, call);
            }
        }
        for one in &mut self.declared {
            one.at = near(one.at);
            one.kind.restore(place, call);
        }
        self.placed.retain_mut(|one| {
            let Some((written, full)) = name(&one.name) else {
                return false;
            };
            (one.name, one.full) = (written, full);
            one.restore(place, call);
            true
        });
    }
}

impl Placed {
    fn restore(&mut self, place: Place, call: Call) {
        self.of.restore(place, call);
        if let PlacedIn::Field(field) = &mut self.field {
            field.restore(place, call);
        }
    }

    /// Whether [`Types::fields`] doesn't say the same: the name of its field isn't in the file.
    fn is_new(&self) -> bool {
        match &self.field {
            PlacedIn::Number(_) => true,
            PlacedIn::Field(field) => field.at.is_none(),
        }
    }
}

type Place<'p> = &'p dyn Fn(usize) -> Option<usize>;
type Call<'p> = &'p dyn Fn(usize) -> usize;
type NameOf<'p> = &'p dyn Fn(&Token) -> Option<(Token, Option<Box<str>>)>;

impl Type {
    fn restore(&mut self, place: Place, call: Call) {
        match &mut self.base {
            Base::Tag(name) | Base::Name(name) => name.restore(place, call),
            Base::Of(value) => value.restore(place, call),
            Base::Structure(at) => *at = place(*at).unwrap_or_else(|| call(*at)),
            Base::Enum(range) => {
                let start = place(range.start).unwrap_or_else(|| call(range.start));
                let end = place(range.end).unwrap_or_else(|| call(range.end));
                *range = start..end.max(start);
            }
            Base::Other => {}
        }
    }
}

impl Written {
    fn restore(&mut self, place: Place, call: Call) {
        self.at = self.at.and_then(place);
        for at in &mut self.declared {
            *at = place(*at).unwrap_or_else(|| call(*at));
        }
    }
}

impl Expression {
    fn restore(&mut self, place: Place, call: Call) {
        match self {
            Self::Unknown => {}
            Self::Name(name) => name.restore(place, call),
            Self::Typed(kind) => kind.restore(place, call),
            Self::Field(inside, _)
            | Self::Target(inside)
            | Self::Address(inside)
            | Self::Element(inside, _) => inside.restore(place, call),
            Self::Call(function, arguments) => {
                function.restore(place, call);
                for one in arguments {
                    one.value.restore(place, call);
                    if let Some(kind) = &mut one.kind {
                        kind.restore(place, call);
                    }
                }
            }
        }
    }
}
