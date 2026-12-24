//! What the definition of each macro uses: the calls in `#define f(a) g(a, 1)`.

use crate::code::Code;
use crate::declaration::Declarations;
use crate::directive::{DirectiveKind, Directives, Macro};
use crate::source::Source;
use crate::token::Token;
use crate::uses::{Use, Uses};

pub(crate) fn read(source: &Source, tokens: &[Token], directives: &Directives) -> Vec<Use> {
    let code = Code { source, tokens };
    let mut found = Vec::new();
    for directive in &directives.list {
        if let DirectiveKind::Define(written) = &directive.kind {
            one(code, written, &mut found);
        }
    }
    found
}

/// The definition is read as the code of a function, whose arguments are the parameters.
fn one(code: Code, written: &Macro, found: &mut Vec<Use>) {
    let words = code
        .significant(written.body.clone())
        .filter(|&index| code.is_word(index));
    if words.count() == 0 {
        return;
    }
    let start = code.tokens[written.body.start].start;
    let end = code.tokens[written.body.end - 1].end;
    let mut text = b"void f(".to_vec();
    for (number, name) in written.parameters.iter().flatten().enumerate() {
        if number > 0 {
            text.push(b',');
        }
        let name = code.source.text(name);
        if *name != *b"..." {
            text.extend_from_slice(b"int ");
        }
        text.extend_from_slice(&name);
    }
    text.extend_from_slice(b"){");
    let shift = text.len();
    text.extend_from_slice(&code.source.bytes()[start..end]);
    text.extend_from_slice(b"\n;}");

    let source = Source::new(&text);
    let tokens = source.tokens();
    let directives = Directives::default();
    let declarations = Declarations::read(&source, &tokens, &directives);
    let uses = Uses::read(&source, &tokens, &directives, &declarations);
    let is_paste = |index: usize| code.is_in(index, &["##", "%:%:", "#", "%:"]);
    for used in uses.list {
        if used.is_local || !(shift..shift + end - start).contains(&used.name.start) {
            continue;
        }
        let at = |token: &Token| code.index_at(token.start - shift + start);
        let index = at(&used.name);
        // `a##b`: these are only parts of a name.
        let next = code.significant(index + 1..written.body.end).next();
        let previous = code.significant(written.body.start..index).next_back();
        if next.is_some_and(is_paste) || previous.is_some_and(is_paste) {
            continue;
        }
        let is_inside = |token: &&Token| token.start >= shift;
        found.push(Use {
            name: code.tokens[index],
            field: used
                .field
                .as_ref()
                .filter(is_inside)
                .map(|field| code.tokens[at(field)]),
            ..used
        });
    }
}
