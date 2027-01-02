use std::ops::Range;

use crate::condition::Condition;
use crate::directive::Directives;
use crate::file::{Asked, read_file};
use crate::macros::Macros;
use crate::problem::{Problem, ProblemKind};
use crate::source::Source;

/// Something that no compiler accepts, whatever the names mean: a `;` that is missing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mistake {
    /// Where it is seen: the last word before what is missing.
    pub range: Range<usize>,
    pub kind: MistakeKind,
    /// The offset of what comes after it.
    pub at: usize,
    /// The bracket that is not closed, or the start of what isn't finished: the `?` of `a ? b;`.
    pub open: Option<usize>,
    /// The offsets of the names that make it right if one of them is a macro that the parser doesn't know.
    pub names: Vec<usize>,
    /// When the code is there.
    pub when: Condition,
    /// In a structure, some macros end without a `;` on purpose.
    pub(crate) is_in_fields: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MistakeKind {
    /// `a = b` and the next statement.
    MissingSemicolon,
    /// `case A` or `a ? b` without its `:`.
    MissingColon,
    /// `(a b)`
    MissingOperator,
    /// `a = ;`, `f(a, )`
    MissingValue,
    /// `f(a;`
    MissingRound,
    /// `a[1;`
    MissingSquare,
    /// `f(a));`
    ExtraRound,
    /// `a->;`, `goto ;`, `int a, ;`
    MissingName,
    /// `if a)`
    MissingOpen,
    /// `do { }` without its `while`.
    MissingWhile,
    /// An `else` without its `if`.
    LoneElse,
    /// `for (a; b)`
    ShortFor,
    /// `for (a; b; c; d)`
    LongFor,
    /// `int f(int a, )`
    MissingParameter,
    /// `int f(int a int b)`, `enum { A B }`
    MissingComma,
    /// `int a, int b;`
    CommaForSemicolon,
    /// `enum { A; B }`
    SemicolonForComma,
    /// `int char a;`
    TwoTypes,
    /// `static extern int a;`
    TwoStorages,
    /// `int for;`
    KeywordForName,
    /// `int 2a;`
    NumberForName,
}

impl MistakeKind {
    /// Whether something that isn't read here, between the two places, can make it right: an `#include`, or a macro that gives
    /// nothing.
    pub(crate) fn can_be_cut(self) -> bool {
        use MistakeKind::*;
        !matches!(
            self,
            MissingSemicolon | MissingOperator | MissingRound | MissingSquare | ExtraRound
        )
    }
}

/// What is wrong in a file, read alone with the macros of its project.
#[derive(Debug, Default)]
pub struct Mistakes {
    /// In the order of the file.
    pub list: Vec<Mistake>,
    /// What the parser could not read.
    pub problems: Vec<Problem>,
}

impl Mistakes {
    /// The parameters are those of [`CFile::read_with`](crate::CFile::read_with).
    pub fn read(source: &Source, path: &str, macros: &Macros) -> Self {
        let tokens = source.tokens();
        let directives = Directives::read(source, &tokens);
        let found = read_file(source, &tokens, &directives, path, macros, Asked::Mistakes);
        let mut list = found.uses.mistakes;
        list.sort_by_key(|one| (one.range.start, one.kind));
        list.dedup_by(|next, kept| next.range == kept.range);
        // `a =`, then an `#include` that gives the value.
        let is_cut = |one: &Mistake| {
            let start = one.open.unwrap_or(one.range.end);
            let mut between = directives.list.iter();
            between.any(|directive| (start..one.at).contains(&directive.start))
        };
        list.retain(|one| !one.kind.can_be_cut() || !is_cut(one));
        // When the braces are wrong, nobody knows which `if` an `else` is for.
        let mut all = found
            .uses
            .problems
            .iter()
            .chain(&found.declarations.problems);
        let is_unbalanced = all.any(|one| {
            matches!(
                one.kind,
                ProblemKind::UnexpectedClosing | ProblemKind::BraceNeverClosed
            )
        });
        let is_of_statements =
            |one: &Mistake| matches!(one.kind, MistakeKind::LoneElse | MistakeKind::MissingWhile);
        list.retain(|one| !is_unbalanced || !is_of_statements(one));
        for one in &mut list {
            one.when = directives.condition_at(one.range.start);
        }
        let mut problems = directives.problems;
        problems.extend(found.declarations.problems);
        problems.extend(found.uses.problems);
        problems.sort_by_key(|problem| problem.offset);
        Self { list, problems }
    }
}
