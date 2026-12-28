//! What a variable or a parameter can have, when it is a pointer to a function: `handler = a->run; handler(1);`.
//!
//! Only the text is read, without the types: `handler = f`, `handler = a ? f : g`, `int (*handler)(int) = f`, and the names of
//! `handler_t all[] = { f, g }`.

use std::ops::Range;

use c_parser::{Source, Token, TokenKind};

use super::Value;
use crate::words::words;

/// A list of functions isn't longer.
const LONGEST: usize = 20_000;

/// A text, without its spaces nor its comments.
struct Part<'c> {
    source: Source<'c>,
    tokens: Vec<Token>,
    start: usize,
}

impl<'c> Part<'c> {
    fn new(text: &'c [u8], range: Range<usize>) -> Self {
        let source = Source::new(&text[range.clone()]);
        let mut tokens = source.tokens();
        tokens.retain(|token| token.kind.is_significant());
        Self {
            source,
            tokens,
            start: range.start,
        }
    }

    fn is(&self, at: usize, all: &[&[u8]]) -> bool {
        let token = self.tokens.get(at);
        token.is_some_and(|token| all.contains(&&*self.source.text(token)))
    }

    /// The number of the token after the one that closes this one.
    fn after_close(&self, open: usize) -> Option<usize> {
        let mut depth = 0;
        for at in open..self.tokens.len() {
            if self.is(at, &[b"(", b"[", b"{"]) {
                depth += 1;
            } else if self.is(at, &[b")", b"]", b"}"]) {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
        }
        None
    }

    /// The number of the token that opens what this one closes.
    fn open_before(&self, close: usize) -> Option<usize> {
        let mut depth = 0;
        for at in (0..=close).rev() {
            if self.is(at, &[b")", b"]", b"}"]) {
                depth += 1;
            } else if self.is(at, &[b"(", b"[", b"{"]) {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
        }
        None
    }

    /// The variable before an `=`: `name =`, `name[] =`, or `(*name)(int a) =`. Nothing for a field.
    fn name_before(&self, sign: usize) -> Option<Range<usize>> {
        let last = sign.checked_sub(1)?;
        // `run[2] __ro_after_init =`, but not `if (a) run =`.
        let is_after = last > 0 && self.is(last - 1, &[b")", b"]"]);
        let is_word = self.tokens[last].kind == TokenKind::Word;
        let before = (is_word && is_after).then(|| self.name_that_ends(last - 1));
        before.flatten().or_else(|| self.name_that_ends(last))
    }

    fn name_that_ends(&self, mut at: usize) -> Option<Range<usize>> {
        while self.is(at, &[b"]"]) {
            at = self.open_before(at)?.checked_sub(1)?;
        }
        if self.is(at, &[b")"]) {
            at = self.open_before(at)?.checked_sub(1)?;
            if !self.is(at, &[b")"]) {
                return None;
            }
            at = at.checked_sub(1)?;
            while self.is(at, &[b"]"]) {
                at = self.open_before(at)?.checked_sub(1)?;
            }
        }
        let is_field = at > 0 && self.is(at - 1, &[b".", b"->"]);
        let token = self.tokens.get(at)?;
        if token.kind != TokenKind::Word || is_field {
            return None;
        }
        Some(self.start + token.start()..self.start + token.end())
    }

    /// The name that a value is, between two tokens.
    fn value(&self, range: Range<usize>) -> Option<Value> {
        let tokens: Vec<&Token> = self.tokens.get(range)?.iter().collect();
        Value::of(&self.source, &tokens, self.start)
    }
}

/// The names in `= f;`, `= a ? f : a->run;` or `= { f, [2] = g };`, that starts at this offset.
pub(super) fn values_after(text: &[u8], start: usize) -> Vec<Value> {
    let end = text.len().min(start + LONGEST);
    // A value that is only a name is short: nothing else is read for it.
    const SHORT: usize = 400;
    let read = |end: usize| values_at(&Part::new(text, start..end), 0);
    let short = end.min(start + SHORT);
    let found = read(short).or_else(|| read(end));
    found.unwrap_or_default()
}

/// The names after the `=` with this number. `None` when the text stops before the end of the value.
fn values_at(part: &Part, sign: usize) -> Option<Vec<Value>> {
    if !part.is(sign, &[b"="]) {
        return Some(Vec::new());
    }
    let mut found = Vec::new();
    if part.is(sign + 1, &[b"{"]) {
        let end = part.after_close(sign + 1)? - 1;
        let mut first = sign + 2;
        let mut at = sign + 2;
        while at <= end {
            if at == end || part.is(at, &[b","]) {
                // `[OPEN] = open`
                let sign = (first..at).find(|&at| part.is(at, &[b"="]));
                // `.run = f` is for a field.
                if !part.is(first, &[b"."]) {
                    found.extend(part.value(sign.map_or(first, |sign| sign + 1)..at));
                }
                first = at + 1;
            } else if part.is(at, &[b"(", b"[", b"{"]) {
                at = part.after_close(at)?;
                continue;
            }
            at += 1;
        }
        return Some(found);
    }
    let mut at = sign + 1;
    let mut first = sign + 1;
    // After a `?`, there are two values. What is before it isn't one.
    let mut is_choice = false;
    loop {
        if at >= part.tokens.len() {
            return None;
        }
        if part.is(at, &[b";", b",", b"}", b")", b"]"]) {
            found.extend(part.value(first..at));
            return Some(found);
        }
        if part.is(at, &[b"("]) {
            // `(a ? f : g)`
            let after = part.after_close(at)?;
            if at == first && part.is(after, &[b";", b","]) {
                let inside = (at + 1..after - 1).any(|at| part.is(at, &[b"?"]));
                if inside {
                    (at, first) = (at + 1, first + 1);
                    continue;
                }
            }
            at = after;
            continue;
        }
        if part.is(at, &[b"[", b"{"]) {
            at = part.after_close(at)?;
            continue;
        }
        if part.is(at, &[b"?"]) {
            (is_choice, first) = (true, at + 1);
        } else if part.is(at, &[b":"]) && is_choice {
            found.extend(part.value(first..at));
            first = at + 1;
        } else if part.is(at, &[b"="]) {
            // `a = b = f`
            first = at + 1;
        }
        at += 1;
    }
}

/// Where the `=` is after the name of a variable: `name =`, `name[] =`, or `(*name)(int a) =`.
fn sign_after(text: &[u8], start: usize) -> Option<usize> {
    const LONGEST: usize = 1000;
    let rest = text[start..].trim_ascii_start();
    // Most names have something else after them, and this is much faster.
    if !matches!(rest.first(), Some(b'=' | b'[' | b')' | b'_')) || rest.starts_with(b"==") {
        return None;
    }
    let part = Part::new(text, start..text.len().min(start + LONGEST));
    let mut at = 0;
    let mut is_in_name = true;
    loop {
        if part.is(at, &[b"="]) {
            return Some(start + part.tokens[at].start());
        }
        if part.is(at, &[b"["]) {
            at = part.after_close(at)?;
        } else if part.is(at, &[b")"]) && is_in_name && part.is(at + 1, &[b"("]) {
            is_in_name = false;
            at = part.after_close(at + 1)?;
        } else if !is_in_name
            && part
                .tokens
                .get(at)
                .is_some_and(|token| token.kind == TokenKind::Word)
        {
            // `__ro_after_init`
            at += 1;
        } else if part.is(at, &[b"__ro_after_init", b"__read_mostly", b"__initdata"]) {
            at += 1;
        } else {
            return None;
        }
    }
}

/// Whether the name at this offset is the one of a field: `a->run`, `.run`.
pub(super) fn is_field(text: &[u8], start: usize) -> bool {
    let before = text[..start].trim_ascii_end();
    before.ends_with(b"->") || before.ends_with(b".") && !before.ends_with(b"...")
}

/// All that is given to a name in a part of a text, with the offset of the name each time.
pub(super) fn values_of(text: &[u8], range: &Range<usize>, name: &[u8]) -> Vec<(usize, Value)> {
    let mut found = Vec::new();
    let body = text.get(range.clone()).unwrap_or_default();
    for word in words(body, name) {
        let (start, end) = (range.start + word.start, range.start + word.end);
        if is_field(text, start) {
            continue;
        }
        if let Some(sign) = sign_after(text, end) {
            let values = values_after(text, sign).into_iter();
            found.extend(values.map(|value| (start, value)));
        }
    }
    found
}

/// All the names that the variables of a file get, with the name of each variable. Then `true` for a list: `{ f, g }`, that can
/// also be the one of a structure.
pub(super) fn given_to_variables(text: &[u8]) -> Vec<(Range<usize>, Value, bool)> {
    let part = Part::new(text, 0..text.len());
    let mut found = Vec::new();
    for sign in (1..part.tokens.len()).filter(|&at| part.is(at, &[b"="])) {
        let Some(name) = part.name_before(sign) else {
            continue;
        };
        let values = values_at(&part, sign).unwrap_or_default();
        let is_list = part.is(sign + 1, &[b"{"]);
        let values = values.into_iter();
        found.extend(values.map(|value| (name.clone(), value, is_list)));
    }
    found
}

/// The name that gets the value at this offset, in a part of a text that contains both: `run` for `f` in `run = a ? f : g`. Then
/// `true` for the field of `a->run = f`.
pub(super) fn target_of(
    text: &[u8],
    range: &Range<usize>,
    at: usize,
) -> Option<(Range<usize>, bool)> {
    // The name of a function that a macro makes can be after a part of its code.
    let before = text.get(range.start..at.min(range.end))?;
    let from = before.len().saturating_sub(LONGEST);
    // The start of the statement. The braces of a list are a part of it.
    let mut start = before.len();
    while start > from {
        let is_start = match before[start - 1] {
            b';' => true,
            b'{' => !before[..start - 1].trim_ascii_end().ends_with(b"="),
            _ => false,
        };
        if is_start {
            break;
        }
        start -= 1;
    }
    let part = Part::new(text, range.start + start..at);
    let signs = (1..part.tokens.len()).filter(|&at| part.is(at, &[b"="]));
    signs.rev().find_map(|number| {
        let sign = part.start + part.tokens[number].start();
        let values = values_after(text, sign);
        if !values.iter().any(|value| value.word.start == at) {
            return None;
        }
        // `int (*run)(int a) =`: the name is not the last word before.
        let words = part.tokens[..number].iter().rev();
        let words = words.filter(|token| token.kind == TokenKind::Word);
        let mut words = words.map(|token| part.start + token.start()..part.start + token.end());
        let word = words.find(|word| sign_after(text, word.end) == Some(sign))?;
        let is_field = is_field(text, word.start);
        Some((word, is_field))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `name: values` for each place where the name gets something.
    fn found(code: &str, name: &str) -> Vec<String> {
        let all = values_of(code.as_bytes(), &(0..code.len()), name.as_bytes());
        for (start, value) in &all {
            let own = target_of(code.as_bytes(), &(0..code.len()), value.word.start);
            let word = *start..start + name.len();
            assert_eq!(own, Some((word.clone(), false)), "{code}");
            let all = given_to_variables(code.as_bytes());
            let mut all = all
                .iter()
                .map(|(name, value, _)| (name.clone(), value.clone()));
            assert!(
                all.any(|one| one == (word.clone(), value.clone())),
                "{code}"
            );
        }
        all.into_iter()
            .map(|(_, value)| {
                let field = if value.is_field { "->" } else { "" };
                format!("{field}{}", &code[value.word])
            })
            .collect()
    }

    #[test]
    fn values() {
        assert_eq!(found("run = f; run(1);", "run"), ["f"]);
        assert_eq!(
            found("run = &f; run = (run_t)g; run = NULL + 1;", "run"),
            ["f", "g"]
        );
        assert_eq!(found("int (*run)(int a, int b) = f;", "run"), ["f"]);
        assert_eq!(
            found("run = is_new ? a->b->run : f;", "run"),
            ["->run", "f"]
        );
        assert_eq!(found("run = (a & 1 ? f : g);", "run"), ["f", "g"]);
        assert_eq!(found("if ((run = f) == 0) return;", "run"), ["f"]);
        assert_eq!(found("run = get(a); run = a ? get(b) : (f);", "run"), ["f"]);
        assert_eq!(
            found("a->run = f; x.run = f; run == f; run(f);", "run"),
            [""; 0]
        );
        assert_eq!(found("if (a == b) run = f;", "run"), ["f"]);
        assert_eq!(
            found(
                "static const run_t all[] = { f, [B] = g, h(1), NULL };",
                "all"
            ),
            ["f", "g", "NULL"]
        );
        assert_eq!(found("int (*all[2])(int) = { f, g };", "all"), ["f", "g"]);
        assert_eq!(found("all[2] = f;", "all"), ["f"]);
        assert_eq!(
            target_of(b"b = 1; a->run = f;", &(0..18), 16),
            Some((10..13, true))
        );
        // The name of a function that a macro makes can come after.
        assert_eq!(target_of(b"run = f;", &(7..8), 6), None);
    }
}
