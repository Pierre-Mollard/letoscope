//! What is between the parentheses of a call or of a function, without knowing the types.

use std::ops::Range;

use c_parser::{Source, Token, TokenKind};

/// More code than this between two parentheses isn't read.
const MOST: usize = 4000;

/// The parts between the first parenthesis and the one that closes it, cut at the commas.
fn parts<'t>(source: &Source, tokens: &'t [Token]) -> Vec<Vec<&'t Token>> {
    let mut depth = 0;
    let mut found = vec![Vec::new()];
    for token in tokens.iter().filter(|token| token.kind.is_significant()) {
        match &*source.text(token) {
            b"(" | b"[" | b"{" => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            b")" | b"]" | b"}" => {
                depth -= 1;
                if depth <= 0 {
                    return found;
                }
            }
            b"," if depth == 1 => {
                found.push(Vec::new());
                continue;
            }
            // What is before the first parenthesis.
            _ if depth == 0 => continue,
            _ => {}
        }
        if let Some(last) = found.last_mut() {
            last.push(token);
        }
    }
    // It is never closed, or it is too long.
    Vec::new()
}

/// Calls something with the text after an offset, cut into tokens.
fn with_parts<T>(
    text: &[u8],
    start: usize,
    ask: impl FnOnce(&Source, Vec<Vec<&Token>>) -> Option<T>,
) -> Option<T> {
    let end = text.len().min(start + MOST);
    let source = Source::new(text.get(start..end)?);
    let tokens = source.tokens();
    ask(&source, parts(&source, &tokens))
}

/// Where the argument with this number is, when it is only a name: `f`, `&f` or `(handler_t)f`. Then `false`, or `true` for the
/// last word of `a->f`. `start` is the end of the name that is called.
pub fn argument(text: &[u8], start: usize, number: usize) -> Option<(Range<usize>, bool)> {
    with_parts(text, start, |source, parts| {
        let part = parts.get(number)?;
        let (last, before) = part.split_last()?;
        let before = before.last().map(|token| source.text(token));
        let is_field = matches!(before.as_deref(), Some(b"." | b"->"));
        let is_alone = matches!(before.as_deref(), None | Some(b"&" | b")"));
        let is_name = last.kind == TokenKind::Word && (is_field || is_alone);
        is_name.then(|| (start + last.start()..start + last.end(), is_field))
    })
}

/// The offsets of all the arguments, from the end of the name that is called.
pub fn arguments(text: &[u8], start: usize) -> Vec<Range<usize>> {
    let found = with_parts(text, start, |_, parts| {
        let ranges = parts
            .iter()
            .filter_map(|part| Some(start + part.first()?.start()..start + part.last()?.end()));
        Some(ranges.collect())
    });
    found.unwrap_or_default()
}

/// The name of a parameter: `run` in `void (*run)(int a)`, in `void run(int a)` and in `run_t run`.
fn name_of(source: &Source, part: &[&Token]) -> Option<Range<usize>> {
    let is = |at: usize, text: &[u8]| {
        part.get(at)
            .is_some_and(|token| *source.text(token) == *text)
    };
    let word = |at: usize| {
        let token = part.get(at).filter(|token| token.kind == TokenKind::Word);
        token.map(|token| token.start()..token.end())
    };
    // The first name that a parenthesis or a bracket follows, or the last one.
    let mut all = 0..part.len();
    let ends = all.find(|&at| {
        at > 0
            && word(at).is_some()
            && (is(at + 1, b")") || is(at + 1, b"[") || is(at + 1, b"(") && !is(at + 2, b"*"))
    });
    word(ends.unwrap_or(part.len().checked_sub(1)?))
}

/// The number of a parameter, from the code after the name of its function.
pub fn parameter_number(signature: &[u8], name: &str) -> Option<usize> {
    with_parts(signature, 0, |source, parts| {
        let names = parts.iter().map(|part| name_of(source, part));
        let mut names = names.map(|word| word.map(|word| &signature[word]));
        names.position(|word| word == Some(name.as_bytes()))
    })
}

/// The name of the parameter with this number.
pub fn parameter_name(signature: &[u8], number: usize) -> Option<String> {
    with_parts(signature, 0, |source, parts| {
        let word = name_of(source, parts.get(number)?)?;
        Some(String::from_utf8_lossy(&signature[word]).into_owned())
    })
}

/// A parameter of a function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parameter {
    pub name: Box<[u8]>,
    /// `false` for `int a` or `struct a *b`: `true` for `void (*a)(int)`, and for `run_t a`, as nothing says what it is.
    pub can_be_function: bool,
    /// `false` when the name can only be a type: `int`, `const a_t` or `struct a`.
    pub is_named: bool,
}

/// Whether a word is the type of a number, alone or with others: `unsigned long`.
pub fn is_type_of_number(word: &[u8]) -> bool {
    const ALL: [&[u8]; 9] = [
        b"int",
        b"char",
        b"long",
        b"short",
        b"unsigned",
        b"signed",
        b"bool",
        b"float",
        b"double",
    ];
    ALL.contains(&word)
}

/// The parameters of a function, from the code after its name. `None` for those without a name.
pub fn parameters(signature: &[u8]) -> Vec<Option<Parameter>> {
    let is_never =
        |word: &[u8]| is_type_of_number(word) || matches!(word, b"struct" | b"union" | b"enum");
    const NOT_A_TYPE: [&[u8]; 7] = [
        b"const",
        b"volatile",
        b"register",
        b"restrict",
        b"struct",
        b"union",
        b"enum",
    ];
    let found = with_parts(signature, 0, |source, parts| {
        let all = parts.iter().map(|part| {
            let name = name_of(source, part)?;
            let is_pointer = part
                .windows(2)
                .any(|pair| *source.text(pair[0]) == *b"(" && *source.text(pair[1]) == *b"*");
            let words = part.iter().filter(|token| token.kind == TokenKind::Word);
            let words = |end: usize| words.clone().take_while(move |token| token.start() < end);
            let mut all = words(usize::MAX).map(|token| source.text(token));
            let mut types = words(name.start).map(|token| source.text(token));
            let is_type = is_never(&signature[name.clone()]);
            Some(Parameter {
                can_be_function: is_pointer || !all.any(|word| is_never(&word)),
                is_named: !is_type && types.any(|word| !NOT_A_TYPE.contains(&&*word)),
                name: signature[name].into(),
            })
        });
        Some(all.collect())
    });
    found.unwrap_or_default()
}

/// An argument that is only a name: `f`, `&f`, `(handler_t)f`, or a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameGiven {
    /// Where the name that is called starts.
    pub call: usize,
    /// The number of the argument.
    pub number: usize,
    pub start: usize,
    pub end: usize,
    /// It is the last word of `a->f`.
    pub is_field: bool,
}

/// All of them in a text, in order.
pub fn names_given(source: &Source, tokens: &[Token]) -> Vec<NameGiven> {
    /// What is open: the name before a parenthesis, and the number of commas since.
    struct Open {
        call: Option<usize>,
        number: usize,
        /// The last name, when nothing else is there.
        alone: Option<(usize, usize)>,
        /// The last word is after a `.` or a `->`.
        is_field: bool,
        is_mixed: bool,
    }
    let mut found = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    let mut before: Option<&Token> = None;
    let close = |one: &mut Open, found: &mut Vec<NameGiven>| {
        if let (Some(call), Some((start, end)), false) = (one.call, one.alone, one.is_mixed) {
            found.push(NameGiven {
                call,
                number: one.number,
                start,
                end,
                is_field: one.is_field,
            });
        }
        (one.alone, one.is_field, one.is_mixed) = (None, false, false);
        one.number += 1;
    };
    for token in tokens.iter().filter(|token| token.kind.is_significant()) {
        let text = source.text(token);
        match &*text {
            b"(" | b"[" | b"{" => {
                let name = before.filter(|before| *text == *b"(" && before.kind == TokenKind::Word);
                open.push(Open {
                    call: name.map(Token::start),
                    number: 0,
                    alone: None,
                    is_field: false,
                    is_mixed: false,
                });
            }
            b")" | b"]" | b"}" => {
                if let Some(mut last) = open.pop() {
                    close(&mut last, &mut found);
                    // A type before the name can stay: `(handler_t)f`.
                    let is_group = *text == *b")" && last.call.is_none();
                    if let Some(around) = open.last_mut() {
                        around.is_mixed |= !is_group || around.alone.is_some();
                    }
                }
            }
            b"," => {
                if let Some(last) = open.last_mut() {
                    close(last, &mut found);
                }
            }
            b"&" => {
                if let Some(last) = open.last_mut() {
                    last.is_mixed |= last.alone.is_some();
                }
            }
            // It is out of everything.
            b";" if open.iter().all(|one| one.call.is_none()) => {}
            _ => {
                let is_after =
                    before.is_some_and(|before| matches!(&*source.text(before), b"." | b"->"));
                if let Some(last) = open.last_mut() {
                    let is_word = token.kind == TokenKind::Word;
                    if is_word && is_after && last.alone.is_some() {
                        (last.is_field, last.is_mixed) = (true, false);
                    } else if !matches!(&*text, b"." | b"->") {
                        last.is_mixed |= !is_word || last.alone.is_some();
                    }
                    if is_word {
                        last.alone = Some((token.start(), token.end()));
                    }
                }
            }
        }
        before = Some(token);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let signature = b"(struct loop *a, void (*run)(struct loop *b, int c), handler_t stop, int d[3], void f(int)) { }";
        let names = (0..6).map(|number| parameter_name(signature, number));
        let names: Vec<_> = names.map(Option::unwrap_or_default).collect();
        assert_eq!(names, ["a", "run", "stop", "d", "f", ""]);
        assert_eq!(parameter_number(signature, "stop"), Some(2));
        assert_eq!(parameter_number(signature, "b"), None);
        assert_eq!(parameter_name(b"(void", 0), None);
    }

    #[test]
    fn places() {
        let call = b"add(loop, g(1, 2), &run, (handler_t)stop, a + b, x.y)";
        let places = (0..7).map(|number| argument(call, 3, number));
        let words = places
            .map(|found| found.map(|(word, _)| String::from_utf8_lossy(&call[word]).into_owned()));
        let words: Vec<_> = words.map(Option::unwrap_or_default).collect();
        assert_eq!(words, ["loop", "", "run", "stop", "", "y", ""]);
    }

    #[test]
    fn names_that_are_given() {
        let text = b"void f(void) { add(loop, g(1, last), &run, (handler_t)stop, a + b, x.y, (z)); if (a) b(c); int d[] = { e, h }; }";
        let source = Source::new(text);
        let word = |start: usize| {
            let end = text[start..]
                .iter()
                .position(|byte| !byte.is_ascii_alphanumeric());
            String::from_utf8_lossy(&text[start..start + end.unwrap()]).into_owned()
        };
        let found = names_given(&source, &source.tokens()).into_iter();
        let found =
            found.map(|one| format!("{}/{} {}", word(one.call), one.number, word(one.start)));
        let found: Vec<_> = found.collect();
        assert_eq!(
            found,
            [
                "f/0 void",
                "add/0 loop",
                "g/1 last",
                "add/2 run",
                "add/3 stop",
                "add/5 y",
                "if/0 a",
                "b/0 c"
            ]
            .map(str::to_owned)
        );
    }

    #[test]
    fn parameters_that_can_be_functions() {
        let found = parameters(b"(int a, void (*b)(int c), run_t d, struct e *f, void *g, ...)");
        let found = found.into_iter().flatten();
        let found: Vec<_> = found
            .map(|one| {
                (
                    String::from_utf8(one.name.into()).unwrap(),
                    one.can_be_function,
                )
            })
            .collect();
        let expected = [
            ("a", false),
            ("b", true),
            ("d", true),
            ("f", false),
            ("g", true),
        ];
        assert_eq!(
            found,
            expected.map(|(name, can_be)| (name.to_owned(), can_be))
        );
    }

    #[test]
    fn parameters_with_a_name() {
        let signature = b"(int a, struct b *c, const d_t e, void (*f)(int), unsigned g, int, struct h, const i_t, j_t, char *)";
        let found = parameters(signature).into_iter();
        let found: Vec<bool> = found
            .map(|one| one.is_some_and(|one| one.is_named))
            .collect();
        assert_eq!(
            found,
            [
                true, true, true, true, true, false, false, false, false, false
            ]
        );
    }
}
