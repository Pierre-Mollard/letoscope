use std::fmt;
use std::ops::Range;

/// Something in a file that the parser could not read correctly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub offset: usize,
    pub kind: ProblemKind,
    /// The code that was left out because of it. `None` when everything was still used.
    pub skipped: Option<Range<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProblemKind {
    // In the directives.
    UnknownDirective,
    MissingName,
    InvalidParameters,
    InvalidCondition,
    WithoutIf,
    AfterElse,
    IfNeverClosed,

    // In the declarations.
    NotUnderstood,
    /// Usually because a brace before it was not matched correctly.
    StatementOutsideFunction,
    BraceNeverClosed,
    UnexpectedClosing,
    /// Only some of the paths through the `#if` of a declaration were followed.
    TooManyVariants,

    // In the macros.
    /// A macro used outside the functions, that nothing in the project defines. It is only
    /// reported when the macros of the project are given.
    UnknownMacro,
    /// With its definition, the code can't be read: it was read as it is written.
    MacroNotUnderstood,
}

impl fmt::Display for ProblemKind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownDirective => "unknown directive",
            Self::MissingName => "the name is missing",
            Self::InvalidParameters => "invalid macro parameters",
            Self::InvalidCondition => "invalid condition",
            Self::WithoutIf => "no #if before it",
            Self::AfterElse => "comes after an #else",
            Self::IfNeverClosed => "#if never closed",
            Self::NotUnderstood => "declaration not understood",
            Self::StatementOutsideFunction => "statement outside a function",
            Self::BraceNeverClosed => "brace never closed",
            Self::UnexpectedClosing => "unexpected closing",
            Self::TooManyVariants => "too many #if inside one declaration",
            Self::UnknownMacro => "macro without a definition",
            Self::MacroNotUnderstood => "macro not understood",
        })
    }
}
