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
mod locals;
mod macros;
mod mark;
mod names;
mod problem;
mod search_path;
mod source;
mod system;
mod template;
mod token;
mod types;
mod uses;

pub use comment::comment_of;
pub use condition::Condition;
pub use cursor::{
    Cursor, CursorKind, Expected, OpenCall, OpenSwitch, Other, Purpose, PurposeKind, VisibleName,
};
pub use declaration::{Declaration, DeclarationKind, Declarations};
pub use directive::{Branch, BranchId, Directive, DirectiveKind, Directives, Include, Macro};
pub use file::CFile;
pub use file_info::{FileInfo, LineCounts, Skipped};
pub use guard::{BrokenGuard, BrokenGuardReason};
pub use headers::{
    Always, Candidates, HeaderId, Headers, IncludedFiles, IncludedPath, Includes, Seen,
};
pub use locals::{LocalName, Locals};
pub use macros::{Changes, Comparison, Macros};
pub use problem::{Problem, ProblemKind};
pub use search_path::{BuildWhen, InFolder, InWay, ReadWhen, SearchFolder, SearchPath};
pub use source::{Position, Source};
pub use template::{is_header, is_template};
pub use token::{Token, TokenKind};
pub use types::{
    Argument, Base, Derived, Expression, Field, FieldOf, FieldUse, MacroValue, Structure, Type,
    TypedName, Types, Written,
};
pub use uses::{Use, UseKind, Uses};

/// Runs the example of the API document with the tests.
#[cfg(doctest)]
#[doc = include_str!("../API.md")]
struct ApiDocument;
