//! What the definition of each macro uses: the calls in `#define f(a) g(a, 1)`.

use crate::code::Code;
use crate::directive::{DirectiveKind, Directives, Macro};
use crate::file::{Asked, read_code};
use crate::source::Source;
use crate::token::Token;
use crate::uses::{Use, UseKind};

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
    let start = code.tokens[written.body.start].start();
    let end = code.tokens[written.body.end - 1].end();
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
    if is_product(code, written) {
        text.extend_from_slice(b"return ");
    }
    let shift = text.len();
    text.extend_from_slice(&code.source.bytes()[start..end]);
    glue(code, written, &mut text[shift..]);
    text.extend_from_slice(b"\n;}");

    let source = Source::made(&text, code.source.is_template());
    let tokens = source.tokens();
    let directives = Directives::default();
    let (_, uses) = read_code(&source, &tokens, &directives, Asked::Nothing);
    let is_parameter = |token: &Token| {
        let name = code.source.text(token);
        let mut parameters = written.parameters.iter().flatten();
        parameters.any(|parameter| code.source.text(parameter) == name)
    };
    for used in uses.list {
        if used.is_local || !(shift..shift + end - start).contains(&used.name.start()) {
            continue;
        }
        let at = |token: &Token| code.index_at(token.start() - shift + start);
        let index = at(&used.name);
        // `a##b`: these are only parts of a name.
        let is_paste = |index: usize| is_paste(code, index);
        let next = code.significant(index + 1..written.body.end).next();
        let previous = code.significant(written.body.start..index).next_back();
        let is_part = [previous, next].into_iter().flatten().any(is_paste);
        // In `#define FAST inline`, the end of the line makes it look like a name.
        let is_keyword = used.kind == UseKind::Value && code.mark(index).is_keyword();
        if is_part || is_keyword || is_parameter(&code.tokens[index]) {
            continue;
        }
        found.push(Use {
            name: code.tokens[index],
            field: used
                .field
                .map(|field| code.tokens[at(&field)])
                .filter(|field| !is_parameter(field)),
            ..used
        });
    }
}

/// Whether it is like `BANK_##n * SIZE`, which isn't the declaration of a pointer.
fn is_product(code: Code, written: &Macro) -> bool {
    let tokens: Vec<_> = code.significant(written.body.clone()).collect();
    let is_glue = |at: usize| {
        let operator = tokens.get(at);
        operator.is_some_and(|&operator| code.is_in(operator, &["##", "%:%:"]))
    };
    let mut after = 1;
    while is_glue(after) {
        after += 2;
    }
    after > 1
        && tokens.get(after).is_some_and(|&star| code.is(star, "*"))
        && !tokens
            .iter()
            .any(|&index| code.is_in(index, &["=", ";", "{"]))
}

fn is_paste(code: Code, index: usize) -> bool {
    code.is_in(index, &["##", "%:%:", "#", "%:"])
}

/// Makes one word of `do_##name`, of the same length: the names after it keep their place.
fn glue(code: Code, written: &Macro, text: &mut [u8]) {
    let tokens: Vec<_> = code.significant(written.body.clone()).collect();
    let start = code.tokens[written.body.start].start();
    // The last part of a word that is already joined, such as the number in `a##1##b`.
    let mut joined = None;
    for (at, &operator) in tokens.iter().enumerate() {
        if !is_paste(code, operator) {
            continue;
        }
        let mut range = code.tokens[operator].start()..code.tokens[operator].end();
        let mut filling = b' ';
        if let Some(before) = at.checked_sub(1)
            && let Some(&after) = tokens.get(at + 1)
            && code.is_in(operator, &["##", "%:%:"])
            && (code.is_word(tokens[before]) || joined == Some(tokens[before]))
            && code.tokens[after].kind.is_word_part()
        {
            joined = Some(after);
            range = code.tokens[tokens[before]].end()..code.tokens[after].start();
            filling = b'_';
        }
        text[range.start - start..range.end - start].fill(filling);
    }
}
