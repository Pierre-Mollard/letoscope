#![doc = include_str!("../README.md")]

mod apart;
mod condition;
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
mod uses;
mod view;

pub use file::{Declared, File, FileContent, Kind, TextHash, Used};
pub use given::GivenMacro;
pub use includes::{IncludeUse, Usefulness};
pub use names::NameId;
pub use programs::{Part, Program};
pub use project::{FileId, Kept, Place, Project};
pub use uses::{FileUse, Reference, Targets, files_using};
pub use view::{Link, LinkKind, Links, View};
