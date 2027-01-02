//! Between which numbers a value always is: `a & 0xff` is never more than 255. And what was tested before.

use std::ops::Range;

use c_parser::TokenKind;

use super::value::{Class, Expression, Operand};
use crate::measure::{Number, Word};

/// The smallest value, and the largest one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub least: i128,
    pub most: i128,
}

impl Bounds {
    pub const TRUTH: Self = Self::new(0, 1);

    pub const fn new(least: i128, most: i128) -> Self {
        Self { least, most }
    }

    /// All the values of a whole number. `None` when it is too large for us.
    pub fn of(number: Number) -> Option<Self> {
        let bits = number.size * 8;
        if number.is_float || bits > 64 {
            return None;
        }
        Some(match (number.word, number.is_unsigned) {
            (Word::Bool, _) => Self::TRUTH,
            (_, true) => Self::new(0, (1 << bits) - 1),
            _ => Self::new(-(1 << (bits - 1)), (1 << (bits - 1)) - 1),
        })
    }

    pub fn is_in(self, other: Self) -> bool {
        self.least >= other.least && self.most <= other.most
    }

    /// Both of them, for a value that can be one or the other.
    pub fn joined(self, other: Self) -> Self {
        Self::new(self.least.min(other.least), self.most.max(other.most))
    }

    /// The bounds of a calculation, before they are cut for its type. `None` when nothing is known.
    pub fn calculated(self, sign: &str, other: Self) -> Option<Self> {
        let corners = |of: fn(i128, i128) -> Option<i128>| {
            let pairs = [
                (self.least, other.least),
                (self.least, other.most),
                (self.most, other.least),
                (self.most, other.most),
            ];
            let mut all = pairs.into_iter().map(|(one, other)| of(one, other));
            let first = all.next()??;
            all.try_fold(Self::new(first, first), |found, one| {
                let one = one?;
                Some(found.joined(Self::new(one, one)))
            })
        };
        let is_positive = self.least >= 0 && other.least >= 0;
        // All the numbers with as many bits.
        let filled = |most: i128| (1i128 << (128 - most.leading_zeros())) - 1;
        match sign {
            "+" => corners(i128::checked_add),
            "-" => corners(i128::checked_sub),
            "*" => corners(i128::checked_mul),
            "/" if other.least > 0 => corners(i128::checked_div),
            "%" if other.least > 0 => {
                let most = other.most - 1;
                let least = if self.least >= 0 { 0 } else { -most };
                Some(Self::new(
                    least.max(self.least.min(0)),
                    most.min(self.most.max(0)),
                ))
            }
            "&" if is_positive => Some(Self::new(0, self.most.min(other.most))),
            "&" if self.least >= 0 => Some(Self::new(0, self.most)),
            "&" if other.least >= 0 => Some(Self::new(0, other.most)),
            "|" | "^" if is_positive => Some(Self::new(0, filled(self.most.max(other.most)))),
            ">>" if self.least >= 0 && (0..64).contains(&other.least) => {
                Some(Self::new(0, self.most >> other.least))
            }
            "<<" if self.least >= 0 && other.least >= 0 && other.most < 64 => {
                Some(Self::new(0, self.most.checked_mul(1 << other.most)?))
            }
            _ => None,
        }
    }
}

/// What the code asked about a value before it is used.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// `a < 0`, `a == -1`...
    Sign,
    /// Any comparison, or `min(a, b)`.
    Size,
}

impl Expression<'_, '_, '_, '_> {
    /// Between which values an operand is. `None` when it isn't a whole number.
    pub fn bounds(&self, operand: &Operand) -> Option<Bounds> {
        if let Some(value) = operand.value {
            return Some(Bounds::new(value, value));
        }
        let all = match self.class_of(operand)? {
            Class::Number(number) => Bounds::of(number)?,
            _ => return None,
        };
        let found = operand.bounds.filter(|own| own.is_in(all)).unwrap_or(all);
        let is_positive = operand.is_positive && found.least < 0;
        Some(if is_positive {
            Bounds::new(0, found.most.max(0))
        } else {
            found
        })
    }

    /// Whether the function asked something about this value before using it here. Only for what has a name: `a`, or `a->b`.
    pub fn was_asked(&self, operand: &Operand, asked: Asked) -> bool {
        let Some(place) = self.place(&operand.span) else {
            return false;
        };
        let words = self.walk.function.words;
        let name: Vec<&[u8]> = self
            .pieces(&operand.span)
            .iter()
            .map(|piece| piece.text.as_bytes())
            .collect();
        // Some parentheses around it change nothing.
        let mut name = &name[..];
        while let [b"(", inside @ .., b")"] = name {
            name = inside;
        }
        let Some(first) = name.first() else {
            return false;
        };
        let last = words.index_from(place.start);
        (0..last).any(|at| {
            words.raw(at) == *first
                && !words.is(at.wrapping_sub(1), &[".", "->"])
                && (0..name.len()).all(|far| words.raw(at + far) == name[far])
                && !words.is(at + name.len(), &[".", "->", "[", "("])
                && self.is_question(at..at + name.len(), asked)
        })
    }

    /// Whether the words around a name compare it.
    fn is_question(&self, name: Range<usize>, asked: Asked) -> bool {
        const ORDER: [&str; 4] = ["<", ">", "<=", ">="];
        let words = self.walk.function.words;
        let (before, after) = (name.start.wrapping_sub(1), name.end);
        let is_number = |at: usize| words.kind(at) == Some(TokenKind::Number);
        // `0`, `1` and `-1` are about the sign.
        let is_small =
            |at: usize| words.is(at, &["0", "1"]) || words.is(at, &["-"]) && is_number(at + 1);
        match asked {
            Asked::Sign => {
                words.is(after, &ORDER) && is_small(after + 1)
                    || words.is(before, &ORDER) && is_small(before.wrapping_sub(1))
                    || words.is(after, &["==", "!="]) && words.is(after + 1, &["-"])
            }
            Asked::Size => {
                let is_ordered = words.is(after, &ORDER) && !words.is(after + 1, &["0"])
                    || words.is(before, &ORDER) && !words.is(before.wrapping_sub(1), &["0"]);
                is_ordered || self.is_limited(name.start)
            }
        }
    }

    /// `min(a, 10)`, `assert(a)`, `check_size(a)`
    fn is_limited(&self, at: usize) -> bool {
        const WORDS: [&str; 9] = [
            "min", "max", "clamp", "limit", "check", "assert", "valid", "overflow", "bound",
        ];
        let words = self.walk.function.words;
        let mut depth = 0;
        for before in (at.saturating_sub(40)..at).rev() {
            if words.is(before, &[")"]) {
                depth += 1;
            } else if words.is(before, &["("]) {
                if depth == 0 {
                    let name = words.string(before.wrapping_sub(1)).to_ascii_lowercase();
                    return WORDS.iter().any(|word| name.contains(word));
                }
                depth -= 1;
            } else if words.is(before, &[";", "{", "}"]) {
                return false;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculations() {
        let (byte, all) = (Bounds::new(0, 255), Bounds::new(-100, 100));
        for (one, sign, other, expected) in [
            (byte, "+", byte, Some((0, 510))),
            (byte, "-", byte, Some((-255, 255))),
            (all, "*", all, Some((-10_000, 10_000))),
            (all, "&", Bounds::new(15, 15), Some((0, 15))),
            (all, "%", Bounds::new(10, 10), Some((-9, 9))),
            (byte, "%", Bounds::new(10, 10), Some((0, 9))),
            (byte, "|", Bounds::new(256, 256), Some((0, 511))),
            (byte, ">>", Bounds::new(4, 4), Some((0, 15))),
            (byte, "<<", Bounds::new(0, 4), Some((0, 4080))),
            (all, "/", Bounds::new(2, 2), Some((-50, 50))),
            (all, "|", all, None),
            (all, "/", all, None),
        ] {
            let found = one.calculated(sign, other);
            let expected = expected.map(|(least, most)| Bounds::new(least, most));
            assert_eq!(found, expected, "{one:?} {sign} {other:?}");
        }
        // Each pair of small numbers is between the bounds.
        for sign in ["+", "-", "*", "/", "%", "&", "|", "^", ">>", "<<"] {
            for (a, b, c, d) in [(-3, 5, 1, 4), (0, 6, 0, 3), (2, 9, 3, 7), (-4, -1, 2, 5)] {
                let Some(found) = Bounds::new(a, b).calculated(sign, Bounds::new(c, d)) else {
                    continue;
                };
                for (one, other) in (a..=b).flat_map(|one| (c..=d).map(move |other| (one, other))) {
                    let value = match sign {
                        "+" => one + other,
                        "-" => one - other,
                        "*" => one * other,
                        "/" => one / other,
                        "%" => one % other,
                        "&" => one & other,
                        "|" => one | other,
                        "^" => one ^ other,
                        ">>" => one >> other,
                        _ => one << other,
                    };
                    let is_in = (found.least..=found.most).contains(&value);
                    assert!(is_in, "{one} {sign} {other} = {value}, {found:?}");
                }
            }
        }
    }
}
