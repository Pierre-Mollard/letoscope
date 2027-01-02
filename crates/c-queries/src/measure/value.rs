//! The value of a constant expression, with the sizes and the types that it needs.

use c_linker::types::Spot;
use c_linker::{Kind, Place};
use c_parser::{TokenKind, UseKind};

use super::target::{INT, Number, Word};
use super::types::{Base, Derived, Reader, Type};
use super::{Answer, Measurer, Why};
use crate::expand::Piece;

/// What a part of an expression is.
#[derive(Clone, Debug)]
struct Operand {
    kind: Type,
    /// `None` when only its type is known: enough for `sizeof(a[0])`. For a place, it is its address.
    value: Option<i128>,
    /// It is a variable, or something in it.
    is_place: bool,
    variable: Option<(Spot, Place)>,
}

struct Evaluator<'m, 'k, 'p> {
    measurer: &'m Measurer<'k, 'p>,
    file: Spot,
    /// The values of the `enum` that is being read.
    known: &'m [(String, Answer<i128>)],
}

impl Measurer<'_, '_> {
    pub(crate) fn constant(&self, file: Spot, code: &[Piece]) -> Answer<i128> {
        self.with_known(file, &[], code)
    }

    pub(crate) fn with_known(
        &self,
        file: Spot,
        known: &[(String, Answer<i128>)],
        code: &[Piece],
    ) -> Answer<i128> {
        let evaluator = Evaluator {
            measurer: self,
            file,
            known,
        };
        let mut reader = Reader::new(code);
        let found = evaluator.whole(&mut reader)?;
        if !reader.is_end() {
            return Err(reader.why());
        }
        evaluator.number(&found)?.0.ok_or(Why::Unknown)
    }

    /// For `typeof(a)`.
    pub(crate) fn type_of(&self, file: Spot, code: &[Piece]) -> Answer<Type> {
        let evaluator = Evaluator {
            measurer: self,
            file,
            known: &[],
        };
        let mut reader = Reader::new(code);
        let found = evaluator.whole(&mut reader)?;
        if !reader.is_end() {
            return Err(reader.why());
        }
        Ok(found.kind)
    }

    /// The type and the value of a number, as it is written: `10UL`.
    pub(crate) fn literal(&self, file: Spot, text: &str) -> Answer<(Number, Option<i128>)> {
        let evaluator = Evaluator {
            measurer: self,
            file,
            known: &[],
        };
        let found = evaluator.literal(text)?;
        let Base::Number(number) = found.kind.base else {
            return Err(Why::Unknown);
        };
        let longs = text.bytes().filter(|byte| matches!(byte, b'l' | b'L'));
        let word = match (longs.count(), number.size) {
            _ if number.is_float => Word::Fixed,
            (0, 4) => Word::Int,
            (0 | 1, _) => Word::Long,
            _ => Word::LongLong,
        };
        Ok((number.written(word), found.value))
    }

    pub(crate) fn converted(&self, kind: Type, value: i128) -> Answer<i128> {
        let kind = self.plain(kind)?;
        match (&kind.base, &kind.derived[..]) {
            (Base::Number(number), []) if !number.is_float => Ok(wrapped(value, *number)),
            (Base::Tag(UseKind::Enum, _) | Base::Body(_), []) => Ok(value),
            _ => Err(Why::Unknown),
        }
    }
}

pub(crate) fn wrapped(value: i128, number: Number) -> i128 {
    let bits = number.size * 8;
    if bits >= 128 {
        return value;
    }
    let value = value & ((1 << bits) - 1);
    if !number.is_unsigned && value >> (bits - 1) == 1 {
        value - (1 << bits)
    } else {
        value
    }
}

/// How many bytes a text takes, with its end. `None` for the wide ones.
pub(crate) fn text_size(piece: &Piece) -> Option<u64> {
    if piece.kind != TokenKind::String {
        return None;
    }
    let inside = piece.text.strip_prefix('"')?.strip_suffix('"')?;
    let mut count = 1;
    let mut letters = inside.bytes().peekable();
    while let Some(letter) = letters.next() {
        count += 1;
        if letter != b'\\' {
            continue;
        }
        match letters.next()? {
            b'x' => while letters.next_if(u8::is_ascii_hexdigit).is_some() {},
            b'0'..=b'7' => {
                for _ in 0..2 {
                    letters.next_if(|letter| (b'0'..=b'7').contains(letter));
                }
            }
            b'u' | b'U' | b'N' => return None,
            _ => {}
        }
    }
    Some(count)
}

pub(crate) fn letter(text: &str) -> Option<i128> {
    let inside = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut letters = inside.chars();
    let first = letters.next()?;
    if first != '\\' {
        return (letters.next().is_none() && first.is_ascii()).then_some(first as i128);
    }
    let rest = letters.as_str();
    let value = match rest {
        "n" => 10,
        "t" => 9,
        "r" => 13,
        "a" => 7,
        "b" => 8,
        "f" => 12,
        "v" => 11,
        "e" => 27,
        "\\" | "'" | "\"" | "?" => i64::from(rest.as_bytes()[0]),
        _ => match rest.strip_prefix('x') {
            Some(rest) => i64::from_str_radix(rest, 16).ok()?,
            None => i64::from_str_radix(rest, 8).ok()?,
        },
    };
    // A `char` has a sign.
    Some(i128::from(value as u8 as i8))
}

pub(crate) fn strength(operator: &str) -> Option<u8> {
    Some(match operator {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        "<" | ">" | "<=" | ">=" => 7,
        "<<" | ">>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        _ => return None,
    })
}

impl Evaluator<'_, '_, '_> {
    fn of_number(&self, number: Number, value: Option<i128>) -> Operand {
        Operand {
            kind: Type::number(self.file, number),
            value: value.map(|value| wrapped(value, number)),
            is_place: false,
            variable: None,
        }
    }

    fn truth(&self, value: Option<bool>) -> Operand {
        self.of_number(INT, value.map(i128::from))
    }

    fn size_type(&self, value: u64) -> Operand {
        self.of_number(self.measurer.target.long(true), Some(i128::from(value)))
    }

    /// Its value, and its type once the short ones became an `int`.
    fn number(&self, operand: &Operand) -> Answer<(Option<i128>, Number)> {
        let kind = self.measurer.plain(operand.kind.clone())?;
        let number = match (&kind.base, &kind.derived[..]) {
            (Base::Number(number), []) => *number,
            (Base::Tag(UseKind::Enum, _), []) => INT,
            (Base::Body(_), []) if kind.has_body() => INT,
            _ => return Err(Why::Unknown),
        };
        if number.is_float {
            return Err(Why::Unknown);
        }
        let value = match (operand.is_place, operand.variable) {
            (false, _) => operand.value,
            (true, Some((file, place))) => self.measurer.first_value(file, place).ok(),
            (true, None) => None,
        };
        let number = if number.size < 4 { INT } else { number };
        Ok((value, number))
    }

    fn whole(&self, reader: &mut Reader) -> Answer<Operand> {
        self.measurer.step()?;
        let condition = self.operators(reader, 0)?;
        if !reader.take("?") {
            return Ok(condition);
        }
        let (condition, _) = self.number(&condition).unwrap_or((None, INT));
        // `a ?: b`
        if reader.text() == ":" {
            return Err(Why::Unknown);
        }
        let yes = self.whole(reader);
        // The side that isn't taken can be anything.
        if yes.is_err() {
            return Err(Why::Unknown);
        }
        reader.expect(":")?;
        let no = self.whole(reader);
        match condition {
            Some(0) => no,
            Some(_) => yes,
            None => {
                let (yes, no) = (yes?, no?);
                match yes.value == no.value {
                    true => Ok(yes),
                    false => Ok(Operand {
                        value: None,
                        is_place: false,
                        variable: None,
                        ..yes
                    }),
                }
            }
        }
    }

    fn operators(&self, reader: &mut Reader, least: u8) -> Answer<Operand> {
        let mut left = self.one(reader)?;
        while let Some(strength) =
            strength(reader.text()).filter(|strength| *strength >= least.max(1))
        {
            let operator = reader.text();
            reader.at += 1;
            let right = self.operators(reader, strength + 1)?;
            left = self.apply(operator, &left, &right)?;
        }
        Ok(left)
    }

    fn apply(&self, operator: &str, left: &Operand, right: &Operand) -> Answer<Operand> {
        let (one, one_kind) = self.number(left)?;
        let (other, other_kind) = self.number(right)?;
        if matches!(operator, "<<" | ">>") {
            let shift = other.and_then(|other| u32::try_from(other).ok());
            let shift = shift.filter(|shift| u64::from(*shift) < one_kind.size * 8);
            let value = one.zip(shift).map(|(one, shift)| match operator {
                "<<" => one << shift,
                _ => one >> shift,
            });
            return Ok(self.of_number(one_kind, value));
        }
        match operator {
            "&&" | "||" => {
                let is_or = operator == "||";
                let decides = |value: Option<i128>| value.map(|value| (value != 0) == is_or);
                return Ok(self.truth(match (decides(one), decides(other)) {
                    (Some(true), _) | (_, Some(true)) => Some(is_or),
                    (Some(false), Some(false)) => Some(!is_or),
                    _ => None,
                }));
            }
            _ => {}
        }
        // The two become the same type: the biggest, and without a sign when one of them has none.
        let size = one_kind.size.max(other_kind.size);
        let is_unsigned = [one_kind, other_kind]
            .iter()
            .any(|kind| kind.is_unsigned && kind.size == size);
        let common = self.measurer.target.integer(size, is_unsigned);
        let Some((one, other)) = one.zip(other) else {
            let is_test = strength(operator).is_some_and(|strength| (6..=7).contains(&strength));
            return Ok(self.of_number(if is_test { INT } else { common }, None));
        };
        let (one, other) = (wrapped(one, common), wrapped(other, common));
        let value = match operator {
            "|" => one | other,
            "^" => one ^ other,
            "&" => one & other,
            "+" => one + other,
            "-" => one - other,
            "*" => one.checked_mul(other).ok_or(Why::Unknown)?,
            "/" => one.checked_div(other).ok_or(Why::Unknown)?,
            "%" => one.checked_rem(other).ok_or(Why::Unknown)?,
            "==" => return Ok(self.truth(Some(one == other))),
            "!=" => return Ok(self.truth(Some(one != other))),
            "<" => return Ok(self.truth(Some(one < other))),
            ">" => return Ok(self.truth(Some(one > other))),
            "<=" => return Ok(self.truth(Some(one <= other))),
            ">=" => return Ok(self.truth(Some(one >= other))),
            _ => return Err(Why::Unknown),
        };
        Ok(self.of_number(common, Some(value)))
    }

    /// With what is before it: `-a`, `(int)a`, `sizeof a`.
    fn one(&self, reader: &mut Reader) -> Answer<Operand> {
        self.measurer.step()?;
        let measurer = self.measurer;
        let word = reader.text();
        match word {
            "+" | "-" | "~" => {
                reader.at += 1;
                let (value, number) = self.number(&self.one(reader)?)?;
                let value = value.map(|value| match word {
                    "-" => -value,
                    "~" => !value,
                    _ => value,
                });
                return Ok(self.of_number(number, value));
            }
            "!" => {
                reader.at += 1;
                let operand = self.one(reader)?;
                let value = match self.number(&operand) {
                    Ok((value, _)) => value,
                    Err(_) if !operand.is_place => operand.value,
                    Err(_) => None,
                };
                return Ok(self.truth(value.map(|value| value == 0)));
            }
            "&" => {
                reader.at += 1;
                let operand = self.one(reader)?;
                if !operand.is_place {
                    return Err(Why::Unknown);
                }
                return Ok(Operand {
                    kind: operand.kind.pointer(),
                    is_place: false,
                    variable: None,
                    ..operand
                });
            }
            "*" => {
                reader.at += 1;
                return self.target_of(self.one(reader)?);
            }
            "__extension__" => {
                reader.at += 1;
                return self.one(reader);
            }
            "sizeof" | "_Alignof" | "alignof" | "__alignof__" | "__alignof" => {
                reader.at += 1;
                let mut inside = *reader;
                let is_type = inside.take("(") && measurer.is_type(self.file, &inside);
                let kind = if is_type {
                    measurer.type_name(self.file, reader.inside()?)?
                } else {
                    self.one(reader)?.kind
                };
                let size = measurer.size(&kind)?;
                return Ok(self.size_type(if word == "sizeof" {
                    size.size
                } else {
                    size.align
                }));
            }
            "(" => {
                let mut inside = *reader;
                inside.at += 1;
                if measurer.is_type(self.file, &inside) {
                    let kind = measurer.type_name(self.file, reader.inside()?)?;
                    // `(struct a){ 1 }`
                    if reader.text() == "{" {
                        reader.inside()?;
                        let operand = Operand {
                            kind,
                            value: None,
                            is_place: true,
                            variable: None,
                        };
                        return self.rest(reader, operand);
                    }
                    return self.cast(kind, self.one(reader)?);
                }
            }
            _ => {}
        }
        let first = self.first(reader)?;
        self.rest(reader, first)
    }

    fn cast(&self, kind: Type, operand: Operand) -> Answer<Operand> {
        let kind = self.measurer.plain(kind)?;
        let value = if operand.is_place {
            self.number(&operand).ok().and_then(|(value, _)| value)
        } else {
            operand.value
        };
        let value = match (&kind.base, &kind.derived[..]) {
            // `(double)1` is only used for its size.
            (Base::Number(number), []) if number.is_float => None,
            (Base::Number(number), []) => value.map(|value| wrapped(value, *number)),
            (Base::Void, []) => None,
            _ => value,
        };
        Ok(Operand {
            kind,
            value,
            is_place: false,
            variable: None,
        })
    }

    /// What `*a` is.
    fn target_of(&self, operand: Operand) -> Answer<Operand> {
        let kind = self.measurer.plain(operand.kind)?;
        let is_array = matches!(kind.derived.first(), Some(Derived::Array(_)));
        Ok(Operand {
            kind: kind.inside()?,
            // An array starts at its own address, but what a variable points to is not known.
            value: operand.value.filter(|_| is_array || !operand.is_place),
            is_place: true,
            variable: None,
        })
    }

    fn field(&self, operand: Operand, name: &str) -> Answer<Operand> {
        let measurer = self.measurer;
        let structure = measurer.structure(operand.kind)?;
        let (kind, start) = measurer.field(&structure, name)?;
        let start = start.filter(|start| start % 8 == 0);
        Ok(Operand {
            kind,
            value: operand
                .value
                .zip(start)
                .map(|(value, start)| value + i128::from(start / 8)),
            is_place: true,
            variable: None,
        })
    }

    /// What comes after it: `a.b`, `a[1]`.
    fn rest(&self, reader: &mut Reader, mut operand: Operand) -> Answer<Operand> {
        loop {
            match reader.text() {
                mark @ ("." | "->") => {
                    reader.at += 1;
                    let name = reader.text();
                    reader.at += 1;
                    if mark == "->" {
                        operand = self.target_of(operand)?;
                    }
                    operand = self.field(operand, name)?;
                }
                "[" => {
                    let index = reader.inside()?;
                    let mut inside = Reader::new(index);
                    let index = self.whole(&mut inside)?;
                    let (index, _) = self.number(&index)?;
                    operand = self.target_of(operand)?;
                    let size = self.measurer.size(&operand.kind)?.size;
                    let place = operand.value.zip(index);
                    operand.value = place.map(|(value, index)| value + index * i128::from(size));
                }
                "(" | "++" | "--" => return Err(Why::Unknown),
                _ => return Ok(operand),
            }
        }
    }

    fn first(&self, reader: &mut Reader) -> Answer<Operand> {
        let measurer = self.measurer;
        let why = reader.why();
        let piece = reader.code.get(reader.at).ok_or(why)?;
        let word = &*piece.text;
        match piece.kind {
            TokenKind::Number => {
                reader.at += 1;
                return self.literal(word);
            }
            TokenKind::Character => {
                reader.at += 1;
                return Ok(self.of_number(INT, Some(letter(word).ok_or(Why::Unknown)?)));
            }
            TokenKind::String => {
                let mut size = 1;
                while let Some(piece) = reader
                    .code
                    .get(reader.at)
                    .filter(|piece| piece.kind == TokenKind::String)
                {
                    size += text_size(piece).ok_or(Why::Unknown)? - 1;
                    reader.at += 1;
                }
                let mut kind = Type::number(self.file, Number::new(1, false));
                kind.derived.push(Derived::Array(Some(size)));
                return Ok(Operand {
                    kind,
                    value: None,
                    is_place: true,
                    variable: None,
                });
            }
            TokenKind::Word => {}
            _ if word == "(" => {
                let inside = reader.inside()?;
                let mut inside = Reader::new(inside);
                let found = self.whole(&mut inside)?;
                return inside.is_end().then_some(found).ok_or(inside.why());
            }
            _ => return Err(why),
        }
        reader.at += 1;
        match word {
            "true" => return Ok(self.truth(Some(true))),
            "false" => return Ok(self.truth(Some(false))),
            "nullptr" | "NULL" => {
                let kind = Type {
                    file: self.file,
                    base: Base::Void,
                    derived: vec![Derived::Pointer],
                    align: None,
                    consts: 0,
                    takes: None,
                };
                return Ok(Operand {
                    kind,
                    value: Some(0),
                    is_place: false,
                    variable: None,
                });
            }
            "__builtin_offsetof" | "offsetof" => {
                let inside = reader.inside()?;
                let comma = inside
                    .iter()
                    .position(|piece| piece.text == ",")
                    .ok_or(Why::Unknown)?;
                let kind = measurer.type_name(self.file, &inside[..comma])?;
                let mut inside = Reader {
                    code: inside,
                    at: comma + 1,
                };
                let start = Operand {
                    kind,
                    value: Some(0),
                    is_place: true,
                    variable: None,
                };
                let name = inside.text();
                inside.at += 1;
                let found = self.field(start, name)?;
                let found = self.rest(&mut inside, found)?;
                let value = found.value.and_then(|value| u64::try_from(value).ok());
                return Ok(self.size_type(value.ok_or(Why::Unknown)?));
            }
            // Only to know an array from a pointer: `__must_be_array(a)` in Linux.
            "__builtin_types_compatible_p" => {
                let inside = reader.inside()?;
                let mut depth = 0;
                let comma = inside.iter().position(|piece| {
                    match &*piece.text {
                        "(" => depth += 1,
                        ")" => depth -= 1,
                        _ => {}
                    }
                    depth == 0 && piece.text == ","
                });
                let comma = comma.ok_or(Why::Unknown)?;
                let shape = |code: &[Piece]| -> Answer<_> {
                    let kind = measurer.plain(measurer.type_name(self.file, code)?)?;
                    Ok(kind.derived.first().map(std::mem::discriminant))
                };
                let is_same = shape(&inside[..comma])? == shape(&inside[comma + 1..])?;
                return (!is_same)
                    .then(|| self.truth(Some(false)))
                    .ok_or(Why::Unknown);
            }
            _ => {}
        }
        if let Some((_, value)) = self.known.iter().rev().find(|(name, _)| name == word) {
            return Ok(self.of_number(self.kind_for((*value)?), Some((*value)?)));
        }
        if let Some((_, kind)) = measurer.locals.iter().rev().find(|(name, _)| name == word) {
            return Ok(Operand {
                kind: kind.clone(),
                value: None,
                is_place: true,
                variable: None,
            });
        }
        let found = measurer.find(self.file, word, UseKind::Value)?;
        let kind_of =
            |(file, place): (Spot, Place)| measurer.known.project_of(file).declared(place).kind;
        let mut value: Option<i128> = None;
        for &(file, place) in found.iter().filter(|one| kind_of(**one) == Kind::EnumValue) {
            let own = measurer.enum_value(file, place)?;
            if value.is_some_and(|value| value != own) {
                return Err(Why::Build);
            }
            value = Some(own);
        }
        if let Some(value) = value {
            return Ok(self.of_number(self.kind_for(value), Some(value)));
        }
        match found[..] {
            [(file, place)] => Ok(Operand {
                kind: measurer.typed(file, place)?,
                value: None,
                is_place: true,
                variable: Some((file, place)),
            }),
            [] => {
                // `CONFIG_SIZE`
                let given = measurer.known.code.build;
                let given = given.and_then(|build| build.macros.get(word));
                self.literal(given.ok_or(Why::Unknown)?)
            }
            _ => Err(Why::Build),
        }
    }

    /// The type of a value of an `enum`.
    fn kind_for(&self, value: i128) -> Number {
        match i32::try_from(value) {
            Ok(_) => INT,
            Err(_) if u32::try_from(value).is_ok() => Number::new(4, true),
            Err(_) => self
                .measurer
                .target
                .integer(8, value > i128::from(i64::MAX)),
        }
    }

    fn literal(&self, text: &str) -> Answer<Operand> {
        let target = self.measurer.target;
        let text = text.replace('\'', "").to_ascii_lowercase();
        let is_hexadecimal = text.starts_with("0x");
        let digits = text.trim_end_matches(['u', 'l', 'z']);
        let end = &text[digits.len()..];
        let (digits, base) = match digits {
            _ if is_hexadecimal => (&digits[2..], 16),
            _ if digits.starts_with("0b") => (&digits[2..], 2),
            _ if digits.len() > 1 && digits.starts_with('0') => (&digits[1..], 8),
            _ => (digits, 10),
        };
        let Ok(value) = i128::from_str_radix(digits, base) else {
            let is_float = text.contains(['.', 'e', 'p']);
            let number = Number {
                is_float: true,
                ..Number::new(if text.ends_with('f') { 4 } else { 8 }, false)
            };
            return is_float
                .then(|| self.of_number(number, None))
                .ok_or(Why::Unknown);
        };
        let is_unsigned = end.contains('u');
        let least = match end.matches('l').count() {
            0 => 4,
            1 => target.pointer(),
            _ => 8,
        };
        // The first type where it fits.
        let fits = |number: &Number| wrapped(value, *number) == value;
        let mut found = [4, 8]
            .into_iter()
            .filter(|size| *size >= least)
            .flat_map(|size| [target.integer(size, false), target.integer(size, true)])
            .filter(|number| number.is_unsigned == is_unsigned || !is_unsigned && base != 10);
        let number = found.find(fits).ok_or(Why::Unknown)?;
        Ok(self.of_number(number, Some(value)))
    }
}
