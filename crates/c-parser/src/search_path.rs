//! Where the compiler looks for the headers of each file, when the build files say it.
//!
//! `#include <a/b.h>` is then the first `a/b.h` in these folders. A header has the folders of all the
//! files that include it: the same `#include` can be another header for each of them.

use std::collections::BTreeMap;

use crate::headers::Includes;

/// The folders for one way to compile a file: `cc -Isrc -Ilib a.c`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SearchPath {
    /// Those of the project, in order. The others can only give headers from outside.
    pub folders: Vec<SearchFolder>,
    /// Some folders are not known, or their files are made by the build. When a header is not in the
    /// others, it can then be any one with its name.
    pub is_open: bool,
    /// Nothing is known: another tool also compiles the file, and its build files are not read. The
    /// headers are the closest ones, as for a file that is not given.
    pub is_unknown: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SearchFolder {
    /// From the folder of the project.
    pub path: Box<str>,
    /// `false` when it depends on the configuration.
    pub is_always: bool,
    /// Only for `#include "a.h"`.
    pub is_quoted: bool,
}

/// The number of a [`SearchPath`].
pub(crate) type WayId = u32;

/// The files whose folders are known.
#[derive(Clone, Debug, Default)]
pub(crate) struct Compiled {
    pub ways: Vec<SearchPath>,
    /// What each file includes, and the ways to compile it, in order.
    pub files: BTreeMap<Box<str>, (Includes, Vec<WayId>)>,
}

impl Compiled {
    pub fn new(files: impl IntoIterator<Item = (Includes, Vec<SearchPath>)>) -> Self {
        let mut numbers = BTreeMap::new();
        let mut found = Self::default();
        for (includes, ways) in files {
            if ways.is_empty() {
                continue;
            }
            let ways = ways.into_iter().map(|way| {
                let next = numbers.len() as WayId;
                *numbers.entry(way.clone()).or_insert_with(|| {
                    found.ways.push(way);
                    next
                })
            });
            let mut ways: Vec<_> = ways.collect();
            ways.sort();
            ways.dedup();
            found.files.insert(includes.path.clone(), (includes, ways));
        }
        found
    }
}
