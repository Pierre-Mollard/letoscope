//! The macros that the command of the compiler gives to each file: `-DUSE_JEMALLOC`.

use std::collections::{HashMap, HashSet};

use crate::project::FileId;

/// A macro that a file gets from the build, not from an `#include`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GivenMacro {
    pub name: Box<str>,
    /// In all the builds, each time the file is compiled.
    pub is_always: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Given {
    /// For each macro, the files that get it in some builds, in order.
    files_of: HashMap<Box<str>, Vec<FileId>>,
    /// What each file always gets.
    always: HashMap<FileId, Vec<Box<str>>>,
}

impl Given {
    pub fn new(files: impl IntoIterator<Item = (FileId, Vec<GivenMacro>)>) -> Self {
        let mut found = Self::default();
        for (file, macros) in files {
            let mut known = HashSet::new();
            for one in macros {
                if !known.insert(one.name.clone()) {
                    continue;
                }
                if one.is_always {
                    let always = found.always.entry(file).or_default();
                    always.push(one.name.clone());
                }
                found.files_of.entry(one.name).or_default().push(file);
            }
        }
        for files in found.files_of.values_mut() {
            files.sort();
            files.dedup();
        }
        found
    }

    pub fn files(&self, name: &str) -> &[FileId] {
        self.files_of.get(name).map_or(&[], Vec::as_slice)
    }

    pub fn always(&self, file: FileId) -> impl Iterator<Item = &str> {
        let always = self.always.get(&file).into_iter().flatten();
        always.map(|name| &**name)
    }
}
