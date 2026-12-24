#![doc = include_str!("../README.md")]

mod code;
mod comment;
mod condition;
mod declaration;
mod directive;
mod file;
mod file_info;
mod guard;
mod problem;
mod source;
mod token;

pub use condition::Condition;
pub use declaration::{Declaration, DeclarationKind, Declarations};
pub use directive::{Branch, BranchId, Directive, DirectiveKind, Directives, Include, Macro};
pub use file::CFile;
pub use file_info::{FileInfo, LineCounts, Skipped};
pub use guard::{BrokenGuard, BrokenGuardReason};
pub use problem::{Problem, ProblemKind};
pub use source::{Position, Source};
pub use token::{Token, TokenKind};

/// Runs the example of the API document with the tests.
#[cfg(doctest)]
#[doc = include_str!("../API.md")]
struct ApiDocument;
