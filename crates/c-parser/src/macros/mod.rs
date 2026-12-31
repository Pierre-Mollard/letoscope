//! Reads the code that is hidden by macros, from the definitions of these macros.
//!
//! - `definition` is what is written after `#define`.
//! - `local` has the macros of one file, and their places.
//! - `lookup` finds the definitions that apply at a place.
//! - `summary` says what a definition does: its `shape`, and how it uses each argument.
//! - `stored` finds the macros that put an argument in a structure.
//! - `expand` replaces macros in a list of tokens, and `replace` in a file. When a macro has
//!   several definitions, they become the sides of an `#if`, so all of them are read.
//! - `recent` keeps the last results, for the files that take a long time.
//! - The new `text` is read like any other file.
//! - `restore` puts what was found back at its place in the original file.

mod compare;
mod definition;
mod definition_uses;
mod expand;
mod local;
mod lookup;
mod recent;
mod replace;
mod restore;
mod shape;
mod shared;
mod stored;
mod summary;
mod text;

pub use compare::Comparison;
pub(crate) use definition_uses::read as definition_uses;
pub(crate) use local::starts_condition;
pub use shared::{Changes, Macros};
pub(crate) use text::CHOICE;

use crate::declaration::{DeclarationKind, Declarations};
use crate::directive::Directives;
use crate::file::{Asked, read_code};
use crate::headers::Includes;
use crate::mistake::MistakeKind;
use crate::problem::{Problem, ProblemKind};
use crate::source::Source;
use crate::token::Token;
use crate::types::{Definitions, Reader};
use crate::uses::Uses;
use local::Local;
use lookup::{Lookup, View};
use replace::{Replacer, Wrong};

/// How many times a file is read again, to find the macros that can't be replaced.
const PASSES: usize = 10;

/// After these ones, more macros are left as they are written each time.
const PRECISE_PASSES: usize = 6;

/// Everything known about a file before its macros are looked at.
pub(crate) struct Read<'s, 'a> {
    pub source: &'s Source<'a>,
    pub tokens: &'s [Token],
    pub directives: &'s Directives,
    pub declarations: Declarations,
    pub uses: Uses,
    /// The types of the text without macros.
    pub definitions: Option<Definitions>,
    pub asked: Asked,
}

/// Reads the file again with its macros replaced. When there is nothing to replace, the first
/// reading is kept.
pub(crate) fn read(
    mut first: Read,
    includes: &Includes,
    macros: &Macros,
) -> (Declarations, Uses, Option<Definitions>) {
    let local = Local::read(&first, &includes.path);
    let seen = macros.headers().seen_from(includes);
    let view = View {
        local: &local,
        seen: &seen,
        id: macros.headers().find(&includes.path),
    };
    let lookup = Lookup::new(macros, Some(view));
    let replacer = Replacer::new(&first, lookup, &local);
    let mut wrong = Wrong::default();
    let mut has_looked_before = false;
    // A definition can make the code around it impossible to read: these macros are then left as
    // they are written. Usually once is enough.
    for pass in 0..PASSES {
        let Some(replaced) = replacer.replace_once(&includes.path, &wrong, &macros.recent) else {
            break;
        };
        let can_have_unknowns = macros.has_templates || first.source.is_template();
        let source = Source::made(&replaced.text.bytes, can_have_unknowns);
        let tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let (declarations, uses) = read_code(&source, &tokens, &directives, first.asked);
        let mut calls =
            replaced.calls_with_problems(&declarations.problems, &first.declarations.problems);
        calls.extend(replaced.calls_with_problems(&uses.problems, &first.uses.problems));
        calls.retain(|call| !wrong.refused.contains(call));
        if calls.is_empty() {
            if first.asked == Asked::Types {
                let reader = Reader::new(&source, &tokens, &directives, &uses);
                first.definitions = Some(reader.definitions());
            }
            restore::restore(&replaced, &tokens, declarations, uses, &mut first);
            break;
        }
        // One macro at a time is precise, but some functions have many of them.
        if pass >= PRECISE_PASSES {
            replaced.add_similar(&mut calls, &first);
            wrong.refused.extend(calls);
            continue;
        }
        // A bad guess is enough to make those around it look wrong.
        let guesses = calls.iter().filter(|call| replaced.guesses.contains(call));
        let before = wrong.guesses.len();
        wrong.guesses.extend(guesses);
        if wrong.guesses.len() > before {
            continue;
        }
        // It can also be just before them.
        if !std::mem::replace(&mut has_looked_before, true)
            && let Some(guess) = replaced.guess_before(&calls)
        {
            wrong.guesses.insert(guess);
            continue;
        }
        wrong.refused.extend(calls);
    }
    for mistake in &mut first.uses.mistakes {
        // `MACRO(return a)`, `MACRO(a, ==, b)`: what it does with its arguments counts.
        let is_around = mistake.open.is_some() || mistake.kind == MistakeKind::MissingValue;
        let after = mistake.at;
        mistake.names.retain(|&name| {
            let is_value = !is_around && replacer.is_value(name, name == after);
            wrong.refused.contains(&name) || !is_value
        });
    }
    let has_project = !macros.headers().is_empty();
    add_problems(&mut first, &replacer, wrong, has_project);
    (first.declarations, first.uses, first.definitions)
}

/// Reports the macros used outside the functions that say nothing, and all those that were left as
/// they are written because of a problem.
fn add_problems<'l, 's, 'a: 'l>(
    first: &mut Read<'s, 'a>,
    replacer: &Replacer<'l, 's, 'a>,
    mut wrong: Wrong,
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
            let is_known = !has_project || replacer.is_known(&name, &wrong);
            let is_refused = wrong.refused.remove(&name.start())
                || replacer.is_too_long(name.start())
                || (!is_known && wrong.guesses.contains(&name.start()));
            if is_refused {
                let kind = ProblemKind::MacroNotUnderstood;
                declarations.problems.push(problem(name.start(), kind));
            } else if !is_known {
                let kind = ProblemKind::UnknownMacro;
                declarations.problems.push(problem(name.start(), kind));
            }
        }
    }
    declarations.problems.sort_by_key(|problem| problem.offset);
    let refused = wrong.refused.into_iter();
    let refused = refused.map(|offset| problem(offset, ProblemKind::MacroNotUnderstood));
    first.uses.problems.extend(refused);
    first.uses.problems.sort_by_key(|problem| problem.offset);
}
