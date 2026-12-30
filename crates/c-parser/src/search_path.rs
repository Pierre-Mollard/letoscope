//! Where the compiler looks for the headers of each file, when the build files say it.
//!
//! `#include <a/b.h>` is then the first `a/b.h` in these folders. A header has the folders of all the
//! files that include it: the same `#include` can be another header for each of them.

use crate::{saved_enum, saved_struct};
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::hash::HashMap;
use crate::headers::{HeaderId, Includes};

/// The folders for one way to compile a file: `cc -Isrc -Ilib a.c`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SearchPath {
    /// Those of the project, in order. The others can only give headers from outside. Their conditions are only for
    /// the builds where the file is compiled in this way. The files of a program often share the same list.
    pub folders: Arc<[SearchFolder]>,
    /// When the file is compiled in this way.
    pub when: BuildWhen,
    /// Some folders are not known, or their files are made by the build. When a header is not in the
    /// others, it can then be any one with its name.
    pub is_open: bool,
    /// One of these folders is not known, so it can be in the project. Otherwise, a header of the project is only read
    /// from the others.
    pub has_unknown_folder: bool,
    /// Nothing is known: another tool also compiles the file, and its build files are not read. The
    /// headers are the closest ones, as for a file that is not given.
    pub is_unknown: bool,
    /// Every folder is known for sure. A header that is in none of them isn't in the project, even if one has its path.
    pub is_complete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SearchFolder {
    /// From the folder of the project.
    pub path: Box<str>,
    pub when: BuildWhen,
    /// Only for `#include "a.h"`.
    pub is_quoted: bool,
}

/// When the compiler gets a folder, or compiles a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BuildWhen {
    #[default]
    Always,
    /// It depends on the configuration. The number is the one of the condition: only the caller knows what it
    /// says, and gives the same number to the same condition.
    If(u32),
    /// The same, without knowing the condition.
    Sometimes,
}

/// A header that an `#include` can be, with the condition of its folder.
pub type InFolder = (HeaderId, BuildWhen);

/// What an `#include` is in one way to compile a file: the headers that it can be, in the order of the folders.
/// There is none when no folder has it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InWay {
    /// When the file is compiled in this way.
    pub when: BuildWhen,
    pub headers: Vec<InFolder>,
}

/// When a header can be read: its folder has this condition for some files, which are only compiled in some builds.
/// The condition of the folder says nothing of the other builds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadWhen {
    pub folder: BuildWhen,
    /// Each different condition of the files.
    pub files: Vec<BuildWhen>,
}

/// A file and the path of its `#include`, then the header.
pub type ChosenHeader = ((Box<str>, Box<str>), Box<str>);

/// What is decided for the headers that are in no known folder, and only have the right path, from the names that the files use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathChoices {
    /// `#include` of this path, and the header that has it, when none of the files that include it uses what it declares. In
    /// order.
    pub rejected: Vec<(Box<str>, Box<str>)>,
    /// A file, the path of its `#include`, and the only header with this path that declares what it uses. In order.
    pub chosen: Vec<ChosenHeader>,
}

impl PathChoices {
    pub fn is_rejected(&self, path: &str, header: &str) -> bool {
        let found = self
            .rejected
            .binary_search_by(|(one, other)| (&**one, &**other).cmp(&(path, header)));
        found.is_ok()
    }

    /// The header for an `#include` of a file.
    pub fn of(&self, file: &str, path: &str) -> Option<&str> {
        let found = self
            .chosen
            .binary_search_by(|((one, other), _)| (&**one, &**other).cmp(&(file, path)));
        Some(&*self.chosen[found.ok()?].1)
    }

    /// The headers that another version doesn't treat in the same way.
    pub(crate) fn different<'c>(&'c self, other: &'c Self) -> Vec<&'c str> {
        let of_both = |one: &'c Self, other: &'c Self| {
            let rejected = one.rejected.iter();
            let rejected = rejected.filter(|one| other.rejected.binary_search(one).is_err());
            let chosen = one.chosen.iter();
            let chosen = chosen.filter(|one| other.chosen.binary_search(one).is_err());
            let rejected = rejected.map(|(_, header)| &**header);
            rejected.chain(chosen.map(|(_, header)| &**header))
        };
        let all = of_both(self, other).chain(of_both(other, self));
        all.collect()
    }
}

saved_struct!(PathChoices { rejected, chosen });

/// The number of a [`SearchPath`].
pub(crate) type WayId = u32;

/// Where the compiler looks for the headers of some files, and what these files include.
#[derive(Debug, Default)]
pub struct SearchPaths(pub(crate) Compiled);

impl SearchPaths {
    pub fn new(files: impl IntoIterator<Item = (Includes, Vec<SearchPath>)>) -> Self {
        Self(Compiled::new(files))
    }

    /// Adds the folders that the build only makes as links: `asm/arch` can be `asm/arch-mx6`, or the folder of another
    /// chip. Each link comes with one of the folders that it can be.
    pub fn with_links(mut self, links: Vec<(Box<str>, Box<str>)>) -> Self {
        self.0.links = links;
        self
    }
}

/// The files whose folders are known.
#[derive(Clone, Debug, Default)]
pub(crate) struct Compiled {
    /// Those with different folders. Their `when` says nothing: it is the one of a file.
    pub ways: Vec<SearchPath>,
    /// In order.
    pub files: BTreeMap<Box<str>, CompiledFile>,
    /// See [`SearchPaths::with_links`].
    pub links: Vec<(Box<str>, Box<str>)>,
    pub choices: PathChoices,
}

#[derive(Clone, Debug)]
pub(crate) struct CompiledFile {
    pub includes: Includes,
    /// The ways to compile it, in order, and when each one is used.
    pub ways: Vec<(WayId, BuildWhen)>,
}

impl Compiled {
    pub fn new(files: impl IntoIterator<Item = (Includes, Vec<SearchPath>)>) -> Self {
        let mut numbers = BTreeMap::new();
        // Most of the time, the same list is given again: there can be hundreds of folders to compare.
        let mut same: HashMap<(usize, usize), Vec<WayId>> = HashMap::default();
        // They stay, so that no other list takes their place in memory.
        let mut lists = Vec::new();
        let mut found = Self::default();
        for (includes, ways) in files {
            if ways.is_empty() {
                continue;
            }
            let ways = ways.into_iter().map(|mut way| {
                let when = std::mem::take(&mut way.when);
                let list = (way.folders.as_ptr() as usize, way.folders.len());
                let same = same.entry(list).or_default();
                let is_like = |one: &SearchPath| {
                    let flags = |way: &SearchPath| {
                        let SearchPath {
                            is_open,
                            has_unknown_folder,
                            is_unknown,
                            is_complete,
                            ..
                        } = *way;
                        [is_open, has_unknown_folder, is_unknown, is_complete]
                    };
                    flags(one) == flags(&way)
                };
                let mut known = same.iter();
                if let Some(&known) = known.find(|&&known| is_like(&found.ways[known as usize])) {
                    return (known, when);
                }
                let list_of_way = way.folders.clone();
                let next = numbers.len() as WayId;
                let number = *numbers.entry(way.clone()).or_insert(next);
                if number == next {
                    found.ways.push(way);
                }
                same.push(number);
                lists.push(list_of_way);
                (number, when)
            });
            let mut ways: Vec<_> = ways.collect();
            ways.sort();
            ways.dedup();
            let path = includes.path.clone();
            found.files.insert(path, CompiledFile { includes, ways });
        }
        found
    }
}

impl CompiledFile {
    /// The ways to compile it, in order.
    pub fn numbers(&self) -> Vec<WayId> {
        let mut numbers: Vec<_> = self.ways.iter().map(|&(way, _)| way).collect();
        numbers.dedup();
        numbers
    }
}

saved_struct!(SearchPath {
    folders,
    when,
    is_open,
    has_unknown_folder,
    is_unknown,
    is_complete
});
saved_struct!(SearchFolder {
    path,
    when,
    is_quoted
});
saved_struct!(Compiled {
    ways,
    files,
    links,
    choices
});
saved_struct!(CompiledFile { includes, ways });
saved_enum!(BuildWhen {
    Always = 0,
    If(number) = 1,
    Sometimes = 2,
});
