#![doc = include_str!("../README.md")]

mod apart;
pub mod arguments;
mod condition;
mod elsewhere;
mod expression;
mod fields;
mod file;
mod folders;
mod given;
mod includes;
pub mod kept;
mod lists;
mod logic;
mod names;
mod order;
pub mod pointers;
mod programs;
mod project;
mod reading;
mod saved;
mod selected;
pub mod structures;
pub mod system;
pub mod types;
mod uses;
mod view;
pub mod words;

pub use elsewhere::{OtherFile, OtherKind, OtherName, OtherPlace};
pub use file::{Declared, File, FileContent, Kind, TextHash, Used};
pub use given::GivenMacro;
pub use includes::{IncludeUse, Usefulness};
pub use logic::can_be_true;
pub use names::NameId;
pub use programs::{Part, Program};
pub use project::{AllFiles, FileId, Kept, Place, Project};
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
