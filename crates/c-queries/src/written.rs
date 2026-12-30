//! What is written of a name, without the linker: its type in a declaration, or a word of a comment.

use std::ops::Range;

use c_parser::{Token, TokenKind};

use crate::text::Text;

/// A longer type is cut.
const MOST: usize = 80;

/// They say nothing of the type.
const OTHERS: [&str; 9] = [
    "static",
    "extern",
    "inline",
    "__inline",
    "__inline__",
    "typedef",
    "register",
    "__extension__",
    "_Noreturn",
];

impl Text<'_> {
    /// The type of a name, as it is written in its declaration: `int (int a)`, `char *[3]`. `range` is the one of the declaration.
    pub fn type_of(&self, range: Range<usize>, word: usize) -> Option<String> {
        let mut parts: Vec<(usize, String, bool)> = Vec::new();
        let mut depth = 0;
        let mut skipped: Option<i32> = None;
        // Where the declaration of each name starts: `int a, *b`.
        let mut commas = Vec::new();
        let mut last_end = None;
        for index in self.from(range.start) {
            let token = &self.tokens[index];
            if token.start() >= range.end {
                break;
            }
            let has_space = last_end.is_some_and(|end| end != token.start());
            last_end = Some(token.end());
            let is_open = self.is(index, &["(", "[", "{"]);
            let is_close = self.is(index, &[")", "]", "}"]);
            if is_close {
                depth -= 1;
            }
            if let Some(outer) = skipped {
                if is_open {
                    depth += 1;
                }
                if depth == outer && is_close {
                    skipped = None;
                }
                continue;
            }
            if depth == 0 && self.is(index, &["=", ";", ":"]) && token.start() > word {
                break;
            }
            if self.is(index, &["__attribute__", "__attribute"]) {
                skipped = Some(depth);
                continue;
            }
            // The code of a function, or the fields.
            if self.is(index, &["{"]) {
                if token.start() > word {
                    break;
                }
                parts.push((token.start(), "{...}".into(), has_space));
                skipped = Some(depth);
                depth += 1;
                continue;
            }
            if is_open {
                depth += 1;
            }
            if depth == 0 && self.is(index, &[","]) {
                commas.push(parts.len());
            }
            if token.start() == word || self.is(index, &OTHERS) {
                // It leaves its space to what comes after it.
                parts.push((token.start(), String::new(), has_space));
                continue;
            }
            parts.push((
                token.start(),
                self.string(token.start()..token.end()),
                has_space,
            ));
        }
        let own = parts.iter().position(|(start, ..)| *start == word)?;
        let before = commas.iter().rev().find(|comma| **comma < own).copied();
        let after = commas.iter().find(|comma| **comma > own).copied();
        let mut kept: Vec<&(usize, String, bool)> =
            parts[..after.unwrap_or(parts.len())].iter().collect();
        if let Some(before) = before {
            // Only the words that are for all the names.
            let first = commas.first().copied().unwrap_or(before);
            let is_word = |part: &&(usize, String, bool)| {
                let first = part.1.chars().next();
                first.is_none_or(|first| first.is_alphanumeric() || first == '_' || first == '{')
            };
            let words = parts[..first].iter().take_while(is_word).count();
            // `int *a, b`: without a `*`, the last word is the first name.
            let has_star = parts.get(words).is_some_and(|(_, text, _)| text == "*");
            let words = if has_star {
                words
            } else {
                words.saturating_sub(1)
            };
            kept = parts[..words]
                .iter()
                .chain(&parts[before + 1..after.unwrap_or(parts.len())])
                .collect();
        }
        let mut found = String::new();
        let mut has_space = false;
        for (_, text, is_apart) in kept {
            has_space |= is_apart;
            if text.is_empty() {
                continue;
            }
            if has_space && !found.is_empty() {
                found.push(' ');
            }
            has_space = false;
            found.push_str(text);
        }
        let cut: String = found.chars().take(MOST).collect();
        let is_cut = cut.len() < found.len();
        (!found.is_empty()).then(|| if is_cut { cut + "..." } else { found })
    }

    /// Whether a declaration makes a variable that nothing can change: `const int a`, or `char *const a`.
    pub fn is_constant(&self, range: Range<usize>, word: usize) -> bool {
        let before = self
            .from(range.start)
            .take_while(|&index| self.tokens[index].start() < word);
        let mut is_constant = false;
        for index in before {
            if self.is(index, &["*", ","]) {
                is_constant = false;
            } else if self.is(index, &["const", "constexpr"]) {
                is_constant = true;
            }
        }
        is_constant
    }

    /// Whether a place is in a comment, or in a text.
    pub fn is_in_comment(&self, offset: usize) -> bool {
        let after = self.tokens.partition_point(|token| token.start() <= offset);
        let token: Option<&Token> = after.checked_sub(1).map(|at| &self.tokens[at]);
        token.is_some_and(|token| {
            let kinds = [
                TokenKind::BlockComment,
                TokenKind::LineComment,
                TokenKind::String,
            ];
            kinds.contains(&token.kind) && offset < token.end()
        })
    }
}
