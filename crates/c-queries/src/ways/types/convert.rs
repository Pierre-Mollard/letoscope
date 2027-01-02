//! What can go in what.

use std::ops::Range;

use c_parser::UseKind;

use super::names::{Called, MEMORY};
use super::value::{Class, Expression, Operand};
use crate::error::DiagnosticKind;
use crate::expand::Piece;
use crate::measure::{Base, Derived, Number, Takes, Type, Word};

/// Where a value goes.
pub enum How {
    /// In what has this name, that can be empty.
    Assigned(String),
    /// To a function.
    Given(String),
    Returned,
}

impl How {
    pub fn wants(&self) -> String {
        match self {
            Self::Assigned(name) if name.is_empty() => "what receives it is".to_owned(),
            Self::Assigned(name) => format!("`{name}` is"),
            Self::Given(name) => format!("`{name}` wants"),
            Self::Returned => "the function gives".to_owned(),
        }
    }
}

/// `an int`
pub fn with_article(name: &str) -> String {
    let is_vowel = name.starts_with(['a', 'e', 'i', 'o']) || name.starts_with("un");
    format!("{} `{name}`", if is_vowel { "an" } else { "a" })
}

/// `2 arguments`
fn many(takes: Takes) -> String {
    let least = if takes.is_open { "at least " } else { "" };
    let end = if takes.count == 1 { "" } else { "s" };
    format!("{least}{} argument{end}", takes.count)
}

fn name_of_number(number: Number) -> &'static str {
    let (signed, unsigned) = match (number.size, number.word) {
        (_, Word::Bool) => ("bool", "bool"),
        (4, _) if number.is_float => ("float", "float"),
        (8, _) if number.is_float => ("double", "double"),
        _ if number.is_float => ("long double", "long double"),
        (_, Word::Long) => ("long", "unsigned long"),
        (_, Word::LongLong) => ("long long", "unsigned long long"),
        (_, Word::Pointer) => ("ssize_t", "size_t"),
        (1, _) => ("char", "unsigned char"),
        (2, _) => ("short", "unsigned short"),
        (4, Word::Fixed) => ("int32_t", "uint32_t"),
        (4, _) => ("int", "unsigned int"),
        (8, _) => ("int64_t", "uint64_t"),
        _ => ("large number", "large number"),
    };
    if number.is_unsigned { unsigned } else { signed }
}

/// As it is written in C: `const char *`.
pub fn shown(kind: &Type) -> String {
    let tag = |tag: UseKind| match tag {
        UseKind::Union => "union",
        UseKind::Enum => "enum",
        _ => "struct",
    };
    let base = match &kind.base {
        Base::Void => "void".to_owned(),
        Base::Number(number) => name_of_number(*number).to_owned(),
        Base::Name(name) => name.clone(),
        Base::Tag(own, name) => format!("{} {name}", tag(*own)),
        Base::Body(body) => match &body.name {
            Some(name) => format!("{} {name}", tag(body.kind)),
            None => format!("{} without a name", tag(body.kind)),
        },
    };
    let mut signs = String::new();
    for one in &kind.derived {
        if !matches!(one, Derived::Pointer) && signs.starts_with('*') {
            signs = format!("({signs})");
        }
        match one {
            Derived::Pointer => signs.insert(0, '*'),
            Derived::Array(Some(count)) => signs += &format!("[{count}]"),
            Derived::Array(None) => signs += "[]",
            Derived::Function => signs += "()",
        }
    }
    let first = if kind.consts & 1 != 0 { "const " } else { "" };
    let space = if signs.is_empty() { "" } else { " " };
    format!("{first}{base}{space}{signs}")
}

/// Whether two numbers are never the same type, on any computer that the code is for.
pub fn differ(one: Number, other: Number, is_small: bool) -> bool {
    if one.is_float != other.is_float {
        return true;
    }
    if one.is_float || one.size < 4 || other.size < 4 {
        return one.size != other.size;
    }
    let rank = |word: Word| match word {
        Word::Int => Some(0),
        Word::Long => Some(1),
        Word::LongLong => Some(2),
        _ => None,
    };
    if let (Some(one), Some(other)) = (rank(one.word), rank(other.word)) {
        return one != other;
    }
    if one.size == other.size {
        return false;
    }
    // There, a `size_t` is an `int`, and an `int32_t` is a `long`.
    let is_large = |one: Number| one.size == 8 && matches!(one.word, Word::Fixed | Word::LongLong);
    !is_small || is_large(one) != is_large(other)
}

impl Expression<'_, '_, '_, '_> {
    pub fn name_of(&self, operand: &Operand) -> String {
        let kind = operand.kind.as_ref();
        with_article(&kind.map(shown).unwrap_or_default())
    }

    /// Says when a value can't go somewhere.
    pub fn convert(&self, from: &Operand, to: &Type, how: &How) {
        let (Some(own), Some(wanted)) = (self.class_of(from), self.class(to)) else {
            return;
        };
        let wrong = |kind: DiagnosticKind| {
            let to = with_article(&shown(&to.clone().without_const()));
            let message = format!("this is {}, and {} {to}", self.name_of(from), how.wants());
            self.report(&from.span, kind, message);
        };
        if matches!(wanted, Class::Enum) {
            self.enum_in(from, to, how);
        }
        match (own, wanted) {
            (_, Class::Void) => {}
            (Class::Void, _) => {
                self.is_sure(from).then(|| self.nothing(from));
            }
            (Class::Group(own), Class::Group(wanted)) => {
                let is_other = self.is_other_group(&own, &wanted);
                is_other.then(|| wrong(DiagnosticKind::WrongType));
            }
            // Some attributes let anything go in a `union`.
            (_, Class::Group(wanted)) if is_union(&wanted) => {}
            (Class::Group(_), _) | (_, Class::Group(_)) => wrong(DiagnosticKind::WrongType),
            (Class::Pointer(own), Class::Pointer(wanted)) => {
                self.pointers(from, (own, wanted), to, how);
            }
            (Class::Pointer(_), Class::Number(number)) if number.word == Word::Bool => {}
            // `static HWND a = NULL;`, when a header for something else says that it is an `int`.
            (Class::Pointer(_), _) if self.walk.is_outside && from.value == Some(0) => {}
            (Class::Pointer(_), _) => wrong(DiagnosticKind::WrongPointer),
            (_, Class::Pointer(_)) if from.value == Some(0) => {}
            (_, Class::Pointer(_)) => wrong(DiagnosticKind::WrongPointer),
            (Class::Number(own), Class::Number(number)) => {
                self.too_big(from, own, number, to);
                self.number_in(from, own, number, to, how);
            }
            _ => {}
        }
    }

    fn too_big(&self, from: &Operand, own: Number, number: Number, to: &Type) {
        let Some(value) = from.value else { return };
        if own.is_float || number.is_float || number.word == Word::Bool || number.size >= 16 {
            return;
        }
        // `unsigned char a = -1` and `char a = 0xff` are wanted.
        let bits = number.size * 8;
        if !(-(1i128 << (bits - 1))..1i128 << bits).contains(&value) {
            let name = shown(&to.clone().without_const());
            let message = format!("{value} is too big for {}", with_article(&name));
            self.report(&from.span, DiagnosticKind::TooBig, message);
        }
    }

    fn is_other_group(&self, one: &Type, other: &Type) -> bool {
        let name = |kind: &Type| match &kind.base {
            Base::Tag(_, name) => Some(name.clone()),
            Base::Body(body) => body.name.clone(),
            _ => None,
        };
        // The place of a structure without a name.
        let place = |kind: &Type| match &kind.base {
            Base::Body(body) if body.name.is_none() => {
                let first = body.code.iter().find_map(|piece: &Piece| piece.at);
                first.map(|at| (kind.file, at))
            }
            _ => None,
        };
        match (name(one), name(other)) {
            // `#define rcu_head callback_head`
            (Some(one), Some(other)) => {
                let is_macro = |name: &str| self.walk.types.is_macro(name);
                one != other && !is_macro(&one) && !is_macro(&other)
            }
            (None, None) => {
                let both = place(one).zip(place(other));
                both.is_some_and(|(one, other)| one != other)
            }
            _ => place(one).or(place(other)).is_some(),
        }
    }

    fn pointers(&self, from: &Operand, (own, wanted): (Type, Type), to: &Type, how: &How) {
        let (Ok(own), Ok(wanted)) = (own.inside(), wanted.inside()) else {
            return;
        };
        let is_void = |one: &Type| one.derived.is_empty() && matches!(one.base, Base::Void);
        let is_function = |one: &Type| one.derived.first() == Some(&Derived::Function);
        let name = |kind: Option<&Type>| match kind.map(|kind| &kind.base) {
            Some(Base::Name(name)) => Some(name.clone()),
            _ => None,
        };
        // Each kind of build can have its own header, with the same names.
        let names = name(from.kind.as_ref()).zip(name(Some(to)));
        let has_same_name = names.is_some_and(|(one, other)| one == other)
            && own.derived.len() == wanted.derived.len();
        if !is_void(&own) && !is_void(&wanted) && !has_same_name && self.is_other(&own, &wanted) {
            let taken = own.taken().zip(wanted.taken());
            let taken = taken.filter(|(one, other)| one != other && is_function(&own));
            let message = match taken {
                Some((one, other)) => format!(
                    "this function takes {}, and {} one that takes {}",
                    many(one),
                    how.wants(),
                    many(other)
                ),
                None => {
                    let to = with_article(&shown(&to.clone().without_const()));
                    format!("this is {}, and {} {to}", self.name_of(from), how.wants())
                }
            };
            self.report(&from.span, DiagnosticKind::WrongPointer, message);
            return;
        }
        self.sign_of_pointers(from, &own, &wanted, how);
        // `NULL` can be anything.
        if own.is_const()
            && !wanted.is_const()
            && !is_function(&own)
            && !is_function(&wanted)
            && from.value != Some(0)
        {
            let message = format!(
                "this is `const`, and {} {}: it could be changed",
                how.wants(),
                with_article(&shown(&to.clone().without_const()))
            );
            self.report(&from.span, DiagnosticKind::ConstRemoved, message);
        }
    }

    /// Whether what two pointers point to is never the same.
    pub fn is_other(&self, own: &Type, wanted: &Type) -> bool {
        let is_function = |one: &Type| one.derived.first() == Some(&Derived::Function);
        if is_function(own) || is_function(wanted) {
            // Only how many arguments they take is compared.
            let taken = own.taken().zip(wanted.taken());
            return is_function(own) != is_function(wanted)
                || taken.is_some_and(|(one, other)| one != other);
        }
        let deep = |kind: &Type| -> Vec<_> {
            let all = kind.derived.iter();
            all.map(std::mem::discriminant).collect()
        };
        // A function that is deeper can say anything.
        if own.derived.contains(&Derived::Function) || wanted.derived.contains(&Derived::Function) {
            return false;
        }
        if deep(own) != deep(wanted) {
            return true;
        }
        let base = |kind: &Type| {
            self.class(&Type {
                derived: Vec::new(),
                ..kind.clone()
            })
        };
        match (base(own), base(wanted)) {
            (Some(Class::Number(one)), Some(Class::Number(other))) => {
                differ(one, other, self.walk.types.is_small)
            }
            (Some(Class::Group(one)), Some(Class::Group(other))) => {
                self.is_other_group(&one, &other)
            }
            (Some(Class::Enum), Some(Class::Number(number)))
            | (Some(Class::Number(number)), Some(Class::Enum)) => {
                number.is_float || number.size != 4
            }
            (Some(Class::Enum), Some(Class::Enum)) | (Some(Class::Void), Some(Class::Void)) => {
                false
            }
            (Some(_), Some(_)) => true,
            _ => false,
        }
    }

    /// What a function receives.
    pub fn given(&self, called: &Called, given: &[Operand], name: &Range<usize>) {
        // It can be several arguments, or none.
        if given.iter().any(|one| one.is_hidden) {
            return;
        }
        let before = self.walk.reports.borrow().len();
        if let Some(wanted) = &called.parameters {
            for (one, to) in given.iter().zip(wanted) {
                if !self.is_written(one.span.start) && !self.is_written(name.start) {
                    continue;
                }
                let how = How::Given(called.name.clone());
                self.convert(&self.decayed(one.clone()), to, &how);
            }
        }
        if called.is_outside {
            let mut reports = self.walk.reports.borrow_mut();
            let own = reports[before..].iter_mut();
            own.for_each(|one| one.is_of_system = true);
        }
        if let Some(format) = called.format {
            self.formatted(called, format, given, name);
        }
        self.size_of_pointer(called, given);
        self.absolute(&called.name, given);
    }

    /// `memset(a, 0, sizeof(a))`, where `a` is a pointer.
    fn size_of_pointer(&self, called: &Called, given: &[Operand]) {
        // Only the first argument of `memset` is a place.
        let is_copy = called.name != "memset";
        let (Some(size), true) = (given.get(2), MEMORY.contains(&&*called.name)) else {
            return;
        };
        let code = self.pieces(&size.span);
        let Some((first, mut rest)) = code.split_first() else {
            return;
        };
        while let [open, inside @ .., close] = rest
            && open.is("(")
            && close.is(")")
        {
            rest = inside;
        }
        let is_same = |one: &&Operand| {
            let own = self.pieces(&one.span);
            own.len() == rest.len() && own.iter().zip(rest).all(|(one, other)| one.is(&other.text))
        };
        let mut others = given[..if is_copy { 2 } else { 1 }].iter();
        let Some(one) = others.find(is_same) else {
            return;
        };
        if first.is("sizeof") && first.at.is_some() && self.is_pointer(one) {
            let name = self.shown(&one.span);
            let message = format!(
                "this is the size of the pointer{}, and not of what it points to",
                if name.is_empty() {
                    name
                } else {
                    format!(" `{name}`")
                }
            );
            self.report(&size.span, DiagnosticKind::PointerSize, message);
        }
    }

    /// Before an array becomes one.
    fn is_pointer(&self, operand: &Operand) -> bool {
        let kind = operand.kind.as_ref().and_then(|kind| self.walk.plain(kind));
        kind.is_some_and(|kind| kind.derived.first() == Some(&Derived::Pointer))
    }
}

fn is_union(kind: &Type) -> bool {
    match &kind.base {
        Base::Tag(tag, _) => *tag == UseKind::Union,
        Base::Body(body) => body.kind == UseKind::Union,
        _ => false,
    }
}
