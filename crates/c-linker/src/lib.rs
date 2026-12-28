#![doc = include_str!("../README.md")]

mod apart;
mod condition;
mod expression;
mod fields;
mod file;
mod folders;
mod given;
mod includes;
mod lists;
mod logic;
mod names;
mod order;
mod programs;
mod project;
mod saved;
mod selected;
mod uses;
mod view;

pub use file::{Declared, File, FileContent, Kind, TextHash, Used};
pub use given::GivenMacro;
pub use includes::{IncludeUse, Usefulness};
pub use names::NameId;
pub use programs::{Part, Program};
pub use project::{FileId, Kept, Place, Project};
pub use saved::SavedProject;
pub use selected::{GivenBuild, Selected, Values};
pub use uses::{FileUse, Reference, Targets, files_using};
pub use view::{Link, LinkKind, Links, View};

/// The value of an expression without any name, such as `(1 << 3) + 2`.
pub fn constant(text: &str) -> Option<i64> {
    expression::constant(text)
}

/// Whether a condition can be true in some build, from what its tests say of each other.
pub fn is_possible(condition: &c_parser::Condition) -> bool {
    logic::can_be_true(&[condition], &[])
}
