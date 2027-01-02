//! The type and the value of each expression.

use std::ops::Range;
use std::rc::Rc;

use c_linker::Kind;
use c_linker::types::Spot;
use c_parser::TokenKind;

use super::bounds::Bounds;
use super::names::Called;
use super::{Walk, decayed};
use crate::error::DiagnosticKind;
use crate::expand::Piece;
use crate::late::is_late;
use crate::measure::{
    Base, Derived, INT, Number, Reader, Takes, Type, Word, letter, strength, text_size, wrapped,
};
use crate::ways::Report;

/// What a part of an expression is.
#[derive(Clone, Default)]
pub struct Operand {
    /// `None` when it isn't known.
    pub kind: Option<Type>,
    pub value: Option<i128>,
    /// Its pieces.
    pub span: Range<usize>,
    /// Something can be written in it, or its address can be taken.
    is_place: bool,
    /// The local variable that it is in.
    root: Option<Rc<str>>,
    /// The local variable where it points.
    pub points: Option<Rc<str>>,
    /// It is never less than zero.
    pub is_positive: bool,
    /// It is in something that is `const`.
    is_const: bool,
    called: Option<Rc<Called>>,
    /// The text between quotes.
    pub text: Option<Rc<str>>,
    /// A report about an index that is just after the end: `&a[3]` can be written.
    edge: Option<usize>,
    /// Only a macro says what it is, and it isn't known.
    pub is_hidden: bool,
    /// The sign that made it, when the user wrote it without parentheses around: `+` for `a + b`.
    pub sign: &'static str,
    /// `a == 1` or `a != 1`.
    test: Option<Rc<Test>>,
    /// It is `f`, and not `f()`.
    is_function: bool,
    /// 0 or 1: the result of a test.
    pub is_truth: bool,
    /// When they say more than its type.
    pub bounds: Option<Bounds>,
    /// The value of an `enum`, by its place.
    pub member: Option<(Spot, usize)>,
    /// How many bits a field has, when it isn't all its type.
    pub bits: Option<(Type, u64)>,
    /// `*` or `<<`, when the result can be too large for its type, and nobody asked before.
    pub is_overflowing: Option<&'static str>,
    /// `(int)a`: the user wants this type.
    pub is_cast: bool,
}

impl Operand {
    /// Something of a type, and nothing else is known of it.
    pub fn of(kind: &Type) -> Self {
        Self {
            kind: Some(kind.clone()),
            ..Self::default()
        }
    }
}

/// A name that is compared with a number.
struct Test {
    name: String,
    is_equal: bool,
    value: i128,
}

/// A type, once it is known.
pub enum Class {
    Number(Number),
    Enum,
    Pointer(Type),
    /// A structure or a `union`.
    Group(Type),
    Void,
}

pub struct Expression<'e, 'w, 'k, 'p> {
    pub walk: &'e Walk<'w, 'k, 'p>,
    code: &'e [Piece],
    at: usize,
    deep: usize,
}

const COMPARES: [&str; 6] = ["==", "!=", "<", ">", "<=", ">="];

/// Those that the messages about the order need.
const SIGNS: [&str; 19] = [
    "==", "!=", "<", ">", "<=", ">=", "&&", "||", "&", "|", "^", "<<", ">>", "+", "-", "*", "/",
    "%", "!",
];

const ASSIGNS: [&str; 10] = ["+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>="];

impl<'e, 'w, 'k, 'p> Expression<'e, 'w, 'k, 'p> {
    pub fn new(walk: &'e Walk<'w, 'k, 'p>, code: &'e [Piece]) -> Self {
        Self {
            walk,
            code,
            at: 0,
            deep: 0,
        }
    }

    /// `None` when something isn't understood.
    pub fn whole(&mut self) -> Option<Operand> {
        let found = self.comma()?;
        (self.at == self.code.len()).then_some(found)
    }

    fn text(&self) -> &'e str {
        self.code.get(self.at).map_or("", |piece| {
            if matches!(piece.kind, TokenKind::String | TokenKind::Character) {
                ""
            } else {
                &piece.text
            }
        })
    }

    fn take(&mut self, text: &str) -> bool {
        let is_there = self.at < self.code.len() && self.text() == text;
        self.at += usize::from(is_there);
        is_there
    }

    /// What is between the brackets that start here, which are left behind.
    fn inside(&mut self) -> Option<Range<usize>> {
        let mut reader = Reader {
            code: self.code,
            at: self.at,
        };
        reader.inside().ok()?;
        let found = self.at + 1..reader.at - 1;
        self.at = reader.at;
        Some(found)
    }

    pub fn pieces(&self, span: &Range<usize>) -> &'e [Piece] {
        &self.code[span.clone()]
    }

    /// Whether the user wrote it, and not a macro.
    pub fn is_written(&self, at: usize) -> bool {
        self.code.get(at).is_some_and(|piece| piece.at.is_some())
    }

    pub fn is_all_written(&self, span: &Range<usize>) -> bool {
        span.clone().all(|at| self.is_written(at))
    }

    /// The offsets of some pieces: those of the macro for the ones that come from it.
    pub fn place(&self, span: &Range<usize>) -> Option<Range<usize>> {
        let words = self.walk.function.words;
        let text = words.text();
        let places = self.code.get(span.clone())?.iter().filter_map(|piece| {
            if let Some(at) = piece.at {
                return Some(at..at + piece.text.len());
            }
            let word = words.at(piece.from?)?;
            // With its arguments.
            let close = Some(word + 1).filter(|&open| words.is(open, &["("]));
            let last = close.and_then(|open| words.pair(open)).unwrap_or(word);
            Some(words.places(&(word..last + 1)))
        });
        let all = places.reduce(|one, other| one.start.min(other.start)..one.end.max(other.end))?;
        // A piece of a name that a macro made is nowhere.
        (all.end <= text.len()).then_some(all)
    }

    pub fn report(&self, span: &Range<usize>, kind: DiagnosticKind, message: String) {
        if self.walk.quiet.get() == 0
            && let Some(range) = self.place(span)
        {
            let report = Report::new(range, kind, message);
            self.walk.reports.borrow_mut().push(report);
        }
    }

    pub fn class(&self, kind: &Type) -> Option<Class> {
        let kind = self.walk.plain(kind)?;
        Some(match kind.derived.first() {
            Some(Derived::Pointer) => Class::Pointer(kind),
            Some(_) => return None,
            None => match &kind.base {
                Base::Void => Class::Void,
                Base::Number(number) if number.word == Word::Vector => return None,
                Base::Number(number) => Class::Number(*number),
                Base::Name(_) => return None,
                Base::Tag(c_parser::UseKind::Enum, _) => Class::Enum,
                Base::Body(body) if body.kind == c_parser::UseKind::Enum => Class::Enum,
                Base::Tag(..) | Base::Body(_) => Class::Group(kind),
            },
        })
    }

    pub fn class_of(&self, operand: &Operand) -> Option<Class> {
        self.class(operand.kind.as_ref()?)
    }

    /// An array becomes a pointer, and a function too.
    pub fn decayed(&self, mut operand: Operand) -> Operand {
        let Some(kind) = operand.kind.take() else {
            return operand;
        };
        let Some(kind) = self.known_array(kind) else {
            return operand;
        };
        if matches!(kind.derived.first(), Some(Derived::Array(_))) {
            operand.points = operand.root.take();
            operand.value = None;
        }
        operand.kind = Some(decayed(kind));
        operand
    }

    /// The same type, without the `typedef` when it can be an array. `None` when it isn't known.
    fn known_array(&self, kind: Type) -> Option<Type> {
        if !kind.derived.is_empty() || !matches!(kind.base, Base::Name(_)) {
            return Some(kind);
        }
        let plain = self.walk.plain(&kind)?;
        let is_same = !matches!(
            plain.derived.first(),
            Some(Derived::Array(_) | Derived::Function)
        );
        Some(if is_same { kind } else { plain })
    }

    fn number(&self, number: Number, value: Option<i128>) -> Operand {
        Operand {
            kind: Some(Type::number(self.walk.types.file, number)),
            is_positive: value.is_some_and(|value| value >= 0),
            value,
            ..Operand::default()
        }
    }

    fn truth(&self, value: Option<bool>) -> Operand {
        Operand {
            is_positive: true,
            is_truth: true,
            bounds: Some(Bounds::TRUTH),
            ..self.number(INT, value.map(i128::from))
        }
    }

    fn unknown(&self) -> Operand {
        Operand::default()
    }

    /// The number that it is in a calculation. An `enum` isn't always signed.
    pub fn as_number(&self, operand: &Operand) -> Option<(Number, bool)> {
        let number = match self.class_of(operand)? {
            Class::Number(number) => number,
            Class::Enum => return Some((INT, true)),
            _ => return None,
        };
        let is_small = number.size < 4 && !number.is_float;
        let is_positive = operand.is_positive || is_small && number.is_unsigned;
        Some((if is_small { INT } else { number }, is_positive))
    }

    fn comma(&mut self) -> Option<Operand> {
        let start = self.at;
        let mut found = self.assign()?;
        while self.take(",") {
            found = self.assign()?;
            found = Operand {
                kind: found.kind,
                points: found.points,
                span: start..self.at,
                ..Operand::default()
            };
        }
        Some(found)
    }

    fn assign(&mut self) -> Option<Operand> {
        /// Deeper than this isn't written by hand.
        const DEEPEST: usize = 100;
        self.deep += 1;
        if self.deep > DEEPEST {
            return None;
        }
        let found = self.assignment();
        self.deep -= 1;
        found
    }

    fn assignment(&mut self) -> Option<Operand> {
        let start = self.at;
        let left = self.choice()?;
        let sign = self.text();
        let is_plain = sign == "=";
        if !is_plain && !ASSIGNS.contains(&sign) {
            return Some(left);
        }
        let place = self.at;
        self.at += 1;
        let right = self.assign()?;
        if self.is_written(place) {
            self.written(&left);
            self.assigned(is_plain, &left, &right);
            if let Some(bits) = left.bits.as_ref().filter(|_| is_plain) {
                self.in_bits(&right, bits);
            }
            if is_plain && let Some(kind) = &left.kind {
                let name = self.shown(&left.span);
                let how = super::How::Assigned(name);
                self.convert(&self.decayed(right.clone()), kind, &how);
            }
        }
        if matches!(sign, "/=" | "%=") {
            self.divided(place, &left, &right);
        }
        // `p += 1` is right for a pointer.
        if !is_plain && !matches!(sign, "+=" | "-=") {
            let sign = sign.trim_end_matches('=');
            self.calculated(sign, place, &left);
            self.calculated(sign, place, &self.decayed(right));
        }
        Some(Operand {
            kind: left.kind,
            is_positive: left.is_positive,
            span: start..self.at,
            ..Operand::default()
        })
    }

    /// The code of some pieces, when it is short enough for a message.
    pub fn shown(&self, span: &Range<usize>) -> String {
        const LONGEST: usize = 30;
        let place = self.place(span);
        let text = place.and_then(|place| self.walk.function.words.text().get(place));
        let text = text.map(|text| String::from_utf8_lossy(text).into_owned());
        text.filter(|text| text.len() <= LONGEST && !text.contains('\n'))
            .unwrap_or_default()
    }

    /// Something writes in it.
    fn written(&self, place: &Operand) {
        let Some(kind) = place.kind.as_ref().and_then(|kind| self.walk.plain(kind)) else {
            return;
        };
        // A macro can be something else in another build.
        if !place.is_place && self.is_all_written(&place.span) && !self.can_be_variable(&place.span)
        {
            let message = match &*self.shown(&place.span) {
                "" => "this is only a value: nothing can be written in it".to_owned(),
                name => format!("`{name}` is only a value: nothing can be written in it"),
            };
            self.report(&place.span, DiagnosticKind::NotAPlace, message);
        }
        if place.is_place
            && matches!(kind.derived.first(), Some(Derived::Array(_)))
            && self.is_simple(&place.span)
            && self.has_one_type(place)
        {
            let message = match &*self.shown(&place.span) {
                "" => "this is an array: only its values can change".to_owned(),
                name => format!("`{name}` is an array: only its values can change"),
            };
            self.report(&place.span, DiagnosticKind::NotAPlace, message);
        } else if place.is_place && (place.is_const || kind.is_const()) {
            let name = self.shown(&place.span);
            let message = match &*name {
                "" => "this is `const`: nothing can change it".to_owned(),
                name => format!("`{name}` is `const`: nothing can change it"),
            };
            self.report(&place.span, DiagnosticKind::ConstWritten, message);
        }
    }

    fn choice(&mut self) -> Option<Operand> {
        let start = self.at;
        let test = self.sides(1)?;
        if !self.take("?") {
            return Some(test);
        }
        // `a ?: b`
        if self.take(":") {
            self.choice()?;
            return Some(Operand {
                span: start..self.at,
                ..self.unknown()
            });
        }
        let walk = self.walk;
        let yes = walk.quietly(test.value == Some(0), || self.comma())?;
        if !self.take(":") {
            return None;
        }
        let is_yes = test.value.is_some_and(|value| value != 0);
        let no = walk.quietly(is_yes, || self.choice())?;
        let span = start..self.at;
        let found = match test.value {
            Some(0) => no,
            Some(_) => yes,
            None => self.either(self.decayed(yes), self.decayed(no)),
        };
        Some(Operand {
            span,
            is_place: false,
            root: None,
            text: None,
            sign: "",
            test: None,
            ..self.decayed(found)
        })
    }

    /// One of the two.
    fn either(&self, one: Operand, other: Operand) -> Operand {
        let points = one.points.clone().or(other.points.clone());
        let is_positive = one.is_positive && other.is_positive;
        let value = one.value.filter(|value| other.value == Some(*value));
        let bounds = self.bounds(&one).zip(self.bounds(&other));
        let bounds = bounds.map(|(one, other)| one.joined(other));
        let kind = match (self.class_of(&one), self.class_of(&other)) {
            (Some(Class::Pointer(kind)), Some(Class::Pointer(second))) => {
                // `a ? b : NULL`
                let is_void = |kind: &Type| {
                    let inner = kind.clone().inside();
                    inner.is_ok_and(|inner| {
                        inner.derived.is_empty() && matches!(inner.base, Base::Void)
                    })
                };
                let is_const = |kind: &Type| kind.clone().inside().is_ok_and(|one| one.is_const());
                if is_void(&kind) && one.value == Some(0) {
                    other.kind
                } else if is_void(&second) && other.value == Some(0)
                    || is_void(&kind)
                    || is_const(&kind) && !is_const(&second)
                {
                    one.kind
                } else {
                    other.kind
                }
            }
            (Some(Class::Pointer(_)), Some(Class::Number(_))) if other.value == Some(0) => one.kind,
            (Some(Class::Number(_)), Some(Class::Pointer(_))) if one.value == Some(0) => other.kind,
            (Some(Class::Number(_) | Class::Enum), Some(Class::Number(_) | Class::Enum)) => {
                let both = self.as_number(&one).zip(self.as_number(&other));
                both.map(|((one, _), (other, _))| {
                    Type::number(self.walk.types.file, self.common(one, other))
                })
            }
            (Some(Class::Group(_)), Some(Class::Group(_))) => one.kind,
            (Some(Class::Void), Some(Class::Void)) => one.kind,
            _ => None,
        };
        Operand {
            kind,
            value,
            points,
            is_positive,
            bounds,
            ..Operand::default()
        }
    }

    /// The type of a calculation with these two.
    fn common(&self, one: Number, other: Number) -> Number {
        if one.is_float || other.is_float {
            return match (one.is_float, other.is_float) {
                (true, true) if other.size > one.size => other,
                (true, _) => one,
                _ => other,
            };
        }
        let size = one.size.max(other.size);
        let is_unsigned = [one, other]
            .iter()
            .any(|kind| kind.is_unsigned && kind.size == size);
        let word = match one.size.cmp(&other.size) {
            std::cmp::Ordering::Greater => one.word,
            std::cmp::Ordering::Less => other.word,
            _ if one.word == other.word => one.word,
            _ => match (one.word, other.word) {
                (Word::Pointer, Word::Long) | (Word::Long, Word::Pointer) => Word::Pointer,
                _ => Word::Fixed,
            },
        };
        let target = self.walk.types.measurer.target;
        target.integer(size, is_unsigned).written(word)
    }

    /// `a + b * c`, from the signs that hold as much as this.
    fn sides(&mut self, least: u8) -> Option<Operand> {
        let start = self.at;
        let mut left = self.one()?;
        while let Some(found) = strength(self.text()).filter(|found| *found >= least) {
            let sign = self.text();
            let place = self.at;
            self.at += 1;
            // `A && (1 / A)`
            let never = match (sign, left.value) {
                ("&&", Some(0)) => true,
                ("||", Some(value)) => value != 0,
                _ => false,
            };
            let walk = self.walk;
            let right = walk.quietly(never, || self.sides(found + 1))?;
            self.ordered(sign, place, &left, &right);
            let test = self.test_of(sign, &left, &right);
            left = Operand {
                span: start..self.at,
                sign: self.sign_at(place),
                test,
                ..self.apply(sign, place, left, right)
            };
        }
        Some(left)
    }

    fn apply(&self, sign: &str, place: usize, left: Operand, right: Operand) -> Operand {
        let (left, right) = (self.decayed(left), self.decayed(right));
        // `MACRO(a) *b = c;`
        if !left.is_hidden && !right.is_hidden {
            self.calculated(sign, place, &left);
            self.calculated(sign, place, &right);
        }
        if matches!(sign, "&&" | "||") {
            let is_or = sign == "||";
            let decides = |value: Option<i128>| value.map(|value| (value != 0) == is_or);
            return self.truth(match (decides(left.value), decides(right.value)) {
                (Some(true), _) | (_, Some(true)) => Some(is_or),
                (Some(false), Some(false)) => Some(!is_or),
                _ => None,
            });
        }
        let is_test = matches!(sign, "==" | "!=" | "<" | ">" | "<=" | ">=");
        if is_test {
            self.compared_kinds(place, &left, &right);
        }
        let is_pointer = |one: &Operand| matches!(self.class_of(one), Some(Class::Pointer(_)));
        let both = self.as_number(&left).zip(self.as_number(&right));
        let Some(((one, first), (other, second))) = both else {
            if is_test {
                return self.truth(None);
            }
            if matches!(sign, "/" | "%") {
                self.divided(place, &left, &right);
            }
            self.added(sign, place, &left, &right);
            let is_added = |one: &Operand| self.as_number(one).is_some();
            return match sign {
                "-" if is_pointer(&left) && is_pointer(&right) => {
                    let target = self.walk.types.measurer.target;
                    self.number(target.long(false), None)
                }
                "+" | "-" if is_pointer(&left) && is_added(&right) => Operand {
                    kind: left.kind,
                    points: left.points,
                    ..Operand::default()
                },
                "+" if is_pointer(&right) && is_added(&left) => Operand {
                    kind: right.kind,
                    points: right.points,
                    ..Operand::default()
                },
                _ => self.unknown(),
            };
        };
        let is_float = one.is_float || other.is_float;
        if matches!(sign, "/" | "%") && !is_float {
            self.divided(place, &left, &right);
        }
        if matches!(sign, "<<" | ">>") {
            self.shifted(place, one, &right);
            let shift = right.value.and_then(|shift| u32::try_from(shift).ok());
            let shift = shift.filter(|shift| u64::from(*shift) < one.size * 8);
            let value = left.value.zip(shift).map(|(value, shift)| match sign {
                "<<" => wrapped(value << shift, one),
                _ => value >> shift,
            });
            let (bounds, is_overflowing) = self.result(sign, one, &left, &right);
            return Operand {
                is_positive: first && sign == ">>" || value.is_some_and(|value| value >= 0),
                bounds,
                is_overflowing,
                ..self.number(one, value)
            };
        }
        let common = self.common(one, other);
        for (operand, own) in [(&left, one), (&right, other)] {
            if own.size < common.size && !common.is_float && !is_test {
                self.too_late(operand, common.size);
            }
        }
        let is_positive = common.is_unsigned
            || match sign {
                "+" | "*" | "/" | "|" | "^" => first && second,
                "&" => first || second,
                "%" => first,
                _ => false,
            };
        let values = left.value.zip(right.value).filter(|_| !is_float);
        let Some((a, b)) = values.map(|(a, b)| (wrapped(a, common), wrapped(b, common))) else {
            if is_test {
                if !is_float {
                    self.compared(place, (&left, one, first), (&right, other, second));
                }
                if !is_float {
                    self.never_there(sign, place, &left, &right);
                }
                return self.truth(None);
            }
            let (bounds, is_overflowing) = self.result(sign, common, &left, &right);
            return Operand {
                is_positive,
                bounds,
                is_overflowing,
                ..self.number(common, None)
            };
        };
        if is_test {
            return self.truth(Some(match sign {
                "==" => a == b,
                "!=" => a != b,
                "<" => a < b,
                ">" => a > b,
                "<=" => a <= b,
                _ => a >= b,
            }));
        }
        let value = match sign {
            "|" => Some(a | b),
            "^" => Some(a ^ b),
            "&" => Some(a & b),
            "+" => a.checked_add(b),
            "-" => a.checked_sub(b),
            "*" => a.checked_mul(b),
            "/" => a.checked_div(b),
            _ => a.checked_rem(b),
        };
        if let Some(value) = value.filter(|_| !common.is_unsigned) {
            self.too_large(place, value, common, &left, &right);
        }
        Operand {
            is_positive: value.map_or(is_positive, |value| value >= 0),
            ..self.number(common, value.map(|value| wrapped(value, common)))
        }
    }

    /// Whether its type is the same in all the builds: a `typedef` can also be a macro, or something else on another side.
    pub fn has_one_type(&self, operand: &Operand) -> bool {
        let Some(kind) = &operand.kind else {
            return false;
        };
        let shown = super::convert::shown(kind);
        if shown.split(' ').any(|word| self.walk.types.is_macro(word)) {
            return false;
        }
        let Base::Name(name) = &kind.base else {
            return true;
        };
        let project = self.walk.types.known.code.project;
        let id = project.find_name(name);
        let all = id.map_or(&[][..], |id| project.declared_as(id)).iter();
        let count = all.filter(|place| project.declared(**place).kind == Kind::Typedef);
        // `WNDPROC`, from another system, is often written as an `int`.
        let is_loud = !name.contains(|one: char| one.is_ascii_lowercase());
        match count.count() {
            0 | 1 => !is_loud,
            _ => false,
        }
    }

    /// The value of an `enum` that is a variable, or a macro, on another side.
    fn can_be_variable(&self, span: &Range<usize>) -> bool {
        let [piece] = self.pieces(span) else {
            return false;
        };
        let project = self.walk.types.known.code.project;
        let id = project.find_name(&piece.text);
        let mut all = id.map_or(&[][..], |id| project.declared_as(id)).iter();
        all.any(|&place| project.declared(place).kind != Kind::EnumValue)
    }

    /// What the user wrote, whose type is the same in all the builds.
    pub fn is_sure(&self, operand: &Operand) -> bool {
        self.is_all_written(&operand.span) && self.has_one_type(operand)
    }

    /// A structure can only be copied, and a pointer can't be multiplied.
    fn calculated(&self, sign: &str, place: usize, operand: &Operand) {
        if !self.is_written(place) || operand.kind.is_none() {
            return;
        }
        let Some(class) = self.class_of(operand).filter(|_| self.is_sure(operand)) else {
            return;
        };
        let is_logic = matches!(sign, "&&" | "||" | "!");
        if is_logic {
            self.always_there(operand);
        }
        let wanted = match class {
            Class::Void => return self.nothing(operand),
            Class::Group(_) => "a number",
            Class::Pointer(_)
                if matches!(sign, "*" | "/" | "%" | "<<" | ">>" | "&" | "|" | "^" | "~") =>
            {
                "a number"
            }
            Class::Number(number)
                if number.is_float && matches!(sign, "%" | "<<" | ">>" | "&" | "|" | "^" | "~") =>
            {
                "a whole number"
            }
            _ => return,
        };
        let message = format!(
            "`{sign}` needs {wanted}, and this is {}",
            self.name_of(operand)
        );
        self.report(&operand.span, DiagnosticKind::NotANumber, message);
    }

    /// The value of a function that gives nothing, or of `*a` when `a` is a `void *`.
    pub fn nothing(&self, operand: &Operand) {
        // `static RETSIGTYPE f ARGUMENTS;` isn't always read as a function.
        if operand.span.len() == 1 {
            return;
        }
        let message = match &*self.shown(&operand.span) {
            "" => "this gives no value".to_owned(),
            text => format!("`{text}` gives no value"),
        };
        self.report(&operand.span, DiagnosticKind::VoidValue, message);
    }

    /// `if (f)`: a function is always somewhere, unless it is weak.
    fn always_there(&self, operand: &Operand) {
        if !operand.is_function {
            return;
        }
        let project = self.walk.types.known.code.project;
        let name = self.shown(&operand.span);
        let id = project.find_name(name.trim_matches(['(', ')']));
        let all = id.map_or(&[][..], |id| project.declared_as(id)).iter();
        let mut all = all.map(|&place| project.declared(place));
        let is_plain = |one: &c_linker::Declared| one.kind == Kind::Function && !one.is_weak();
        let has_code = all.clone().any(|one| one.is_defined());
        if has_code && all.all(is_plain) {
            let message = format!("`{name}` is a function, and is always true: is it `{name}()`?");
            self.report(&operand.span, DiagnosticKind::AlwaysSame, message);
        }
    }

    /// What decides an `if`, a loop, or a `switch`.
    pub fn tested(&self, operand: &Operand, is_switch: bool) {
        let operand = self.decayed(operand.clone());
        let Some(class) = self.class_of(&operand).filter(|_| self.is_sure(&operand)) else {
            return;
        };
        self.always_there(&operand);
        let is_wrong = match class {
            Class::Void => return self.nothing(&operand),
            Class::Group(_) => true,
            Class::Pointer(_) => is_switch,
            Class::Number(number) => is_switch && number.is_float,
            Class::Enum => false,
        };
        if is_wrong {
            let what = if is_switch {
                "a `switch` needs a whole number"
            } else {
                "a test needs a number"
            };
            let message = format!("{what}, and this is {}", self.name_of(&operand));
            self.report(&operand.span, DiagnosticKind::NotANumber, message);
        }
    }

    /// `int a[4] = b;`
    pub fn copied_array(&self, from: &Operand) {
        let is_variable = from.is_place && from.text.is_none() && self.is_simple(&from.span);
        if is_variable && from.kind.is_some() && self.is_sure(from) {
            let message = "an array can't be copied: its values need braces".to_owned();
            self.report(&from.span, DiagnosticKind::WrongType, message);
        }
    }

    /// Two pointers, or a pointer after a `-`.
    fn added(&self, sign: &str, place: usize, left: &Operand, right: &Operand) {
        let is_pointer = |one: &Operand| matches!(self.class_of(one), Some(Class::Pointer(_)));
        if !self.is_written(place) || !is_pointer(right) {
            return;
        }
        let message = match sign {
            "+" if is_pointer(left) => "two pointers can't be added",
            "-" if self.as_number(left).is_some() => "a pointer can't be taken from a number",
            _ => return,
        };
        if self.is_sure(left) && self.is_sure(right) {
            let span = left.span.start..right.span.end;
            self.report(&span, DiagnosticKind::NotANumber, message.to_owned());
        }
    }

    /// The sign at a place, when the user wrote it.
    fn sign_at(&self, place: usize) -> &'static str {
        let text = &*self.code[place].text;
        let known = SIGNS.iter().find(|one| **one == text);
        known
            .filter(|_| self.is_written(place))
            .map_or("", |one| one)
    }

    fn joined(&self, span: &Range<usize>) -> String {
        let all = self.pieces(span).iter().map(|piece| &*piece.text);
        all.collect::<Vec<_>>().join(" ")
    }

    /// Whether some code is only a place: `a`, `a->b[1]`.
    pub fn is_simple(&self, span: &Range<usize>) -> bool {
        self.is_all_written(span)
            && self.pieces(span).iter().all(|piece| {
                piece.kind != TokenKind::Symbol || [".", "->", "[", "]"].contains(&&*piece.text)
            })
            && !self.is_macro_in(span)
    }

    pub fn is_macro_in(&self, span: &Range<usize>) -> bool {
        let pieces = self.pieces(span).iter();
        let mut words = pieces.filter(|piece| piece.kind == TokenKind::Word);
        words.any(|piece| (self.walk.function.effect)(&piece.text).is_macro)
    }

    fn test_of(&self, sign: &str, left: &Operand, right: &Operand) -> Option<Rc<Test>> {
        if !matches!(sign, "==" | "!=") {
            return None;
        }
        let (name, value) = match (left.value, right.value) {
            (None, Some(value)) => (left, value),
            (Some(value), None) => (right, value),
            _ => return None,
        };
        self.is_simple(&name.span).then(|| {
            Rc::new(Test {
                name: self.joined(&name.span),
                is_equal: sign == "==",
                value,
            })
        })
    }

    /// What C does first isn't always what the code looks like.
    fn ordered(&self, sign: &str, place: usize, left: &Operand, right: &Operand) {
        if !self.is_written(place) {
            return;
        }
        let span = left.span.start..right.span.end;
        let is_compared = |one: &Operand| COMPARES.contains(&one.sign);
        let is_truth = |one: &Operand| {
            let class = self.class_of(one);
            one.is_truth
                || matches!(class, Some(Class::Number(number)) if number.word == Word::Bool)
        };
        let first = match sign {
            "&" | "|" | "^" if is_truth(left) != is_truth(right) => {
                [left, right].into_iter().find(|one| is_compared(one))
            }
            "<<" | ">>" => {
                let mut both = [left, right].into_iter();
                both.find(|one| matches!(one.sign, "+" | "-"))
            }
            "||" => [left, right].into_iter().find(|one| one.sign == "&&"),
            _ => None,
        };
        if let Some(first) = first {
            let message = format!(
                "`{}` is done before this `{sign}`: parentheses would say it",
                first.sign
            );
            self.report(&first.span, DiagnosticKind::Order, message);
        }
        if COMPARES.contains(&sign) && left.sign == "!" && !is_truth(right) {
            let message = format!("`!` is done before this `{sign}`: parentheses would say it");
            self.report(&left.span, DiagnosticKind::Order, message);
        }
        let is_order = |sign: &str| matches!(sign, "<" | ">" | "<=" | ">=");
        if is_order(sign) && is_order(left.sign) {
            let message = format!(
                "this compares the result of the first `{}`, that is 0 or 1",
                left.sign
            );
            self.report(&span, DiagnosticKind::AlwaysSame, message);
        }
        if let ("&&" | "||", Some(one), Some(other)) = (sign, &left.test, &right.test)
            && one.name == other.name
            && one.value != other.value
            && one.is_equal == other.is_equal
            && one.is_equal == (sign == "&&")
        {
            let name = one.name.replace(' ', "");
            let (answer, better) = match sign {
                "&&" => ("false", "||"),
                _ => ("true", "&&"),
            };
            let message =
                format!("always {answer}: `{name}` has only one value. Is it `{better}`?");
            self.report(&span, DiagnosticKind::AlwaysSame, message);
        }
        let is_text = |one: &Operand| one.text.is_some() && self.is_all_written(&one.span);
        if matches!(sign, "==" | "!=")
            && (is_text(left) && right.value.is_none() || is_text(right) && left.value.is_none())
        {
            let message = "this compares where the texts are, and not their letters".to_owned();
            self.report(&span, DiagnosticKind::TextCompared, message);
        }
        if !matches!(sign, "&&" | "||") {
            self.changed_twice(&left.span, &right.span, false);
        }
    }

    /// `a = a;`, `a = a++;`
    fn assigned(&self, is_plain: bool, left: &Operand, right: &Operand) {
        if is_plain
            && self.is_simple(&left.span)
            && self.joined(&left.span) == self.joined(&right.span)
        {
            let name = self.joined(&left.span).replace(' ', "");
            let message = format!("this gives `{name}` to itself");
            let span = left.span.start..right.span.end;
            self.report(&span, DiagnosticKind::DoesNothing, message);
        }
        self.changed_twice(&left.span, &right.span, true);
    }

    /// `a++ + a`: C doesn't say which side is done first.
    fn changed_twice(&self, left: &Range<usize>, right: &Range<usize>, is_assigned: bool) {
        let changed = |span: &Range<usize>| -> Vec<&str> {
            let is_change = |at: &usize| matches!(&*self.code[*at].text, "++" | "--");
            let signs = span
                .clone()
                .filter(is_change)
                .filter(|&at| self.is_written(at));
            let is_field = |at: usize| {
                let before = at.checked_sub(1).and_then(|at| self.code.get(at));
                before.is_some_and(|before| before.is(".") || before.is("->"))
            };
            let names = signs.filter_map(|at| {
                let is_name =
                    |at: &usize| span.contains(at) && self.is_local(*at) && !is_field(*at);
                let after = Some(at + 1).filter(is_name).filter(|at| {
                    let next = self.code.get(at + 1).map_or("", |next| &*next.text);
                    !matches!(next, "." | "->" | "[" | "(")
                });
                let name = at.checked_sub(1).filter(is_name).or(after)?;
                // `a = f(a++)`: the function is done before the `=`.
                let is_given = is_assigned && self.is_in_call(span, name);
                (!is_given).then(|| &*self.code[name].text)
            });
            names.collect()
        };
        let uses = |span: &Range<usize>, name: &str| {
            span.clone().any(|at| {
                let is_there = self.code[at].is(name) && self.is_written(at);
                let before = |far: usize| {
                    at.checked_sub(far)
                        .and_then(|at| self.code.get(at))
                        .map_or("", |one| &*one.text)
                };
                let is_read =
                    !matches!(before(1), "." | "->" | "sizeof" | "&") && before(2) != "sizeof";
                is_there && is_read
            })
        };
        let found = changed(left).into_iter().find(|name| uses(right, name));
        let found = found.or_else(|| changed(right).into_iter().find(|name| uses(left, name)));
        if let Some(name) = found {
            let message =
                format!("`{name}` changes here, and C doesn't say if it is before or after");
            let span = left.start..right.end;
            // `a = a++ + a`: once is enough.
            let place = self.place(&span);
            let is_inside = |one: &Report| {
                let place = place.as_ref();
                one.kind == DiagnosticKind::NoOrder
                    && place.is_some_and(|place| place.contains(&one.range.start))
            };
            let is_said = self.walk.reports.borrow().iter().any(is_inside);
            if !is_said {
                self.report(&span, DiagnosticKind::NoOrder, message);
            }
        }
    }

    fn is_in_call(&self, span: &Range<usize>, at: usize) -> bool {
        let mut depth = 0;
        for before in (span.start..at).rev() {
            match &*self.code[before].text {
                ")" | "]" => depth += 1,
                "(" if depth == 0 => {
                    let word = before.checked_sub(1).and_then(|at| self.code.get(at));
                    if word.is_some_and(|word| word.kind == TokenKind::Word) {
                        return true;
                    }
                }
                "(" | "[" if depth > 0 => depth -= 1,
                _ => {}
            }
        }
        false
    }

    /// With what is before it: `-a`, `(int)a`, `sizeof a`.
    fn one(&mut self) -> Option<Operand> {
        self.deep += 1;
        let start = self.at;
        let found = if self.deep > 100 || is_late() {
            None
        } else {
            self.with_sign()
        };
        self.deep -= 1;
        Some(Operand {
            span: start..self.at,
            ..found?
        })
    }

    fn with_sign(&mut self) -> Option<Operand> {
        let place = self.at;
        let sign = self.text();
        match sign {
            "+" | "-" | "~" => {
                self.at += 1;
                let inside = self.one()?;
                self.calculated(sign, place, &inside);
                let Some((number, _)) = self.as_number(&inside) else {
                    return Some(self.unknown());
                };
                let value = inside.value.map(|value| match sign {
                    "-" => -value,
                    "~" => !value,
                    _ => value,
                });
                let value = value.filter(|_| !number.is_float);
                Some(self.number(number, value.map(|value| wrapped(value, number))))
            }
            "!" => {
                self.at += 1;
                let inside = self.one()?;
                let inside = self.decayed(inside);
                self.calculated(sign, place, &inside);
                // `!!a == b` is wanted.
                let is_double = inside.sign == "!";
                Some(Operand {
                    sign: if is_double { "" } else { self.sign_at(place) },
                    ..self.truth(inside.value.map(|value| value == 0))
                })
            }
            "++" | "--" => {
                self.at += 1;
                let inside = self.one()?;
                if self.is_written(place) {
                    self.written(&inside);
                }
                Some(Operand {
                    kind: inside.kind,
                    ..Operand::default()
                })
            }
            // `&&label`
            "&&" => {
                self.at += 2;
                Some(self.unknown())
            }
            "&" => {
                self.at += 1;
                let inside = self.one()?;
                if let Some(edge) = inside.edge {
                    self.walk.reports.borrow_mut().remove(edge);
                }
                let is_value = inside.kind.is_some() && !inside.is_place;
                let is_name = self
                    .pieces(&inside.span)
                    .iter()
                    .any(|one| one.text.starts_with("__"));
                if is_value && self.is_written(place) && self.is_sure(&inside) && !is_name {
                    let message = "this is only a value: it has no address".to_owned();
                    self.report(&inside.span, DiagnosticKind::NotAPlace, message);
                }
                let is_whole = inside.is_place && !inside.is_const;
                // The address of something in a `const` structure would need its own type.
                let kind = inside.kind.filter(|_| is_whole).and_then(|kind| {
                    let kind = self.known_array(kind)?;
                    let is_function = kind.derived.first() == Some(&Derived::Function);
                    Some(if is_function { kind } else { kind.pointer() })
                });
                Some(Operand {
                    kind,
                    points: inside.root,
                    is_positive: true,
                    ..Operand::default()
                })
            }
            "*" => {
                self.at += 1;
                let inside = self.one()?;
                Some(self.target_of(place, inside, "*"))
            }
            "__extension__" | "__real__" | "__imag__" => {
                self.at += 1;
                self.one()
            }
            "sizeof" | "_Alignof" | "alignof" | "__alignof__" | "__alignof" => {
                self.at += 1;
                let kind = if self.text() == "(" && self.is_cast() {
                    let inside = self.inside()?;
                    self.type_in(&inside)
                } else {
                    let walk = self.walk;
                    walk.quietly(true, || self.one())?.kind
                };
                let measurer = &self.walk.types.measurer;
                let is_same_size = self.walk.types.has_build
                    || kind.as_ref().is_some_and(|kind| self.has_one_size(kind));
                let size = kind
                    .and_then(|kind| self.walk.plain(&kind))
                    .and_then(|kind| measurer.size(&kind).ok());
                let size = size.map(|size| {
                    i128::from(if sign == "sizeof" {
                        size.size
                    } else {
                        size.align
                    })
                });
                // `int a[]`, or a size that isn't the same on all the computers.
                let size = size.filter(|size| *size > 0 && is_same_size);
                // It is seldom the same on all the computers, and always small.
                const LARGE: i128 = 0xffff;
                Some(Operand {
                    is_positive: true,
                    bounds: Some(Bounds::new(0, size.unwrap_or(LARGE))),
                    ..self.number(measurer.target.long(true), size)
                })
            }
            "(" if self.is_cast() => {
                let inside = self.inside()?;
                let kind = self.type_in(&inside);
                if self.text() == "{" {
                    self.inside()?;
                    let operand = Operand {
                        kind,
                        is_place: true,
                        ..Operand::default()
                    };
                    return self.rest(operand, place);
                }
                let operand = self.one()?;
                let has_plain_type = self.is_all_written(&inside)
                    && kind
                        .as_ref()
                        .is_some_and(|kind| matches!(kind.base, Base::Number(_)));
                Some(self.cast(kind, operand, has_plain_type))
            }
            _ => {
                let first = self.first()?;
                self.rest(first, place)
            }
        }
    }

    /// Whether a type takes as much on 32 bits as on 64. Nothing is said of the structures.
    fn has_one_size(&self, kind: &Type) -> bool {
        let Some(kind) = self.walk.plain(kind) else {
            return false;
        };
        let is_array = |one: &Derived| matches!(one, Derived::Array(_));
        kind.derived.iter().all(is_array)
            && matches!(kind.base, Base::Number(number) if !matches!(number.word, Word::Long | Word::Pointer))
    }

    /// Whether the parentheses that start here have a type.
    fn is_cast(&self) -> bool {
        let Some(next) = self.code.get(self.at + 1) else {
            return false;
        };
        if next.kind != TokenKind::Word || self.is_local(self.at + 1) {
            return false;
        }
        let types = self.walk.types;
        let reader = Reader {
            code: self.code,
            at: self.at + 1,
        };
        if types.measurer.is_type(types.file, &reader)
            || self.walk.hidden.borrow().contains(&next.text)
        {
            return true;
        }
        // `(a_t *)`, `(a_t)b`, whose type isn't known.
        let mut end = self.at + 2;
        while self.code.get(end).is_some_and(|piece| piece.is("*")) {
            end += 1;
        }
        let after = self.code.get(end + 1);
        self.code.get(end).is_some_and(|piece| piece.is(")"))
            && (end > self.at + 2
                || after.is_some_and(|after| {
                    !matches!(after.kind, TokenKind::Symbol) && !after.is("sizeof")
                }))
    }

    fn type_in(&self, inside: &Range<usize>) -> Option<Type> {
        let types = self.walk.types;
        let code = self.pieces(inside);
        types.measurer.type_name(types.file, code).ok()
    }

    /// `has_plain_type`: the words of the type are those of C, and not a name that can be something else.
    fn cast(&self, kind: Option<Type>, operand: Operand, has_plain_type: bool) -> Operand {
        let operand = self.decayed(operand);
        let class = kind.as_ref().and_then(|kind| self.class(kind));
        let value = match &class {
            Some(Class::Number(number)) if !number.is_float => {
                operand.value.map(|value| wrapped(value, *number))
            }
            Some(Class::Enum | Class::Pointer(_)) => operand.value,
            _ => None,
        };
        self.casted(class.as_ref(), &operand, has_plain_type);
        let is_pointer = matches!(class, Some(Class::Pointer(_)));
        let bounds = self.bounds(&operand);
        Operand {
            bounds,
            is_cast: true,
            is_positive: value.is_some_and(|value| value >= 0),
            kind: kind.map(Type::without_const),
            value,
            points: operand.points.filter(|_| is_pointer),
            ..Operand::default()
        }
    }

    fn is_local(&self, at: usize) -> bool {
        let locals = &self.walk.function.locals;
        let piece = self.code.get(at);
        piece.is_some_and(|piece| match piece.at {
            Some(at) => locals.at(at).is_some(),
            None => self.walk.names.contains(&piece.text),
        })
    }

    /// What `*a`, `a->b` or `a[0]` reads. The place is the one of the sign.
    fn target_of(&self, place: usize, operand: Operand, sign: &str) -> Operand {
        let was_array = operand
            .kind
            .clone()
            .and_then(|kind| self.known_array(kind))
            .is_some_and(|kind| matches!(kind.derived.first(), Some(Derived::Array(_))));
        let root = operand.root.clone().filter(|_| was_array);
        let is_const = operand.is_const && was_array;
        let operand = self.decayed(operand);
        let Some(class) = self.class_of(&operand) else {
            return Operand {
                is_place: true,
                ..Operand::default()
            };
        };
        let Class::Pointer(kind) = class else {
            if self.is_written(place) && !matches!(class, Class::Void) {
                let name = self.name_of(&operand);
                let is_group = matches!(class, Class::Group(_));
                let message = match sign {
                    "->" if is_group => {
                        format!("this is {name}, and not a pointer: its fields need a `.`")
                    }
                    _ => format!("`{sign}` needs a pointer, and this is {name}"),
                };
                self.report(&operand.span, DiagnosticKind::NotAPointer, message);
            }
            return Operand::default();
        };
        let Ok(inner) = kind.inside() else {
            return Operand::default();
        };
        // `*f` is `f`.
        let kind = match inner.derived.first() {
            Some(Derived::Function) => inner.pointer(),
            _ => inner,
        };
        Operand {
            kind: Some(kind),
            is_place: true,
            root,
            is_const,
            ..Operand::default()
        }
    }

    /// What comes after it: `a.b`, `a[1]`, `a(2)`, `a++`.
    fn rest(&mut self, mut operand: Operand, start: usize) -> Option<Operand> {
        loop {
            operand.span = start..self.at;
            let place = self.at;
            match self.text() {
                mark @ ("." | "->") => {
                    self.at += 1;
                    let name = self.code.get(self.at)?;
                    if name.kind != TokenKind::Word {
                        return None;
                    }
                    self.at += 1;
                    if mark == "->" {
                        operand = self.target_of(place, operand, "->");
                    } else if let Some(Class::Pointer(_)) = self.class_of(&operand)
                        && self.is_written(place)
                    {
                        let message =
                            format!("this is {}: its fields need a `->`", self.name_of(&operand));
                        self.report(&operand.span, DiagnosticKind::NotAPointer, message);
                        operand.kind = None;
                    }
                    // `a->PRIVATE(b)`
                    if self.text() == "(" && (self.walk.function.effect)(&name.text).is_macro {
                        operand.kind = None;
                    }
                    let kind = operand.kind.as_ref();
                    let is_const = operand.is_const
                        || kind.is_some_and(|kind| {
                            self.walk.plain(kind).is_some_and(|kind| kind.is_const())
                        });
                    let field = kind.and_then(|kind| self.walk.field(kind, &name.text));
                    let (kind, bits) = field.unzip();
                    let bits = bits.flatten();
                    operand = Operand {
                        // The type of some bits is not the one that is written.
                        bits: kind.clone().zip(bits),
                        kind: kind.filter(|_| bits.is_none()),
                        is_place: true,
                        root: operand.root,
                        is_const,
                        ..Operand::default()
                    };
                }
                "[" => {
                    let inside = self.inside()?;
                    let index = self.within(&inside)?;
                    let is_number = self.as_number(&operand).is_some();
                    // `1[a]`
                    if is_number && !matches!(self.class_of(&index), Some(Class::Number(_))) {
                        operand = Operand::default();
                        continue;
                    }
                    let edge = self.indexed(&operand, &index, &inside);
                    operand = self.target_of(place, operand, "[");
                    operand.edge = edge;
                }
                "(" => operand = self.call(operand)?,
                "++" | "--" => {
                    self.at += 1;
                    if self.is_written(place) {
                        self.written(&operand);
                    }
                    operand = Operand {
                        kind: operand.kind,
                        ..Operand::default()
                    };
                }
                _ => return Some(operand),
            }
        }
    }

    /// Reads all that is in some brackets.
    fn within(&mut self, inside: &Range<usize>) -> Option<Operand> {
        let after = std::mem::replace(&mut self.at, inside.start);
        let found = self.comma()?;
        let is_whole = self.at == inside.end;
        self.at = after;
        is_whole.then_some(found)
    }

    fn call(&mut self, operand: Operand) -> Option<Operand> {
        let start = operand.span.clone();
        let inside = self.inside()?;
        let mut given = Vec::new();
        if !inside.is_empty() {
            let after = std::mem::replace(&mut self.at, inside.start);
            loop {
                given.push(self.assign()?);
                if self.at == inside.end {
                    break;
                }
                if !self.take(",") {
                    return None;
                }
            }
            self.at = after;
        }
        if let Some(called) = &operand.called {
            self.given(called, &given, &start);
            if self.walk.is_outside
                && !called.name.starts_with("__builtin_")
                && called.result.is_some()
                && self.is_all_written(&start)
            {
                let message = format!(
                    "a global variable can't start from the result of `{}`",
                    called.name
                );
                self.report(&start, DiagnosticKind::NotAConstant, message);
            }
            return Some(Operand {
                kind: called.result.clone().map(Type::without_const),
                ..Operand::default()
            });
        }
        let is_other = match self.class_of(&operand) {
            Some(Class::Number(_) | Class::Enum | Class::Group(_)) => true,
            // `name(1)`, when `name` is a `char *`.
            Some(Class::Pointer(kind)) => {
                kind.derived.get(1) != Some(&Derived::Function) && !matches!(kind.base, Base::Void)
            }
            _ => false,
        };
        // `#define max(a, b)`, and a variable with the same name. `int f OF((a_t));` isn't always read as a function.
        let project = self.walk.types.known.code.project;
        let can_be_called = |at: usize| {
            let piece = &self.code[at];
            let id = project.find_name(&piece.text);
            let mut all = id.map_or(&[][..], |id| project.declared_as(id)).iter();
            piece.kind == TokenKind::Word
                && ((self.walk.function.effect)(&piece.text).is_macro
                    || !self.is_local(at)
                        && all.any(|&place| project.declared(place).kind == Kind::Function))
        };
        if is_other
            && self.has_one_type(&operand)
            && self.is_all_written(&start)
            && !start.clone().any(can_be_called)
        {
            let message = format!("this is {}, and not a function", self.name_of(&operand));
            self.report(&start, DiagnosticKind::NotAFunction, message);
            return Some(self.unknown());
        }
        let taken = operand.kind.as_ref().and_then(|kind| self.walk.plain(kind));
        let taken = taken.and_then(|kind| kind.taken());
        if let Some(takes) = taken
            && !takes.accepts(given.len())
            && !given.iter().any(|one| one.is_hidden)
            && self.is_all_written(&start)
            && self.has_one_type(&operand)
        {
            let count = match (takes.count, takes.is_open) {
                (1, false) => "1 argument".to_owned(),
                (count, false) => format!("{count} arguments"),
                (count, true) => format!("at least {count} of them"),
            };
            let name = self.shown(&start);
            let what = if name.is_empty() {
                "this".to_owned()
            } else {
                format!("`{name}`")
            };
            let message = format!("{what} takes {count}, and not {}", given.len());
            self.report(&start, DiagnosticKind::Arguments, message);
        }
        // Through a pointer.
        let kind = operand.kind.and_then(|kind| self.walk.plain(&kind));
        let kind = kind.and_then(|mut kind| {
            if kind.derived.first() == Some(&Derived::Pointer) {
                kind.derived.remove(0);
            }
            (kind.derived.first() == Some(&Derived::Function)).then(|| {
                kind.derived.remove(0);
                kind.without_const()
            })
        });
        Some(Operand {
            kind,
            ..Operand::default()
        })
    }

    fn first(&mut self) -> Option<Operand> {
        let piece = self.code.get(self.at)?;
        let types = self.walk.types;
        match piece.kind {
            TokenKind::Number => {
                self.at += 1;
                let found = types.measurer.literal(types.file, &piece.text).ok();
                return Some(match found {
                    Some((number, value)) => self.number(number, value),
                    None => self.unknown(),
                });
            }
            TokenKind::Character => {
                self.at += 1;
                return Some(match letter(&piece.text) {
                    Some(value) => self.number(INT, Some(value)),
                    None => self.unknown(),
                });
            }
            TokenKind::String => return Some(self.quoted()),
            TokenKind::Word => {}
            _ if piece.is("(") => {
                let inside = self.inside()?;
                // `({ ... })`
                if self.code[inside.start].is("{") {
                    return Some(self.unknown());
                }
                let found = self.within(&inside)?;
                return Some(Operand { sign: "", ..found });
            }
            _ => return None,
        }
        self.named(piece)
    }

    /// `"a" "b"`
    fn quoted(&mut self) -> Operand {
        let mut text = String::new();
        let mut size = Some(1);
        let mut is_known = true;
        let start = self.at;
        while let Some(piece) = self.code.get(self.at) {
            match piece.kind {
                TokenKind::String => {
                    let inside = piece.text.strip_prefix('"');
                    let inside = inside.and_then(|text| text.strip_suffix('"'));
                    is_known &= inside.is_some();
                    text.push_str(inside.unwrap_or_default());
                    size = size.zip(text_size(piece)).map(|(size, own)| size + own - 1);
                }
                // `"%" PRIu64`, when nothing says what it is.
                TokenKind::Word if self.at > start => is_known = false,
                _ => break,
            }
            self.at += 1;
        }
        let kind = is_known.then(|| {
            let mut kind = Type::number(self.walk.types.file, Number::new(1, false));
            kind.derived.push(Derived::Array(size));
            kind
        });
        Operand {
            kind,
            is_place: true,
            text: is_known.then(|| text.into()),
            ..Operand::default()
        }
    }

    fn named(&mut self, piece: &Piece) -> Option<Operand> {
        let walk = self.walk;
        let types = walk.types;
        let name = &*piece.text;
        let at = self.at;
        self.at += 1;
        if self.is_local(at) {
            let words = walk.function.words;
            let word = piece.at.and_then(|at| words.at(at));
            let declared = word.and_then(|word| walk.function.variable(word));
            let locals = walk.locals.borrow();
            let found = declared.and_then(|declared| locals.get(&declared));
            return Some(match found {
                Some(local) => Operand {
                    is_positive: declared.is_some_and(|at| walk.only_grows(at)),
                    kind: Some(local.kind.clone()),
                    is_place: true,
                    // A parameter that is written as an array is already a pointer.
                    root: local.is_short.then(|| name.into()),
                    ..Operand::default()
                },
                None => Operand {
                    is_place: true,
                    ..Operand::default()
                },
            });
        }
        let is_called = self.text() == "(";
        match name {
            "true" => return Some(self.truth(Some(true))),
            "false" => return Some(self.truth(Some(false))),
            "nullptr" | "NULL" => {
                let mut kind = Type::number(types.file, INT);
                kind.base = Base::Void;
                return Some(Operand {
                    kind: Some(kind.pointer()),
                    value: Some(0),
                    ..Operand::default()
                });
            }
            "__func__" | "__FUNCTION__" | "__PRETTY_FUNCTION__" => {
                let mut kind = Type::number(types.file, Number::new(1, false));
                kind.derived.push(Derived::Array(None));
                return Some(Operand {
                    kind: Some(kind),
                    ..Operand::default()
                });
            }
            "__LINE__" => return Some(self.number(INT, None)),
            // `likely(a)`
            "__builtin_expect" if is_called => {
                let inside = self.inside()?;
                self.within(&inside)?;
                return Some(self.unknown());
            }
            // `va_arg(list, int)`
            "__builtin_va_arg" if is_called => {
                let inside = self.inside()?;
                let code = self.pieces(&inside);
                let comma = code.iter().rposition(|piece| piece.is(","))?;
                return Some(Operand {
                    kind: self.type_in(&(inside.start + comma + 1..inside.end)),
                    ..Operand::default()
                });
            }
            _ => {}
        }
        let is_hidden = walk.hidden.borrow().contains(name);
        let mut unknown = |is_known: bool| {
            if is_called && !is_known {
                self.inside()?;
            }
            Some(Operand {
                is_place: true,
                is_hidden: !is_known,
                ..Operand::default()
            })
        };
        let builtin = name.strip_prefix("__builtin_");
        let is_macro = || (walk.function.effect)(name).is_macro && !types.is_only_of_system(name);
        if is_hidden || is_macro() {
            return unknown(false);
        }
        if is_called || builtin.is_some() {
            return match types.function(builtin.unwrap_or(name)) {
                Some(called) => Some(Operand {
                    called: Some(called),
                    ..Operand::default()
                }),
                None => match types.global(name) {
                    Some(found) => Some(Operand {
                        kind: Some(found.kind),
                        ..Operand::default()
                    }),
                    // It can be a macro that takes a type.
                    None => unknown(false),
                },
            };
        }
        if let Some(found) = types.global(name) {
            return Some(Operand {
                is_positive: found.value.is_some_and(|value| value >= 0),
                kind: Some(found.kind),
                value: found.value,
                is_place: found.is_variable,
                member: found.member,
                ..Operand::default()
            });
        }
        let Some(called) = types.function(name) else {
            return unknown(true);
        };
        let kind = called.result.clone().map(|mut kind| {
            kind.consts = kind.known_consts();
            kind.derived.insert(0, Derived::Function);
            let count = called.parameters.as_ref().map(Vec::len);
            kind.takes = count.map(|count| Takes {
                count,
                is_open: called.is_open,
            });
            kind
        });
        Some(Operand {
            kind,
            is_place: true,
            called: Some(called),
            is_function: true,
            ..Operand::default()
        })
    }
}
