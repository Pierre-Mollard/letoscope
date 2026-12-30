//! The `\\q` that mean nothing in a text.

use c_parser::{Condition, DirectiveKind, Directives, Source, TokenKind};

use super::{Diagnostic, DiagnosticKind, with_condition};

/// Those of the whole file, with its macros. `when` says when an offset is there.
pub fn unknown<'c>(
    when: &dyn Fn(usize) -> &'c Condition,
    text: &[u8],
    source: &Source,
    directives: &Directives,
) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for token in source.tokens() {
        if !matches!(token.kind, TokenKind::String | TokenKind::Character) {
            continue;
        }
        let own = &text[token.start()..token.end()];
        let open = own.iter().position(|byte| matches!(byte, b'"' | b'\''));
        let Some(open) = open.filter(|_| own.contains(&b'\\')) else {
            continue;
        };
        // `#include "..\file.h"`, or the words of an `#error`.
        let mut lines = directives.list.iter();
        let line = lines.find(|line| (line.start..line.end).contains(&token.start()));
        let is_code = line.is_none_or(|line| matches!(line.kind, DirectiveKind::Define(_)));
        // `R"(...)"`
        if !is_code || own[..open].contains(&b'R') {
            continue;
        }
        let mut at = open + 1;
        while at + 1 < own.len() {
            if own[at] != b'\\' {
                at += 1;
                continue;
            }
            let letter = own[at + 1];
            // The compilers accept the brackets, that some old editors needed.
            let is_known = b"abfnrtvxuUNeE\\'\"?01234567({[%".contains(&letter);
            if !is_known && letter.is_ascii_graphic() {
                let start = token.start() + at;
                let when = when(start);
                let message = format!("`\\{}` means nothing in a text", char::from(letter));
                found.push(Diagnostic {
                    range: start..start + 2,
                    kind: DiagnosticKind::UnknownEscape,
                    message: with_condition(message, when),
                    is_always: *when == Condition::Always,
                    other: None,
                    fix: None,
                });
            }
            at += 2;
        }
    }
    found
}
