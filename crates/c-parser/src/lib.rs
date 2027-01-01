#![doc = include_str!("../README.md")]

mod code;
mod comment;
mod condition;
mod cursor;
mod declaration;
mod directive;
mod file;
mod file_info;
mod guard;
mod hash;
mod headers;
mod kept;
mod locals;
mod macros;
mod mark;
mod mistake;
mod names;
mod problem;
mod saved;
mod search_path;
mod source;
mod system;
mod template;
mod threads;
mod token;
mod types;
mod uses;

pub use comment::{comment_before, comment_of, comment_text};
pub use condition::Condition;
pub use cursor::{
    Cursor, CursorKind, Expected, OpenCall, OpenSwitch, Other, Purpose, PurposeKind, VisibleName,
};
pub use declaration::{Declaration, DeclarationKind, Declarations, Fragment};
pub use directive::{Branch, BranchId, Directive, DirectiveKind, Directives, Include, Macro};
pub use file::CFile;
pub use file_info::{FileInfo, LineCounts, Skipped};
pub use guard::{BrokenGuard, BrokenGuardReason};
pub use headers::{
    Always, Candidates, FoundByPath, GivenIncludes, HeaderId, Headers, IncludedFiles, IncludedPath,
    Includes, NamedPath, Seen,
};
pub use locals::{LocalName, Locals};
pub use macros::{Changes, Comparison, Macros};
/// Whether a word is reserved by C.
pub fn is_keyword(word: &str) -> bool {
    let mark = mark::Mark::of_word(word.as_bytes());
    mark.is_keyword() || !matches!(mark, mark::Mark::None)
}

pub use mistake::{Mistake, MistakeKind, Mistakes};
pub use problem::{Problem, ProblemKind};
pub use saved::Saved;
pub use search_path::{
    BuildWhen, ChosenHeader, InFolder, InWay, PathChoices, ReadWhen, SearchFolder, SearchPath,
    SearchPaths,
};
pub use source::{Position, Source};
pub use template::{header_name, is_header, is_template};
pub use token::{Token, TokenKind};
pub use types::{
    Argument, Base, Block, Derived, Expression, Field, FieldOf, FieldUse, MacroValue, Placed,
    PlacedIn, Structure, Type, TypedName, Types, Written,
};
pub use uses::{Use, UseKind, Uses};

/// Runs the example of the API document with the tests.
#[cfg(doctest)]
#[doc = include_str!("../API.md")]
struct ApiDocument;
