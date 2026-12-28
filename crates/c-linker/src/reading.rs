//! What the compiler has already read, when it reads a header.

use std::collections::HashSet;

use c_parser::Condition;

use crate::project::{FileId, Project};
use crate::system::value;

impl Project {
    /// The headers that an `#include` can be, in the order of the file. With `only_sure`, without the ones that some builds don't
    /// have.
    fn included_in_order(
        &self,
        file: FileId,
        only_sure: bool,
    ) -> impl DoubleEndedIterator<Item = FileId> {
        let all = self.file(file).included.iter().filter(move |one| {
            let when = self.get_condition(one.condition);
            !only_sure || *when == Condition::Always || value(when) == Some(true)
        });
        let headers = all.flat_map(|one| one.possible.headers.iter());
        headers.filter_map(|&header| self.file_of(header))
    }

    /// Whether a source file starts with this header: it doesn't need anything before it.
    pub fn is_first_somewhere(&self, header: FileId) -> bool {
        let is_first = |file| self.included_in_order(file, false).next() == Some(header);
        let mut files = self.files();
        files.any(|file| self.included_by(file).is_empty() && is_first(file))
    }

    /// The headers that a file includes, directly or not, each time that it is compiled here.
    pub fn surely_seen_from(&self, file: FileId) -> HashSet<FileId> {
        let mut found = HashSet::new();
        let mut left = vec![file];
        while let Some(one) = left.pop() {
            let new = self.included_in_order(one, true);
            left.extend(new.filter(|&header| found.insert(header)));
        }
        found
    }

    /// Whether the compiler has read a whole header when it starts the second one, from a file. When it never reads the second one, at
    /// the end of this file.
    pub fn reads_before(&self, file: FileId, first: FileId, second: FileId) -> bool {
        let mut seen = HashSet::from([file]);
        let mut read = HashSet::new();
        // The last one is the next one. `true` is for the end of a file.
        let mut left = vec![(file, false)];
        while let Some((one, is_end)) = left.pop() {
            if is_end {
                read.insert(one);
                continue;
            }
            if one != file && !seen.insert(one) {
                continue;
            }
            if one == second {
                break;
            }
            left.push((one, true));
            let next = self.included_in_order(one, false).rev();
            left.extend(next.map(|header| (header, false)));
        }
        read.contains(&first)
    }
}
