//! Words that belong to C now, used as ordinary names in older code: `int inline;`, `bool = 1;`.
//!
//! Which version of C a file uses is not known: the words around each one say what it is.

use crate::mark::Mark;
use crate::source::Source;
use crate::token::{Token, TokenKind};

/// The words that were added to C after 1978, by its standards or by GNU, with a number for each.
fn number(word: &[u8]) -> Option<usize> {
    Some(match word {
        b"alignas" => 0,
        b"alignof" => 1,
        b"asm" => 2,
        b"bool" => 3,
        b"const" => 4,
        b"constexpr" => 5,
        b"inline" => 6,
        b"noreturn" => 7,
        b"restrict" => 8,
        b"signed" => 9,
        b"static_assert" => 10,
        b"thread_local" => 11,
        b"typeof" => 12,
        b"typeof_unqual" => 13,
        b"volatile" => 14,
        // All of them: they are only names in `typedef float _Float32;`, where the file defines
        // them for the compilers that don't know them.
        b"_Float16" | b"_Float32" | b"_Float64" | b"_Float128" | b"_Float32x" | b"_Float64x"
        | b"__float80" | b"__float128" | b"_Decimal32" | b"_Decimal64" | b"_Decimal128" => 15,
        _ => return None,
    })
}

const COUNT: usize = 16;

/// Whether `number` can know the word. `int`, `char`, `struct`... are most of the keywords: this
/// is enough to leave them out.
#[inline]
pub(crate) fn looks_newer(word: &[u8]) -> bool {
    matches!(
        (word[0], word.len()),
        (b'a', 3 | 7)
            | (b'b', 4)
            | (b'c', 5 | 9)
            | (b'i', 6)
            | (b'n' | b'r' | b'v', 8)
            | (b's', 6 | 13)
            | (b't', 6 | 12 | 13)
    ) || matches!(word, [b'_', b'F' | b'D', ..] | [b'_', b'_', b'f', ..])
}

/// How a word is used at one place.
#[derive(PartialEq)]
enum Role {
    /// It can only be a name.
    Name,
    /// It is probably what C says.
    Keyword,
    Unclear,
}

/// Forgets what C says about these words where they are only names. `places` are the indexes of the
/// words that look like one of them.
pub(crate) fn restore(source: &Source, tokens: &mut [Token], places: &[usize]) {
    let mut found: Vec<(usize, usize, Role)> = Vec::new();
    let mut has_name = [false; COUNT];
    let mut has_keyword = [false; COUNT];
    for &at in places {
        if can_be_name(tokens[at].mark())
            && let Some(word) = number(&source.text(&tokens[at]))
        {
            let role = role(source, tokens, at);
            has_name[word] |= role == Role::Name;
            has_keyword[word] |= role == Role::Keyword;
            // Most words are what C says: they don't have to be kept.
            if role != Role::Keyword {
                found.push((at, word, role));
            }
        }
    }
    for (at, word, role) in found {
        // It is the same thing in the whole file, unless something shows that it isn't.
        if role == Role::Name || (has_name[word] && !has_keyword[word]) {
            tokens[at].forget_mark();
        }
    }
}

fn can_be_name(mark: Mark) -> bool {
    use Mark::*;
    matches!(
        mark,
        Type | Storage
            | Qualifier
            | TypeOf
            | Attribute
            | AlignAs
            | AlignOf
            | LoneAttribute
            | Assert
    )
}

fn role(source: &Source, tokens: &[Token], at: usize) -> Role {
    let is_code = |index: &usize| tokens[*index].kind.is_significant();
    let next = (at + 1..tokens.len()).find(is_code);
    let next = next.map(|index| &tokens[index]);
    let text = |token: Option<&Token>| token.map(|token| source.text(token)).unwrap_or_default();
    let after = text(next);
    let word = source.text(&tokens[at]);
    let is_rare = matches!(&*word, b"const" | b"signed" | b"volatile");
    if is_rare && *after != *b"(" {
        return Role::Keyword;
    }
    let previous = (0..at).rev().find(is_code).map(|index| &tokens[index]);
    let before = text(previous);
    let mark_before = previous.map_or(Mark::None, |token| token.mark());

    if mark_before == Mark::Access {
        return Role::Name;
    }
    // These are nearly always what C says, but `const(a, b)` can be a call.
    if is_rare {
        let is_start = matches!(&*before, b"" | b";" | b"{" | b"}" | b"=");
        return if is_start { Role::Name } else { Role::Keyword };
    }
    // `int bool`, `struct inline`, but not `int inline f(void)`.
    let is_after_type = matches!(mark_before, Mark::Type | Mark::Tag);
    if word[0] == b'_' {
        // `typedef struct { float a; } _Float32;`
        let is_defined = *after == *b";" && (is_after_type || *before == *b"}");
        return if is_defined {
            Role::Name
        } else {
            Role::Keyword
        };
    }
    // The name of a macro says nothing about the rest of the file.
    if matches!(
        &*before,
        b"define" | b"undef" | b"ifdef" | b"ifndef" | b"defined"
    ) {
        return Role::Unclear;
    }
    match &*after {
        b"=" | b"==" | b"!=" | b"+=" | b"-=" | b"|=" | b"&=" | b"++" | b"--" | b"+" | b"-"
        | b"/" | b"%" | b"&&" | b"||" | b"<" | b">" | b"<=" | b">=" | b"?" | b"->" | b"." => {
            Role::Name
        }
        b";" if mark_before != Mark::Storage => Role::Name,
        b"," | b")" | b"[" | b":" if is_after_type => Role::Name,
        b"(" if matches!(&*word, b"inline" | b"constexpr" | b"noreturn") => Role::Name,
        // `int alignas(8) a;`
        b"(" if is_after_type && !matches!(&*word, b"bool" | b"alignas") => Role::Name,
        // `a = bool * 2;`
        b"*" if matches!(
            &*before,
            b"=" | b"return"
                | b"+"
                | b"-"
                | b"/"
                | b"%"
                | b"<"
                | b">"
                | b"["
                | b"?"
                | b"&&"
                | b"||"
        ) =>
        {
            Role::Name
        }
        b"*" => Role::Keyword,
        _ if next.is_some_and(|next| next.kind == TokenKind::Word) => Role::Keyword,
        _ => Role::Unclear,
    }
}
