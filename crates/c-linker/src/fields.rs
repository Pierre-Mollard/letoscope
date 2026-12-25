//! The fields of the structures. They are not linked, because the type of `a` in `a->size` is not
//! known. But a file that uses a field needs the header that contains it.

use c_parser::{CFile, DeclarationKind, Source, Token, TokenKind};

/// The fields that a file uses: `size` in `a->size`, `a.size` or `.size = 1`.
pub(crate) fn used<'t>(source: &Source, tokens: &'t [Token]) -> Vec<&'t Token> {
    let mut found = Vec::new();
    let mut is_field = false;
    for token in tokens.iter().filter(|token| token.kind.is_significant()) {
        if is_field && token.kind == TokenKind::Word {
            found.push(token);
        }
        is_field = matches!(&*source.text(token), b"." | b"->");
    }
    found
}

/// The names that can be a field in the structures of a file. A few are something else, such as
/// the parameters of a pointer to a function.
pub(crate) fn declared<'f>(source: &Source, file: &'f CFile) -> Vec<&'f Token> {
    let mut found = Vec::new();
    let mut end = 0;
    for declaration in &file.declarations.list {
        let has_fields = matches!(
            declaration.kind,
            DeclarationKind::Struct | DeclarationKind::Union
        );
        // A structure can be inside another one.
        if !has_fields || !declaration.defined || declaration.range.end <= end {
            continue;
        }
        end = declaration.range.end;
        let tokens = &file.tokens;
        let first = tokens.partition_point(|token| token.start() < declaration.range.start);
        let tokens = tokens[first..].iter();
        let tokens = tokens.take_while(|token| token.start() < declaration.range.end);
        let mut previous: Option<&Token> = None;
        for token in tokens.filter(|token| token.kind.is_significant()) {
            if matches!(&*source.text(token), b";" | b"," | b"[" | b":" | b")") {
                found.extend(previous.filter(|token| token.kind == TokenKind::Word));
            }
            previous = Some(token);
        }
    }
    found
}
