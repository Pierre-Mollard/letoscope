//! Where something is used, only to count it.

use c_parser::Condition;

use crate::Code;
use crate::uses::{Search, uses};

/// The uses of something, cut into files as [`Search`].
pub struct ReachSearch<'p> {
    code: Code<'p>,
    search: Search<'p>,
}

/// The uses of one file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileReach {
    pub path: String,
    pub uses: usize,
    /// The condition of each use that isn't always there.
    pub conditions: Vec<String>,
}

/// The uses of what is at a place. `None` when there is no name.
pub fn reach<'p>(
    code: &Code<'p>,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<ReachSearch<'p>> {
    let search = uses(code, path, text, offset)?;
    Some(ReachSearch {
        code: *code,
        search,
    })
}

impl ReachSearch<'_> {
    pub fn count(&self) -> usize {
        self.search.count()
    }

    pub fn in_file(&self, number: usize) -> FileReach {
        let project = self.code.project;
        let (path, found) = self.search.in_file(number);
        let file = project.find_file(path);
        let uses = found.list.iter().filter(|one| !one.is_declaration);
        let mut reach = FileReach {
            path: path.to_owned(),
            ..FileReach::default()
        };
        for one in uses {
            reach.uses += 1;
            let when = file.map(|file| project.condition_at(file, one.word.start));
            let when = when.filter(|when| **when != Condition::Always);
            reach.conditions.extend(when.map(ToString::to_string));
        }
        reach
    }
}
