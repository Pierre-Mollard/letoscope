//! What a number loses when it goes somewhere else, and what is too large for its type: a product that is calculated as an `int`
//! before it becomes a `long`, a size in a `char`, a value of another `enum`...

use std::collections::HashSet;
use std::ops::Range;

use c_linker::types::Spot;
use c_linker::words::word_around;
use c_parser::{TokenKind, UseKind};

use super::bounds::{Asked, Bounds};
use super::convert::{How, shown, with_article};
use super::value::{Class, Expression, Operand};
use crate::error::DiagnosticKind;
use crate::measure::{Base, Derived, Number, Type, Word};

/// A file, and what is between the braces of an `enum`.
type EnumPlace = (Spot, Range<usize>);

/// A number of things that is multiplied by this at most is nearly never too large.
const SMALL: i128 = 4096;

impl Expression<'_, '_, '_, '_> {
    fn is_written_here(&self, operand: &Operand) -> bool {
        self.is_all_written(&operand.span) && !operand.is_hidden
    }

    fn has_sure_type(&self, kind: &Type) -> bool {
        self.has_one_type(&Operand::of(kind))
    }

    /// A number as it is written, without what is around it: `1.5`, `(-1.5)`.
    fn is_literal(&self, span: &Range<usize>) -> bool {
        let mut pieces = self.pieces(span).iter();
        self.is_all_written(span)
            && pieces.all(|one| {
                matches!(one.kind, TokenKind::Number | TokenKind::Character)
                    || ["(", ")", "-", "+"].contains(&&*one.text)
            })
    }

    /// Between which values a calculation is, and the sign that makes it too large for its type.
    pub fn result(
        &self,
        sign: &str,
        number: Number,
        left: &Operand,
        right: &Operand,
    ) -> (Option<Bounds>, Option<&'static str>) {
        let both = self.bounds(left).zip(self.bounds(right));
        let found = both.and_then(|(one, other)| one.calculated(sign, other));
        let is_right = found
            .zip(Bounds::of(number))
            .is_some_and(|(found, all)| found.is_in(all));
        if is_right {
            return (found, None);
        }
        if matches!(sign, "+" | "-" | "*" | "|" | "^")
            && let Some(before) = left.is_overflowing.or(right.is_overflowing)
        {
            return (None, Some(before));
        }
        let is_open = |one: &Operand| {
            one.value.is_none() && self.is_simple(&one.span) && !self.was_asked(one, Asked::Size)
        };
        let sign = match sign {
            "*" if number.size == 4 => {
                let is_large = |one: &Operand| one.value.is_some_and(|value| value.abs() > SMALL);
                let is_risky = is_open(left) && is_open(right)
                    || is_open(left) && is_large(right)
                    || is_large(left) && is_open(right);
                is_risky.then_some("*")
            }
            "<<" if number.size == 4 => {
                // `1 << a`, or `bytes[0] << 24`.
                let is_one = left.value.is_some() && is_open(right);
                let is_small =
                    matches!(self.class_of(left), Some(Class::Number(own)) if own.size < 4);
                let is_byte = is_small && self.is_simple(&left.span) && right.value.is_some();
                (is_one || is_byte).then_some("<<")
            }
            _ => None,
        };
        (None, sign)
    }

    /// `long c = a * b;`, with two `int`s: the product was already cut.
    pub fn too_late(&self, operand: &Operand, size: u64) {
        let Some(sign) = operand.is_overflowing.filter(|_| size == 8) else {
            return;
        };
        let Some((number, _)) = self.as_number(operand).filter(|(own, _)| own.size == 4) else {
            return;
        };
        if !self.is_written_here(operand) {
            return;
        }
        let own = with_article(if number.is_unsigned {
            "unsigned int"
        } else {
            "int"
        });
        let message = format!(
            "this `{sign}` is calculated as {own}, and can be too large for it: it only becomes larger after"
        );
        self.report(&operand.span, DiagnosticKind::EarlyOverflow, message);
    }

    /// `2147483647 + 1`
    pub fn too_large(
        &self,
        place: usize,
        value: i128,
        number: Number,
        left: &Operand,
        right: &Operand,
    ) {
        let is_right = Bounds::of(number).is_none_or(|all| (all.least..=all.most).contains(&value));
        if is_right || !self.is_written(place) {
            return;
        }
        let span = left.span.start..right.span.end;
        let name = with_article(match number.size {
            4 => "int",
            _ => "long",
        });
        let message = format!("{value} is too large for {name}, and this is calculated as one");
        self.report(&span, DiagnosticKind::Overflow, message);
    }

    /// A test whose answer only depends on the types: `a == 300`, when `a` is an `unsigned char`.
    pub fn never_there(&self, sign: &str, place: usize, left: &Operand, right: &Operand) {
        // `300 == a` is `a == 300`.
        let (name, value, sign, constant) = match (left.value, right.value) {
            (None, Some(value)) => (left, value, sign, right),
            (Some(value), None) => {
                let opposite = match sign {
                    "<" => ">",
                    ">" => "<",
                    "<=" => ">=",
                    ">=" => "<=",
                    _ => sign,
                };
                (right, value, opposite, left)
            }
            _ => return,
        };
        let Some(bounds) = self.bounds(name).filter(|_| !name.is_truth) else {
            return;
        };
        let Some((own, _)) = self.as_number(name) else {
            return;
        };
        // `a == -1`, when `a` has no sign, asks for the largest number. And -1 is equal to `0xffffffff`, that has no sign.
        let has_no_sign =
            matches!(self.class_of(constant), Some(Class::Number(one)) if one.is_unsigned);
        let is_sizeof = self.pieces(&name.span).iter().any(|one| one.is("sizeof"));
        if own.is_unsigned && own.size >= 4 && value < 0
            || has_no_sign && !own.is_unsigned
            || is_sizeof
            || !self.is_literal(&constant.span)
            || !self.is_written(place)
            || !self.is_sure(name)
            || self.is_macro_in(&name.span)
        {
            return;
        }
        let answer = match sign {
            "==" if value < bounds.least || value > bounds.most => false,
            "!=" if value < bounds.least || value > bounds.most => true,
            "<" if bounds.most < value => true,
            "<" if bounds.least >= value => false,
            ">" if bounds.least > value => true,
            ">" if bounds.most <= value => false,
            "<=" if bounds.most <= value => true,
            "<=" if bounds.least > value => false,
            ">=" if bounds.least >= value => true,
            ">=" if bounds.most < value => false,
            _ => return,
        };
        let what = match &*self.shown(&name.span) {
            "" => "this".to_owned(),
            text => format!("`{text}`"),
        };
        let why = if bounds.least == 0 && value == 0 {
            "is never less than 0".to_owned()
        } else {
            let all = format!("is always from {} to {}", bounds.least, bounds.most);
            // Each kind of computer has its own `char`.
            let is_char = matches!(self.class_of(name), Some(Class::Number(one)) if one.size == 1);
            match is_char && bounds.least < 0 {
                true => format!("{all} where a `char` has a sign"),
                false => all,
            }
        };
        let message = format!("always {answer}: {what} {why}");
        let span = left.span.start..right.span.end;
        self.report(&span, DiagnosticKind::AlwaysSame, message);
    }

    /// What goes in a number.
    pub fn number_in(&self, from: &Operand, own: Number, number: Number, to: &Type, how: &How) {
        if number.word == Word::Bool || !self.is_written_here(from) {
            return;
        }
        if !number.is_float && number.size > own.size {
            self.too_late(from, number.size);
        }
        if !self.has_one_type(from) || !self.has_sure_type(to) {
            return;
        }
        let name = with_article(&shown(&to.clone().without_const()));
        let report = |kind, end: &str| {
            let message = format!(
                "this is {}, and {} {name}: {end}",
                self.name_of(from),
                how.wants()
            );
            self.report(&from.span, kind, message);
        };
        if own.is_float || number.is_float {
            let is_literal = self.is_literal(&from.span);
            if own.is_float && !number.is_float {
                if !is_literal {
                    return report(
                        DiagnosticKind::LossyConversion,
                        "what is after the point is lost",
                    );
                }
                let text: String = self
                    .pieces(&from.span)
                    .iter()
                    .map(|one| &*one.text)
                    .collect();
                let text = text
                    .trim_matches(['(', ')', '-', '+'])
                    .trim_end_matches(['f', 'F', 'l', 'L']);
                let value = text.parse::<f64>().ok();
                if value.is_some_and(|value| value.fract() != 0.0) {
                    let message = format!("{text} loses what is after its point in {name}");
                    self.report(&from.span, DiagnosticKind::LostValue, message);
                }
            } else if own.size > number.size && own.is_float && !is_literal
                || !own.is_float && own.size >= number.size && from.value.is_none()
            {
                report(DiagnosticKind::LossyConversion, "it can lose some digits");
            }
            return;
        }
        let Some((bounds, all)) = self.bounds(from).zip(Bounds::of(number)) else {
            return;
        };
        // `char a = b & 0xff;` keeps all the bits.
        let has_bits = bounds.least >= 0 && bounds.most < 1i128 << (number.size * 8);
        if from.value.is_some() || bounds.is_in(all) || has_bits && number.size < own.size {
            return;
        }
        // It is already said in another way.
        if number.size > own.size && from.is_overflowing.is_some() {
            return;
        }
        if number.size < own.size {
            // `text[0] = size >> 8;` writes its bytes one after the other.
            let is_place = matches!(how, How::Assigned(name) if name.contains(['[', '*']));
            let is_part = is_place && number.size == 1 || matches!(from.sign, ">>" | "&" | "^");
            let is_size = own.word == Word::Pointer && own.is_unsigned && own.size == 8;
            let is_open =
                is_size && number.size <= 2 && !is_part && !self.is_all_sizeof(&from.span);
            if is_open && !self.was_asked(from, Asked::Size) {
                report(DiagnosticKind::SizeLost, "a large size is cut");
            } else {
                report(DiagnosticKind::LossyConversion, "it can lose a part of it");
            }
        } else if bounds.least < all.least {
            report(
                DiagnosticKind::SignConversion,
                "a value under 0 becomes a very large one",
            );
        } else {
            report(
                DiagnosticKind::SignConversion,
                "a very large value becomes less than 0",
            );
        }
    }

    /// `5 * sizeof(foo_t)`: it is small, and the same each time.
    fn is_all_sizeof(&self, span: &Range<usize>) -> bool {
        let pieces = self.pieces(span);
        let mut at = 0;
        let mut has_sizeof = false;
        while let Some(piece) = pieces.get(at) {
            if piece.is("sizeof") {
                has_sizeof = true;
                let mut depth = 0;
                at += 1;
                while let Some(piece) = pieces.get(at) {
                    depth += i32::from(piece.is("(")) - i32::from(piece.is(")"));
                    if depth == 0 {
                        break;
                    }
                    at += 1;
                }
            } else if piece.kind == TokenKind::Word {
                return false;
            }
            at += 1;
        }
        has_sizeof
    }

    /// `a->bits = 5;`, when there are only 2 of them.
    pub fn in_bits(&self, from: &Operand, (kind, count): &(Type, u64)) {
        let Some(value) = from.value.filter(|_| (1..64).contains(count)) else {
            return;
        };
        let is_unsigned = match self.class(kind) {
            Some(Class::Number(number)) if number.word != Word::Bool => number.is_unsigned,
            _ => return,
        };
        // `-1` sets all of them, and `1` is there in many signed ones.
        let least = -(1i128 << (count - 1));
        let most = (1i128 << count) - 1;
        if !(least..=most).contains(&value) && self.is_written_here(from) {
            let most = if is_unsigned { most } else { most >> 1 };
            let end = if *count == 1 { "" } else { "s" };
            let message =
                format!("{value} is too large for {count} bit{end}: the largest value is {most}");
            self.report(&from.span, DiagnosticKind::LostValue, message);
        }
    }

    /// What a cast hides.
    pub fn casted(&self, class: Option<&Class>, from: &Operand, has_plain_type: bool) {
        let Some((class, own)) = class.zip(self.class_of(from)) else {
            return;
        };
        if let Class::Number(number) = class
            && !number.is_float
        {
            self.too_late(from, number.size);
        }
        if !self.is_written_here(from) || from.value.is_some() {
            return;
        }
        let Class::Pointer(own) = own else { return };
        match class {
            Class::Number(number)
                if !number.is_float
                    // A `typedef` can be a pointer on the computer that needs this code.
                    && has_plain_type
                    && number.word != Word::Bool
                    && number.size < self.walk.types.measurer.target.pointer()
                    // `(int)&((foo_t *)0)->a` is the place of a field.
                    && !self.pieces(&from.span).iter().any(|one| one.is("0"))
                    && self.has_one_type(from) =>
            {
                let message = format!(
                    "a pointer has {} bytes, and only {} are kept",
                    self.walk.types.measurer.target.pointer(),
                    number.size
                );
                self.report(&from.span, DiagnosticKind::CutPointer, message);
            }
            Class::Pointer(wanted) => {
                let (Ok(own), Ok(wanted)) = (own.inside(), wanted.clone().inside()) else {
                    return;
                };
                let is_function = |one: &Type| one.derived.first() == Some(&Derived::Function);
                if is_function(&own) || is_function(&wanted) {
                    return;
                }
                if own.is_const() && !wanted.is_const() {
                    let message = "this is `const`, and the cast removes it".to_owned();
                    self.report(&from.span, DiagnosticKind::ConstCast, message);
                }
                if let (Some(Class::Number(one)), Some(Class::Number(other))) =
                    (self.class(&own), self.class(&wanted))
                    && one.align < other.align
                {
                    let message = format!(
                        "this can start anywhere, and {} only at a multiple of {}",
                        with_article(&shown(&wanted.without_const())),
                        other.align
                    );
                    self.report(&from.span, DiagnosticKind::CastAlign, message);
                }
            }
            _ => {}
        }
    }

    /// `char *` for `unsigned char *`.
    pub fn sign_of_pointers(&self, from: &Operand, own: &Type, wanted: &Type, how: &How) {
        let both = self.class(own).zip(self.class(wanted));
        if let Some((Class::Number(one), Class::Number(other))) = both
            && one.size == other.size
            && one.is_unsigned != other.is_unsigned
            && self.is_written_here(from)
        {
            let name = with_article(&format!("{} *", shown(&wanted.clone().without_const())));
            let message = format!(
                "this is {}, and {} {name}: only the sign isn't the same",
                self.name_of(from),
                how.wants()
            );
            self.report(&from.span, DiagnosticKind::PointerSign, message);
        }
    }

    /// `abs(a)`, when `a` has no sign.
    pub fn absolute(&self, name: &str, given: &[Operand]) {
        let [one] = given else { return };
        let is_abs = matches!(
            name,
            "abs" | "labs" | "llabs" | "imaxabs" | "fabs" | "fabsf"
        );
        if is_abs
            && matches!(self.class_of(one), Some(Class::Number(number)) if number.is_unsigned)
            && self.is_written_here(one)
            && self.has_one_type(one)
        {
            let message = format!("`{name}` does nothing here: this is never less than 0");
            self.report(&one.span, DiagnosticKind::UselessAbs, message);
        }
    }

    /// Two things that are not of the same kind, in a test.
    pub fn compared_kinds(&self, place: usize, left: &Operand, right: &Operand) {
        if !self.is_written(place) || !self.is_written_here(left) || !self.is_written_here(right) {
            return;
        }
        let span = left.span.start..right.span.end;
        let (Some(one), Some(other)) = (self.class_of(left), self.class_of(right)) else {
            return;
        };
        if self.are_other_enums(left, right) {
            let message = "these are not of the same `enum`".to_owned();
            return self.report(&span, DiagnosticKind::MixedEnums, message);
        }
        if !self.is_sure(left) || !self.is_sure(right) {
            return;
        }
        let message = match (one, other) {
            (Class::Pointer(_), Class::Number(number))
            | (Class::Number(number), Class::Pointer(_)) => {
                let is_nothing = left.value == Some(0) || right.value == Some(0);
                if is_nothing || number.is_float {
                    return;
                }
                "this compares a pointer with a number".to_owned()
            }
            (Class::Pointer(one), Class::Pointer(other)) => {
                let (Ok(one), Ok(other)) = (one.inside(), other.inside()) else {
                    return;
                };
                let is_free = |one: &Type| {
                    one.derived.is_empty() && matches!(one.base, Base::Void)
                        || one.derived.contains(&Derived::Function)
                };
                if is_free(&one) || is_free(&other) || !self.is_other(&one, &other) {
                    return;
                }
                format!(
                    "this compares {} with {}",
                    self.name_of(left),
                    self.name_of(right)
                )
            }
            _ => return,
        };
        self.report(&span, DiagnosticKind::PointerCompared, message);
    }

    /// A value of another `enum` than the one that it goes in.
    pub fn enum_in(&self, from: &Operand, to: &Type, how: &How) {
        if self.is_written_here(from) && self.are_other_enums(from, &Operand::of(to)) {
            let name = with_article(&shown(&to.clone().without_const()));
            let message = format!("this is from another `enum`, and {} {name}", how.wants());
            self.report(&from.span, DiagnosticKind::MixedEnums, message);
        }
    }

    fn are_other_enums(&self, one: &Operand, other: &Operand) -> bool {
        let of = |one: &Operand| self.enum_of(one.kind.as_ref()?);
        // Two headers can have a copy of the same one: what counts is whether the name of the value is there.
        let is_out = |place: &EnumPlace, member: Option<(Spot, usize)>| {
            let found = member.and_then(|(file, at)| {
                let text = self.walk.types.known.text(file)?;
                let name = text.get(word_around(&text, at)?)?.to_vec();
                Some(!self.names_in(place)?.contains(&name))
            });
            found == Some(true)
        };
        match (of(one), of(other)) {
            (Some(one), Some(other)) => {
                let is_same =
                    one.0 == other.0 && one.1.start < other.1.end && other.1.start < one.1.end;
                let names = self.names_in(&one).zip(self.names_in(&other));
                !is_same && names.is_some_and(|(one, other)| one.is_disjoint(&other))
            }
            (Some(place), None) => is_out(&place, other.member),
            (None, Some(place)) => is_out(&place, one.member),
            _ => false,
        }
    }

    /// All the words between the braces of an `enum`.
    fn names_in(&self, (file, range): &EnumPlace) -> Option<HashSet<Vec<u8>>> {
        let text = self.walk.types.known.text(*file)?;
        let inside = text.get(range.clone())?;
        let words = inside.split(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_');
        let words = words.filter(|word| word.first().is_some_and(|first| !first.is_ascii_digit()));
        Some(words.map(<[u8]>::to_vec).collect())
    }

    /// Where the values of an `enum` are. `None` when it has several definitions, or when a macro makes it.
    fn enum_of(&self, kind: &Type) -> Option<EnumPlace> {
        let kind = self.walk.plain(kind)?;
        if !kind.derived.is_empty() {
            return None;
        }
        let name = match &kind.base {
            Base::Tag(UseKind::Enum, name) => name,
            Base::Body(body) if body.kind == UseKind::Enum => {
                if body.code.iter().any(|piece| piece.at.is_none()) {
                    return None;
                }
                let first = body.code.first()?.at?;
                let last = body.code.last()?;
                return Some((kind.file, first..last.at? + last.text.len()));
            }
            _ => return None,
        };
        let types = self.walk.types;
        let found = types.measurer.find(kind.file, name, UseKind::Enum).ok()?;
        let [(file, place)] = found[..] else {
            return None;
        };
        let declared = types.known.project_of(file).declared(place);
        let text = types.known.text(file)?;
        let range = declared.range();
        let bytes = text.get(range.clone())?;
        // Only what is between its braces, as above.
        let open = bytes.iter().position(|byte| *byte == b'{')? + 1;
        let close = bytes.iter().rposition(|byte| *byte == b'}')?;
        Some((file, range.start + open..range.start + close))
    }
}
