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

/// A text of the code.
pub(crate) struct Text<'t> {
    pub field: Option<&'t Token>,
    /// With its quotes.
    pub text: &'t Token,
}

/// The texts that are given alone to a field, `.name = "a"`, or to a macro outside of the functions: `MACHINE(a, "b")`.
pub(crate) fn texts<'f>(source: &Source, file: &'f CFile) -> Vec<Text<'f>> {
    let mut found = Vec::new();
    // The last tokens before this one.
    let mut before: [Option<&Token>; 3] = [None; 3];
    let (mut braces, mut parentheses) = (0usize, 0usize);
    let mut directives = file.directives.list.iter().peekable();
    let mut candidate: Option<Text> = None;
    for token in file
        .tokens
        .iter()
        .filter(|token| token.kind.is_significant())
    {
        while directives.next_if(|one| one.end <= token.start()).is_some() {}
        if directives
            .peek()
            .is_some_and(|one| one.start <= token.start())
        {
            continue;
        }
        let word = source.text(token);
        // Two texts that follow each other are only one.
        if let Some(text) = candidate.take()
            && matches!(&*word, b"," | b"}" | b")" | b";")
        {
            found.push(text);
        }
        match &*word {
            b"{" => braces += 1,
            b"}" => (braces, parentheses) = (braces.saturating_sub(1), 0),
            b"(" => parentheses += 1,
            b")" => parentheses = parentheses.saturating_sub(1),
            _ => {}
        }
        if token.kind == TokenKind::String && word.starts_with(b"\"") {
            let is =
                |at: usize, text: &[u8]| before[at].is_some_and(|one| *source.text(one) == *text);
            candidate = if is(2, b"=") && is(0, b".") {
                before[1].map(|field| Text {
                    field: Some(field),
                    text: token,
                })
            } else if braces == 0 && parentheses > 0 && (is(2, b"(") || is(2, b",")) {
                Some(Text {
                    field: None,
                    text: token,
                })
            } else {
                None
            };
        }
        before = [before[1], before[2], Some(token)];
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
