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
}
