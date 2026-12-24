//! Reads the code that is hidden by macros, from the definitions of these macros.
//!
//! - `definition` is what is written after `#define`.
//! - `headers` says which headers a file can see.
//! - `local` has the macros of one file, and their places.
//! - `lookup` finds the definitions that apply at a place.
//! - `summary` says what a definition does: its `shape`, and how it uses each argument.
//! - `expand` replaces macros in a list of tokens, and `replace` in a file. When a macro has
//!   several definitions, they become the sides of an `#if`, so all of them are read.
//! - The new `text` is read like any other file.
//! - `restore` puts what was found back at its place in the original file.

mod definition;
mod definition_uses;
mod expand;
mod headers;
mod local;
mod lookup;
mod replace;
mod restore;
mod shape;
mod summary;
mod text;

pub(crate) use definition_uses::read as definition_uses;

use crate::code::Code;
use crate::declaration::{DeclarationKind, Declarations};
use crate::directive::Directives;
use crate::file::read_code;
use crate::hash::{HashMap, HashSet};
use crate::problem::{Problem, ProblemKind};
use crate::source::Source;
use crate::token::Token;
use crate::uses::Uses;
use headers::{File, Graph, HeaderId};
use local::Local;
use lookup::{Lookup, Shared, View};
use replace::Replacer;
use text::Context;

/// The macros of a project that can be needed to read its files.
///
/// Give it all the headers. The macros of a `.c` file are only known in this file, and the parser
/// finds them alone.
#[derive(Debug, Default)]
pub struct Macros {
    headers: Graph,
    definitions: HashMap<Box<[u8]>, Vec<Shared>>,
    /// The functions that the headers declare, and where. The same name can be a macro under some
    /// conditions and a function under others.
    functions: HashMap<Box<[u8]>, Vec<HeaderId>>,
}

impl Macros {
    /// Adds the macros of a header. Those that it removes with `#undef` are only used for the
    /// files that it includes before.
    ///
    /// The path is only used to find which files include it. It has to start from the same folder
    /// for all the files.
    pub fn add(&mut self, path: &str, header: &Source) {
        let tokens = header.tokens();
        let directives = Directives::read(header, &tokens);
        let declarations = Declarations::read(header, &tokens, &directives);
        let code = Code {
            source: header,
            tokens: &tokens,
        };
        let id = self.headers.len();
        let file = File::read(path, header, &directives);
        self.headers.push(file);
        for (name, definitions) in Local::shared(code, &directives, Context::Header(id)) {
            if definitions.is_empty() {
                continue;
            }
            match self.definitions.get_mut(&*name) {
                Some(known) => known.extend(definitions),
                None => _ = self.definitions.insert(name.into(), definitions),
            }
        }
        for declaration in &declarations.list {
            if let Some(name) = &declaration.name
                && declaration.kind == DeclarationKind::Function
                && !declaration.can_be_macro(code)
            {
                let known = self.functions.entry(header.text(name).into()).or_default();
                if known.last() != Some(&id) {
                    known.push(id);
                }
            }
        }
    }

    /// Adds everything that another one contains.
    pub fn join(&mut self, other: Self) {
        let first = self.headers.len();
        self.headers.join(other.headers);
        for (name, ids) in other.functions {
            let known = self.functions.entry(name).or_default();
            known.extend(ids.into_iter().map(|id| first + id));
        }
        for (name, definitions) in other.definitions {
            let known = self.definitions.entry(name).or_default();
            known.extend(definitions.into_iter().map(|mut shared| {
                if let Context::Header(id) = &mut shared.definition.context {
                    *id += first;
                }
                Shared::new(shared.definition, shared.scope)
            }));
        }
    }
}

/// Everything known about a file before its macros are looked at.
pub(crate) struct Read<'s, 'a> {
    pub source: &'s Source<'a>,
    pub tokens: &'s [Token],
    pub directives: &'s Directives,
    pub declarations: Declarations,
    pub uses: Uses,
}

/// Reads the file again with its macros replaced. When there is nothing to replace, the first
/// reading is kept.
pub(crate) fn read(mut first: Read, path: &str, macros: &Macros) -> (Declarations, Uses) {
    let local = Local::read(&first);
    let file = File::read(path, first.source, first.directives);
    let seen = macros.headers.seen_from(&file);
    let view = View {
        local: &local,
        seen: &seen,
        id: macros.headers.find_path(path),
    };
    let lookup = Lookup::new(macros, Some(view));
    let replacer = Replacer::new(&first, lookup, &local);
    let mut refused = HashSet::default();
    // A definition can make the code around it impossible to read: these macros are then left as
    // they are written. Usually once is enough.
    for _ in 0..4 {
        let Some(replaced) = replacer.replace(&refused) else {
            break;
        };
        let source = Source::new(&replaced.text.bytes);
        let tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let (declarations, uses) = read_code(&source, &tokens, &directives);
        let mut wrong = replaced.calls_with_problems(&declarations.problems, &first.declarations);
        wrong.extend(replaced.calls_with_problems(&uses.problems, &first.declarations));
        wrong.retain(|call| !refused.contains(call));
        wrong.sort();
        wrong.dedup();
        if wrong.is_empty() {
            restore::restore(&replaced, &tokens, declarations, uses, &mut first);
            break;
        }
        refused.extend(wrong);
    }
    let has_project = !macros.headers.is_empty();
    add_problems(&mut first, &replacer, refused, has_project);
    (first.declarations, first.uses)
}

/// Reports the macros used outside the functions that say nothing, and all those that were left as
/// they are written because of a problem.
fn add_problems<'l, 's, 'a: 'l>(
    first: &mut Read<'s, 'a>,
    replacer: &Replacer<'l, 's, 'a>,
    mut refused: HashSet<usize>,
    has_project: bool,
) {
    let problem = |offset, kind| Problem {
        offset,
        kind,
        skipped: None,
    };
    let declarations = &mut first.declarations;
    for declaration in &declarations.list {
        if declaration.kind == DeclarationKind::MacroUse
            && let Some(name) = declaration.name
        {
            let is_refused = refused.remove(&name.start()) || replacer.is_too_long(name.start());
            if is_refused {
                let kind = ProblemKind::MacroNotUnderstood;
                declarations.problems.push(problem(name.start(), kind));
            } else if has_project && !replacer.is_known(&name) {
                let kind = ProblemKind::UnknownMacro;
                declarations.problems.push(problem(name.start(), kind));
            }
        }
    }
    declarations.problems.sort_by_key(|problem| problem.offset);
    let refused = refused.into_iter();
    let refused = refused.map(|offset| problem(offset, ProblemKind::MacroNotUnderstood));
    first.uses.problems.extend(refused);
    first.uses.problems.sort_by_key(|problem| problem.offset);
}
