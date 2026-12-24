//! What a macro becomes: a value, a type, or something that changes how the code around it is
//! read.

use super::text::Item;
use crate::code;
use crate::mark::Mark;
use crate::token::TokenKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    Nothing,
    /// A value, or a statement without its semicolon: it can be read like a call.
    Value,
    /// `typeof(a)`, `struct a *`
    Type,
    /// `__attribute__((a))`
    Attribute,
    /// A loop, a declaration, a part of a name...: the code can't be read without replacing it.
    Syntax,
}

/// A token, or everything between two brackets.
#[derive(Clone, Copy, Debug)]
enum Unit<'i> {
    Word(&'i [u8]),
    /// A number or a character.
    Literal,
    String,
    Symbol(&'i [u8]),
    Group(Group),
}

#[derive(Clone, Copy, Debug)]
struct Group {
    shape: code::Shape,
    is_empty: bool,
    has_semicolon: bool,
}

/// They are followed by parentheses, and are not a value.
pub(super) const STATEMENTS: &[&str] =
    &["asm", "__asm__", "__asm", "_Static_assert", "static_assert"];

pub(super) fn is_in(text: &[u8], words: &[&str]) -> bool {
    words.iter().any(|word| word.as_bytes() == text)
}

pub(super) fn shape(items: &[Item]) -> Shape {
    if let [Item::Piece(piece)] = items
        && piece.is_word()
        && piece.is_original()
    {
        // `#define SAME(a) a`: it can be anything.
        return Shape::Syntax;
    }
    let Some(units) = units(items) else {
        return Shape::Syntax;
    };
    // `#define ALIGNED(a) a __attribute__((aligned(4)))`: also anything.
    if let [Unit::Word(word)] = without_attributes(&units)[..]
        && items.iter().any(|item| {
            matches!(item, Item::Piece(piece) if piece.is_original() && *piece.text == *word)
        })
    {
        return Shape::Syntax;
    }
    // `__attribute__((aligned(4))) name` is a type, and not a value, even if `name` is not known.
    let has_attribute = units.iter().any(is_attribute);
    let mut units = without_attributes(&units);
    // `f(a);` is still like a call, even with a semicolon after it.
    if units.len() > 2 && matches!(units.last(), Some(Unit::Symbol(b";"))) {
        units.pop();
    }
    match &units[..] {
        [] if items.is_empty() => return Shape::Nothing,
        [] => return Shape::Attribute,
        // `do { } while (0)`
        [
            Unit::Word(b"do"),
            Unit::Group(_),
            Unit::Word(b"while"),
            Unit::Group(_),
        ] => {
            return Shape::Value;
        }
        [Unit::Group(group)] => {
            let is_value = match group.shape {
                code::Shape::Round => true,
                // `{ 1, 2 }`, but not a block.
                code::Shape::Curly => !group.is_empty && !group.has_semicolon,
                code::Shape::Square => false,
            };
            return if is_value {
                Shape::Value
            } else {
                Shape::Syntax
            };
        }
        [Unit::Word(word), rest @ ..] if is_in(word, STATEMENTS) => {
            let is_statement = matches!(rest.last(), Some(Unit::Group(_)))
                && rest[..rest.len() - 1]
                    .iter()
                    .all(|unit| matches!(unit, Unit::Word(_)));
            return if is_statement {
                Shape::Value
            } else {
                Shape::Syntax
            };
        }
        _ => {}
    }
    let is_attributed_name = has_attribute && matches!(units[..], [Unit::Word(_)]);
    if is_type(&units) || is_attributed_name {
        Shape::Type
    } else if !has_attribute && (is_expression(&units) || is_text(&units)) {
        Shape::Value
    } else {
        Shape::Syntax
    }
}

/// `None` when a bracket is open or closed alone.
fn units<'i>(items: &'i [Item]) -> Option<Vec<Unit<'i>>> {
    let mut units = Vec::new();
    let mut open: Vec<Group> = Vec::new();
    for item in items {
        let unit = match item {
            Item::Piece(piece) => {
                if let Mark::Open(shape) = piece.mark {
                    open.push(Group {
                        shape,
                        is_empty: true,
                        has_semicolon: false,
                    });
                    continue;
                }
                if let Mark::Close(shape) = piece.mark {
                    let group = open.pop().filter(|group| group.shape == shape)?;
                    Some(Unit::Group(group))
                } else {
                    Some(match piece.kind {
                        TokenKind::Word => Unit::Word(&piece.text),
                        TokenKind::Symbol => Unit::Symbol(&piece.text),
                        TokenKind::String => Unit::String,
                        _ => Unit::Literal,
                    })
                }
            }
            Item::Choice(_, sides) => {
                let mut merged = None;
                for side in sides {
                    let shape = shape(side);
                    // Inside brackets, only the brackets matter.
                    if shape == Shape::Syntax && (open.is_empty() || self::units(side).is_none()) {
                        return None;
                    }
                    merged = merged.or(match shape {
                        Shape::Nothing | Shape::Attribute => None,
                        Shape::Type => Some(Unit::Word(b"int")),
                        _ => Some(Unit::Literal),
                    });
                }
                merged
            }
        };
        let Some(unit) = unit else {
            continue;
        };
        let Some(group) = open.last_mut() else {
            units.push(unit);
            continue;
        };
        group.is_empty = false;
        group.has_semicolon |= matches!(unit, Unit::Symbol(b";"));
    }
    open.is_empty().then_some(units)
}

fn is_attribute(unit: &Unit) -> bool {
    matches!(unit, Unit::Word(word) if Mark::of_word(word).is_attribute()
        && !is_in(word, &["asm", "__asm__", "__asm"]))
}

fn without_attributes<'i>(units: &[Unit<'i>]) -> Vec<Unit<'i>> {
    let mut kept = Vec::with_capacity(units.len());
    let mut units = units.iter().copied().peekable();
    while let Some(unit) = units.next() {
        match unit {
            Unit::Word(word) if Mark::of_word(word) == Mark::LoneAttribute => {}
            _ if is_attribute(&unit) => {
                units.next_if(|next| matches!(next, Unit::Group(_)));
            }
            _ => kept.push(unit),
        }
    }
    kept
}

/// `const struct a *`, `unsigned long`, `typeof(a)`
fn is_type(units: &[Unit]) -> bool {
    let mut has_type = false;
    let mut units = units.iter().peekable();
    while let Some(unit) = units.next() {
        match unit {
            Unit::Word(word) if Mark::of_word(word) == Mark::Qualifier => {}
            Unit::Word(word) if Mark::of_word(word) == Mark::Type => has_type = true,
            Unit::Word(word) if Mark::of_word(word) == Mark::TypeOf => {
                if !matches!(units.next(), Some(Unit::Group(_))) {
                    return false;
                }
                has_type = true;
            }
            Unit::Word(word) if Mark::of_word(word) == Mark::Tag => {
                if !matches!(units.next(), Some(Unit::Word(_))) {
                    return false;
                }
                has_type = true;
            }
            Unit::Symbol(b"*") if has_type => {}
            _ => return false,
        }
    }
    has_type
}

fn is_expression(units: &[Unit]) -> bool {
    let mut before: Option<&Unit> = None;
    // Whether the last unit ends a value.
    let mut has_value = false;
    for (at, unit) in units.iter().enumerate() {
        has_value = match unit {
            Unit::Word(word) if Mark::of_word(word).is_type_or_statement() => return false,
            Unit::Word(b"sizeof") if !has_value => false,
            Unit::Word(_) | Unit::Literal | Unit::String if !has_value => true,
            // `(foo_t)a`
            Unit::Word(_) | Unit::Literal | Unit::String
                if is_round(before) && !is_call(units, at) =>
            {
                true
            }
            Unit::Group(group) => match group.shape {
                code::Shape::Curly if is_round(before) => true,
                code::Shape::Curly => return false,
                code::Shape::Square if !has_value => return false,
                _ => true,
            },
            Unit::Symbol(symbol) => match *symbol {
                // An assignment can also be the value of an enum, or the one of a field.
                b";" | b"," | b"=" => return false,
                b"++" | b"--" => has_value,
                b"!" | b"~" if !has_value => false,
                b"*" | b"&" | b"-" | b"+" | b"&&" => false,
                // `a ?: b`
                b":" if matches!(before, Some(Unit::Symbol(b"?"))) => false,
                // `(foo_t)!a`
                b"!" | b"~" if is_round(before) => false,
                _ if has_value => false,
                _ => return false,
            },
            _ => return false,
        };
        before = Some(unit);
    }
    has_value
}

/// `"a" NAME(b) "c"`, maybe with the values to print after it: `"%d" a, b`.
fn is_text(units: &[Unit]) -> bool {
    let mut parts = units.split(|unit| matches!(unit, Unit::Symbol(b",")));
    let is_first_text = parts.next().is_some_and(|first| {
        first.iter().any(|unit| matches!(unit, Unit::String))
            && first.iter().all(|unit| match unit {
                Unit::Word(word) => !Mark::of_word(word).is_type_or_statement(),
                Unit::String => true,
                Unit::Group(group) => group.shape == code::Shape::Round,
                _ => false,
            })
    });
    is_first_text && parts.all(is_expression)
}

fn is_round(unit: Option<&Unit>) -> bool {
    matches!(unit, Some(Unit::Group(group)) if group.shape == code::Shape::Round)
}

/// Whether the parentheses before a unit are the arguments of a call: `NAME(a) b`.
fn is_call(units: &[Unit], at: usize) -> bool {
    at >= 2 && matches!(units[at - 2], Unit::Word(word) if !is_in(word, &["sizeof"]))
}
