#![doc = include_str!("../README.md")]

mod condition;
mod fields;
mod file;
mod includes;
mod lists;
mod logic;
mod names;
mod order;
mod project;
mod uses;
mod view;

pub use file::{Declared, File, FileContent, Kind, Used};
pub use includes::{IncludeUse, Usefulness};
pub use names::NameId;
pub use project::{FileId, Place, Project};
pub use uses::{FileUse, Reference, Targets, files_using};
pub use view::{Link, LinkKind, Links, View};
