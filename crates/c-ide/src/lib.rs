#![doc = include_str!("../README.md")]

mod at;
mod cache;
mod complete;
mod definition;
mod field;
mod hover;
mod include;
mod local;
mod matching;
mod names;
mod system;
mod text;
mod types;
mod uses;

pub use cache::Cache;
pub use complete::{Proposal, ProposalKind, ProposalPlace, Proposals, complete};
pub use definition::{Definitions, Place, Sure, definition};
pub use field::fields_of_file;
pub use hover::{Hover, Shown, hover};
pub use include::AddedInclude;
pub use system::{Framework, System};
pub use uses::{FileUses, Search, Use, uses};

use std::sync::Arc;

use c_linker::{FileId, Project};

/// Gives the text of a file, as its project knows it, from its path.
pub type Read<'r> = &'r (dyn Fn(&str) -> Option<Arc<[u8]>> + Sync);

/// The code that the questions are about.
#[derive(Clone, Copy)]
pub struct Code<'p> {
    pub project: &'p Project,
    /// The headers of the system, when they are known.
    pub system: Option<System<'p>>,
    pub read: Read<'p>,
    /// What the last questions about this project have read. Without it, each question reads it again.
    pub cache: Option<&'p Cache>,
}

/// A file, and the code around it.
struct Around<'p> {
    code: Code<'p>,
    file: FileId,
    /// It is a header of the system: `code` is then the one of the system.
    is_system: bool,
}

impl<'p> Code<'p> {
    /// Whether a file is one of those that are read, or a header of the system that the project needs.
    pub fn has_file(&self, path: &str) -> bool {
        self.around(path).is_some()
    }

    fn around(&self, path: &str) -> Option<Around<'p>> {
        let own = |code: Self, is_system| {
            let file = code.project.find_file(path)?;
            Some(Around {
                code,
                file,
                is_system,
            })
        };
        own(*self, false).or_else(|| {
            let project = self.system?.project;
            // The files don't have the same numbers there.
            let cache = None;
            own(
                Self {
                    project,
                    cache,
                    ..*self
                },
                true,
            )
        })
    }
}
