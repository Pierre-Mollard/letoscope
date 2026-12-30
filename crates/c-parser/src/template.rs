//! Templates such as `config.h.in`: `./configure` makes `config.h` from it, before the build.
//!
//! What it decides is not known here, so it is kept with its name:
//!
//! - `@NAME@` is replaced by some text. It is a word, with what touches it: `@prefix@malloc`.
//! - `#undef NAME` becomes `#define NAME`, with some value, or nothing. CMake writes it `#cmakedefine NAME`.

use crate::source::Source;
use crate::token::{Token, TokenKind};

/// Those of `./configure`, then those of CMake: `init.h.cmake.in`, `config.h.cmake`.
const ENDS: [&str; 4] = [".in", ".cmake.in", ".cmake", ".cmakein"];

/// Whether a file is a template of a header, from its path.
pub fn is_template(path: &str) -> bool {
    header_name(path).len() < path.len()
}

/// Whether it is a header, or the template of one.
pub fn is_header(path: &str) -> bool {
    header_name(path).ends_with(".h")
}

/// `config.h` for `config.h.in`: what the `#include`s contain.
pub fn header_name(path: &str) -> &str {
    let mut without = ENDS.iter().filter_map(|end| path.strip_suffix(end));
    let header = without.find(|path| path.ends_with(".h"));
    header.unwrap_or(path)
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
