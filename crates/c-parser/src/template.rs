//! Templates such as `config.h.in`: `./configure` makes `config.h` from it, before the build.
//!
//! What it decides is not known here, so it is kept with its name:
//!
//! - `@NAME@` is replaced by some text. It is a word, with what touches it: `@prefix@malloc`.
//! - `#undef NAME` becomes `#define NAME`, with some value, or nothing.

use crate::source::Source;
use crate::token::{Token, TokenKind};

const END: &str = ".in";

/// Whether a file is a template of a header, from its path.
pub fn is_template(path: &str) -> bool {
    path.strip_suffix(END)
        .is_some_and(|path| path.ends_with(".h"))
}

/// Whether it is a header, or the template of one.
pub fn is_header(path: &str) -> bool {
    header_name(path).ends_with(".h")
}

/// Whether `./configure` made this header from a template. It says it in a comment:
/// `config.h.  Generated from config.h.in by configure.`
pub fn is_configured(template: &str, header: &[u8]) -> bool {
    let source = Source::new(header);
    let tokens = source.tokens();
    let is_comment =
        |token: &&Token| matches!(token.kind, TokenKind::BlockComment | TokenKind::LineComment);
    let mut comments = tokens.iter().filter(is_comment);
    let name = template.rsplit('/').next().unwrap_or(template);
    comments.any(|comment| {
        let text = source.text(comment);
        let text = String::from_utf8_lossy(&text);
        text.lines().any(|line| {
            // The way of Autoconf before 2.50.
            let is_old = line.contains("Generated automatically by configure");
            let from = line.split_once("Generated from ");
            let names = from.and_then(|(_, rest)| rest.split_once(" by configure"));
            let is_name = |other: &str| other.rsplit('/').next() == Some(name);
            // There can be several: `a.h.in, b.h.in`.
            let mut names = names
                .into_iter()
                .flat_map(|(names, _)| names.split([' ', ',']));
            is_old || names.any(is_name)
        })
    })
}

/// `config.h` for `config.h.in`: what the `#include`s contain.
pub(crate) fn header_name(path: &str) -> &str {
    if is_template(path) {
        &path[..path.len() - END.len()]
    } else {
        path
    }
}

/// Whether a text contains `@NAME@`.
pub(crate) fn is_unknown(text: &str) -> bool {
    text.contains('@')
}

/// Makes only one word of `@NAME@` and what touches it.
pub(crate) fn join_unknowns(source: &Source, tokens: &[Token]) -> Vec<Token> {
    let is_mark = |at: usize| {
        let token = tokens.get(at);
        token.is_some_and(|token| source.raw_text(token) == b"@")
    };
    let is_word = |at: usize| {
        let token = tokens.get(at);
        token.is_some_and(|token| token.kind == TokenKind::Word)
    };
    let mut joined = Vec::with_capacity(tokens.len());
    let mut start = 0;
    while start < tokens.len() {
        let mut end = start;
        let mut is_unknown = false;
        loop {
            if is_mark(end) && is_word(end + 1) && is_mark(end + 2) {
                end += 3;
                is_unknown = true;
            } else if is_word(end) || is_unknown && tokens.get(end).is_some_and(Token::is_number) {
                end += 1;
            } else {
                break;
            }
        }
        if is_unknown {
            joined.push(Token::word(&tokens[start..end]));
            start = end;
        } else {
            joined.push(tokens[start]);
            start += 1;
        }
    }
    joined
}
