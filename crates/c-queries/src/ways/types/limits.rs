//! The values that can't work: after the end of an array, a division by zero, a shift that is too long.

use std::ops::Range;

use super::bounds::Asked;
use super::value::{Class, Expression, Operand};
use crate::error::DiagnosticKind;
use crate::measure::{Derived, Number};

impl Expression<'_, '_, '_, '_> {
    pub fn divided(&self, place: usize, left: &Operand, right: &Operand) {
        let is_whole = |one: &Operand| {
            matches!(self.class_of(one), Some(Class::Number(number)) if !number.is_float)
                || matches!(self.class_of(one), Some(Class::Enum))
        };
        if right.value == Some(0) && self.is_written(place) && is_whole(left) && is_whole(right) {
            let message = "this divides by zero".to_owned();
            self.report(&right.span, DiagnosticKind::DividedByZero, message);
        }
    }

    pub fn shifted(&self, place: usize, number: Number, by: &Operand) {
        let bits = number.size * 8;
        let Some(value) = by.value.filter(|_| self.is_written(place)) else {
            return;
        };
        let message = if value < 0 {
            "this shifts by less than 0 bits".to_owned()
        } else if value >= i128::from(bits) {
            format!("this shifts by {value} bits, and the value only has {bits}")
        } else {
            return;
        };
        self.report(&by.span, DiagnosticKind::LongShift, message);
    }

    /// Gives the number of its report when the index is just after the end.
    pub fn indexed(
        &self,
        array: &Operand,
        index: &Operand,
        inside: &Range<usize>,
    ) -> Option<usize> {
        let kind = self.walk.plain(array.kind.as_ref()?)?;
        let Some(&Derived::Array(Some(count))) = kind.derived.first() else {
            return None;
        };
        let value = index.value.filter(|_| self.is_written(inside.start - 1))?;
        let count = i128::from(count);
        // `a[1]` at the end of a structure can have more than one.
        if count <= 1 || (0..count).contains(&value) {
            return None;
        }
        let number = self.walk.reports.borrow().len();
        let message = if value < 0 {
            "this is before the start of the array".to_owned()
        } else {
            format!(
                "the array has {count} elements: the last one is {}",
                count - 1
            )
        };
        self.report(inside, DiagnosticKind::OutOfArray, message);
        let is_said = self.walk.reports.borrow().len() > number;
        (value == count && is_said).then_some(number)
    }

    /// A number without a sign, with one that can be less than zero.
    pub fn compared(
        &self,
        place: usize,
        left: (&Operand, Number, bool),
        right: (&Operand, Number, bool),
    ) {
        let (signed, unsigned) = match (left.1.is_unsigned, right.1.is_unsigned) {
            (false, true) => (left, right),
            (true, false) => (right, left),
            _ => return,
        };
        // In a larger one, all the values stay the same.
        let is_positive = self.bounds(signed.0).is_some_and(|own| own.least >= 0);
        if signed.2
            || is_positive
            || signed.1.size > unsigned.1.size
            || signed.0.is_cast
            || unsigned.0.is_cast
            // `a == -1`, when `a` has no sign, is the usual way to ask for the largest number.
            || signed.0.value == Some(-1)
            || !self.is_written(place)
            || self.was_asked(signed.0, Asked::Sign)
        {
            return;
        }
        let what = |one: &Operand| match &*self.shown(&one.span) {
            "" => "one side".to_owned(),
            text => format!("`{text}`"),
        };
        let message = format!(
            "{} can be less than 0, and {} can't: a value under 0 becomes a very large one",
            what(signed.0),
            what(unsigned.0)
        );
        let span = left.0.span.start..right.0.span.end;
        self.report(&span, DiagnosticKind::SignCompared, message);
    }
}
