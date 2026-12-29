use std::ops::Range;

use crate::code::Code;
use crate::directive::{DirectiveKind, Directives, Macro};
use crate::file::{Asked, read_file};
use crate::macros::Macros;
use crate::source::Source;
use crate::token::Token;

/// The names that only exist in a part of a file: the variables and the parameters of its functions, their labels, what
/// they define inside, and the parameters of its macros.
///
/// [`CFile`](crate::CFile) leaves them out. They are read apart, for one file at a time: reading a project costs nothing
/// more.
#[derive(Debug, Default)]
pub struct Locals {
    /// Each place where one of them is written, in the order of the file.
    pub names: Vec<LocalName>,
    /// Where a function declares something that isn't local: `extern int a;`, or `int f(void);`.
    pub global: Vec<Token>,
}

/// A local name, at one place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalName {
    pub name: Token,
    /// The offsets where it is declared, in order. Several when each side of an `#if` declares it. When a macro
    /// declares it, without having its name in its arguments, it is where this macro is used.
    pub declared: Vec<usize>,
}

impl Locals {
    /// The parameters are those of [`CFile::read_with`](crate::CFile::read_with).
    pub fn read(source: &Source, path: &str, macros: &Macros) -> Self {
        let tokens = source.tokens();
        let directives = Directives::read(source, &tokens);
        let uses = read_file(source, &tokens, &directives, path, macros, Asked::Locals).uses;
        let code = Code {
            source,
            tokens: &tokens,
        };
        let found = uses.locals;
        let global = found.global.iter();
        let global = global.map(|&start| tokens[code.index_at(start)]);
        let names = found.names.iter();
        let names = names.map(|&(start, set)| LocalName {
            name: tokens[code.index_at(start)],
            declared: found.sets[set as usize].clone(),
        });
        let mut names: Vec<_> = names.collect();
        for directive in &directives.list {
            if let DirectiveKind::Define(defined) = &directive.kind {
                names.extend(parameters(code, defined));
            }
        }
        names.retain(|one| !one.declared.is_empty());
        names.sort_by_key(|one| one.name.start());
        // A macro can write its argument several times, and each of its definitions can do something else with it.
        names.dedup_by(|next, kept| {
            let is_same = next.name.start() == kept.name.start();
            if is_same {
                kept.declared.append(&mut next.declared);
            }
            is_same
        });
        for one in &mut names {
            one.declared.sort();
            one.declared.dedup();
        }
        Self {
            names,
            global: global.collect(),
        }
    }

    /// The name at an offset.
    pub fn at(&self, offset: usize) -> Option<&LocalName> {
        let after = self.names.partition_point(|one| one.name.start() <= offset);
        let found = &self.names[after.checked_sub(1)?];
        (offset < found.name.end()).then_some(found)
    }

    /// All the places of the same thing, its declarations included. They are the same ones from any of these places.
    pub fn same_as(&self, one: &LocalName) -> Vec<&LocalName> {
        let mut declared = one.declared.clone();
        loop {
            let is_shared = |start: &usize| declared.contains(start);
            let same = self.names.iter();
            let same = same.filter(|other| other.declared.iter().any(is_shared));
            let same: Vec<_> = same.collect();
            // After an `#endif`, a name joins the declarations of all the sides.
            let mut all: Vec<_> = same.iter().flat_map(|one| &one.declared).copied().collect();
            all.sort();
            all.dedup();
            if all.len() == declared.len() {
                return same;
            }
            declared = all;
        }
    }
}

/// `a` in `#define NAME(a) (a + 1)`.
fn parameters(code: Code, defined: &Macro) -> Vec<LocalName> {
    let parameters = defined.parameters.as_deref().unwrap_or_default();
    let body: Range<usize> = defined.body.clone();
    let body = body.filter(|&index| code.is_word(index));
    let used = body.filter_map(|index| {
        let same = |parameter: &&Token| code.source.text(parameter) == code.text(index);
        let parameter = parameters.iter().find(same)?;
        Some((code.tokens[index], parameter.start()))
    });
    let own = parameters.iter().map(|&one| (one, one.start()));
    let all = own.chain(used).map(|(name, declared)| LocalName {
        name,
        declared: vec![declared],
    });
    all.collect()
}
