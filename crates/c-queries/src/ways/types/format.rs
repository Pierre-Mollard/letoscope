//! The texts of `printf` and of `scanf`, with their arguments.

use std::ops::Range;

use super::convert::differ;
use super::names::{Called, Format};
use super::value::{Class, Expression, Operand};
use crate::error::DiagnosticKind;
use crate::measure::{Base, INT, Number, Word};

/// What a `%` wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wanted {
    /// `*`, or `%c`.
    Int,
    Number(Number),
    Float,
    LongFloat,
    Text,
    /// `%ls`
    WideText,
    Pointer,
}

/// `%-5ld`
#[derive(Clone, Debug, PartialEq, Eq)]
struct Directive {
    text: String,
    wanted: Wanted,
}

/// All that a text wants, in order. `None` when something isn't usual.
fn directives(text: &str, is_read: bool) -> Option<Vec<Directive>> {
    let mut found = Vec::new();
    let mut letters = text.char_indices().peekable();
    while let Some((start, one)) = letters.next() {
        if one == '\\' {
            letters.next();
            continue;
        }
        if one != '%' {
            continue;
        }
        let mut is_ignored = false;
        while let Some((_, one)) = letters.next_if(|(_, one)| "-+ #0'.123456789*".contains(*one)) {
            if one != '*' {
                continue;
            }
            if is_read {
                is_ignored = true;
                continue;
            }
            found.push(Directive {
                text: "*".into(),
                wanted: Wanted::Int,
            });
        }
        let mut length = String::new();
        while let Some((_, one)) = letters.next_if(|(_, one)| "hlLqjzt".contains(*one)) {
            length.push(one);
        }
        let (last, letter) = letters.next()?;
        let mut end = last + letter.len_utf8();
        let long = |word| Number::new(8, false).written(word);
        let number = match &*length {
            "" => INT,
            "hh" if is_read => Number::new(1, false),
            "h" if is_read => Number::new(2, false),
            "h" | "hh" => INT,
            "l" => long(Word::Long),
            "ll" | "q" | "L" => long(Word::LongLong),
            "j" => long(Word::Fixed),
            "z" | "t" => long(Word::Pointer),
            _ => return None,
        };
        let wanted = match letter {
            '%' if length.is_empty() => continue,
            // Nothing is given for it.
            'm' if !is_read && length.is_empty() => continue,
            'd' | 'i' | 'u' | 'x' | 'X' | 'o' => Wanted::Number(number),
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'a' | 'A' => match &*length {
                "" if !is_read => Wanted::Float,
                "l" if !is_read => Wanted::Float,
                "" => Wanted::Number(Number {
                    is_float: true,
                    ..Number::new(4, false)
                }),
                "l" => Wanted::Number(Number {
                    is_float: true,
                    ..Number::new(8, false)
                }),
                "L" => Wanted::LongFloat,
                _ => return None,
            },
            'c' if is_read && length.is_empty() => Wanted::Text,
            'c' => Wanted::Int,
            's' if length.is_empty() => Wanted::Text,
            's' if length == "l" => Wanted::WideText,
            '[' if is_read && length.is_empty() => {
                letters.next_if(|(_, one)| *one == '^');
                letters.next_if(|(_, one)| *one == ']');
                end = letters.find(|(_, one)| *one == ']')?.0 + 1;
                Wanted::Text
            }
            'p' if length.is_empty() => Wanted::Pointer,
            'n' => Wanted::Pointer,
            // `%1$d`, or one that the project adds.
            _ => return None,
        };
        if !is_ignored {
            found.push(Directive {
                text: text[start..end].to_owned(),
                wanted,
            });
        }
    }
    Some(found)
}

impl Wanted {
    fn shown(self) -> &'static str {
        match self {
            Self::Int => "an `int`",
            Self::Number(number) if number.is_float && number.size == 4 => "a `float`",
            Self::Number(number) if number.is_float => "a `double`",
            Self::Number(number) => match (number.word, number.size) {
                (Word::Long, _) => "a `long`",
                (Word::LongLong, _) => "a `long long`",
                (Word::Pointer, _) => "a `size_t`",
                (_, 1) => "a `char`",
                (_, 2) => "a `short`",
                (_, 8) => "an `intmax_t`",
                _ => "an `int`",
            },
            Self::Float => "a `double`",
            Self::LongFloat => "a `long double`",
            Self::Text => "a text",
            Self::WideText => "a text of `wchar_t`",
            Self::Pointer => "a pointer",
        }
    }
}

impl Expression<'_, '_, '_, '_> {
    pub fn formatted(
        &self,
        called: &Called,
        format: Format,
        given: &[Operand],
        name: &Range<usize>,
    ) {
        let Some(operand) = given.get(format.text) else {
            return;
        };
        let Some(text) = &operand.text else { return };
        let Some(list) = directives(text, format.is_read) else {
            return;
        };
        let is_written = self.is_written(name.start) || self.is_written(operand.span.start);
        let given = given.get(format.first..).unwrap_or_default();
        for (one, wanted) in given.iter().zip(&list) {
            if !self.is_written(one.span.start) && !is_written {
                continue;
            }
            let is_right = if format.is_read {
                self.is_read_in(one, wanted.wanted)
            } else {
                self.is_right(one, wanted.wanted)
            };
            if is_right {
                continue;
            }
            let message = format!(
                "`{}` wants {}{}, and this is {}",
                wanted.text,
                if format.is_read && !matches!(wanted.wanted, Wanted::Text | Wanted::Pointer) {
                    "the address of "
                } else {
                    ""
                },
                wanted.wanted.shown(),
                self.name_of(&self.decayed(one.clone()))
            );
            self.report(&one.span, DiagnosticKind::Format, message);
        }
        if !is_written {
            return;
        }
        if let Some(missing) = list.get(given.len()) {
            let message = format!(
                "`{}` has no argument: the text wants {}, and {} given",
                missing.text,
                list.len(),
                match given.len() {
                    0 => "none is".to_owned(),
                    1 => "only 1 is".to_owned(),
                    count => format!("only {count} are"),
                }
            );
            self.report(&operand.span, DiagnosticKind::Format, message);
        } else if let Some(first) = given.get(list.len()) {
            let message = format!("the text of `{}` doesn't use this argument", called.name);
            self.report(&first.span, DiagnosticKind::Format, message);
        }
    }

    fn is_right(&self, given: &Operand, wanted: Wanted) -> bool {
        let given = self.decayed(given.clone());
        let Some(class) = self.class_of(&given) else {
            return true;
        };
        match (wanted, class) {
            (Wanted::Float | Wanted::LongFloat, Class::Number(number)) => {
                number.is_float && (number.size > 8) == (wanted == Wanted::LongFloat)
            }
            (Wanted::Int, Class::Number(number)) => self.is_same(INT, number),
            (Wanted::Number(own), Class::Number(number)) => self.is_same(own, number),
            // How large it is isn't said.
            (Wanted::Int | Wanted::Number(_), Class::Enum) => true,
            (Wanted::Pointer, Class::Pointer(_)) => true,
            (Wanted::Text, Class::Pointer(kind)) => kind.inside().is_ok_and(|inner| {
                let is_void = matches!(inner.base, Base::Void);
                inner.derived.is_empty()
                    && (is_void || !matches!(self.class(&inner), Some(class) if !is_letter(&class)))
            }),
            (Wanted::WideText, Class::Pointer(_)) => true,
            _ => false,
        }
    }

    fn is_same(&self, wanted: Number, number: Number) -> bool {
        // The short ones become an `int`.
        let number = if number.size < 4 && !number.is_float {
            INT
        } else {
            number
        };
        !differ(wanted, number, self.walk.types.is_small)
    }

    /// For `scanf`, that writes where the argument points.
    fn is_read_in(&self, given: &Operand, wanted: Wanted) -> bool {
        let given = self.decayed(given.clone());
        let Some(class) = self.class_of(&given) else {
            return true;
        };
        let Class::Pointer(kind) = class else {
            return false;
        };
        let Ok(inner) = kind.inside() else {
            return true;
        };
        if matches!(inner.base, Base::Void) && inner.derived.is_empty() {
            return true;
        }
        let Some(class) = self.class(&inner) else {
            // An array, or something that isn't known.
            return true;
        };
        match (wanted, class) {
            (Wanted::Number(own), Class::Number(number)) => {
                !differ(own, number, self.walk.types.is_small)
            }
            (Wanted::Number(own), Class::Enum) => !own.is_float,
            (Wanted::Text, class) => is_letter(&class),
            (Wanted::LongFloat, Class::Number(number)) => number.is_float && number.size > 8,
            (Wanted::Pointer | Wanted::WideText | Wanted::Int, _) => true,
            _ => false,
        }
    }
}

fn is_letter(class: &Class) -> bool {
    matches!(class, Class::Number(number) if number.size == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        let read = |text, is_read| {
            let found = directives(text, is_read)?;
            Some(found.into_iter().map(|one| one.text).collect::<Vec<_>>())
        };
        assert_eq!(read("a", false).unwrap(), [""; 0]);
        assert_eq!(read("%d %-5ld%% %m\\n", false).unwrap(), ["%d", "%-5ld"]);
        assert_eq!(read("%.*s|%*d", false).unwrap(), ["*", "%.*s", "*", "%*d"]);
        assert_eq!(read("%*d %[^]a] %hhu", true).unwrap(), ["%[^]a]", "%hhu"]);
        assert_eq!(read("%1$d", false), None);
        assert_eq!(read("%", false), None);
    }
}
