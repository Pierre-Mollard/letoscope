//! From a `.c` file to its header, and back.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};

use c_linker::{Declared, FileId, Kind, NameId, Project};
use c_parser::is_header;

use crate::Code;

/// The header that goes with a `.c` file, or the `.c` file that goes with a header. Several when nothing chooses between
/// them, for example one for each processor: the best ones first. Empty when there is none.
///
/// They share names: one announces what the other defines. The one that shares the most names is chosen, or, before it, the
/// one that has the same name as this file.
pub fn partners(code: &Code, path: &str) -> Vec<String> {
    // The project never has the source files of the system.
    let project = code.project;
    let Some(file) = project.find_file(path) else {
        return Vec::new();
    };
    let finder = Finder {
        project,
        file,
        is_header: is_header(path),
        name: name_of(path),
    };
    let found = finder.find().into_iter();
    let paths = found.map(|file| project.file(file).path().to_owned());
    paths.collect()
}

/// `a` for `src/a.c`, `include/a.h` and `a.h.in`.
fn name_of(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = name.strip_suffix(".in").unwrap_or(name);
    name.rsplit_once('.').map_or(name, |(name, _)| name)
}

fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// Whether a `.c` file and a header are in the same small part of the project: `src/a.c` and `include/driver/a.h`.
fn are_close(code: &str, header: &str) -> bool {
    let folders = |path| folder_of(path).split('/').filter(|name| !name.is_empty());
    let mut both = folders(code).zip(folders(header));
    let common = both
        .by_ref()
        .take_while(|(one, other)| one == other)
        .count();
    folders(code).count() - common <= 1 && folders(header).count() - common <= 2
}

/// Some files, with the number of names that each one shares.
type Files = Vec<(FileId, usize)>;

struct Finder<'p> {
    project: &'p Project,
    file: FileId,
    is_header: bool,
    name: &'p str,
}

impl Finder<'_> {
    fn find(&self) -> Vec<FileId> {
        let shared = self.with_shared_names().into_iter();
        let linked: Files = shared.filter(|&(file, _)| self.is_linked(file)).collect();
        let same = linked.iter().copied();
        let same = same.filter(|&(file, _)| self.has_same_name(file)).collect();
        let (near, close) = self.without_shared_names();
        // `task.h` is for `tasks.c`, that defines what it announces, and not for a `task.c` that is in another folder. But
        // from this one, its own header is better than a big one that announces everything.
        let ways = if self.is_header {
            [same, near, linked, close]
        } else {
            [same, near, close, linked]
        };
        let found = ways.into_iter().find(|files| !files.is_empty());
        self.best(found.unwrap_or_default())
    }

    /// The files on the other side, with the number of names that one announces and the other defines.
    fn with_shared_names(&self) -> Files {
        let project = self.project;
        let is_shared = |one: &Declared| {
            let is_right = matches!(one.kind, Kind::Function | Kind::Variable);
            is_right && !one.is_static()
        };
        let own = project
            .places(self.file)
            .map(|place| project.declared(place));
        let own = own.filter(|one| is_shared(one) && one.is_defined() != self.is_header);
        let names: BTreeSet<NameId> = own.map(Declared::name).collect();
        let mut counts: HashMap<FileId, usize> = HashMap::new();
        for name in names {
            let others = project.declared_as(name).iter().filter(|place| {
                let other = project.declared(**place);
                is_shared(other) && other.is_defined() == self.is_header
            });
            let files: BTreeSet<FileId> = others.map(|place| place.file).collect();
            for file in files.into_iter().filter(|file| self.is_other_side(*file)) {
                *counts.entry(file).or_default() += 1;
            }
        }
        counts.into_iter().collect()
    }

    /// The files with the same name, when they share nothing: the header only has types, or both are still empty. First
    /// those of the same folder, then those that are close and linked by an `#include`. Further, it is a coincidence:
    /// `drivers/rtc/sysfs.c` has nothing to do with `include/linux/sysfs.h`.
    fn without_shared_names(&self) -> (Files, Files) {
        let project = self.project;
        let own = project.file(self.file).path();
        let is_near = |file: FileId| folder_of(project.file(file).path()) == folder_of(own);
        let files = project.files();
        let files = files.filter(|&file| self.has_same_name(file) && self.is_other_side(file));
        let (near, far): (Files, Files) = files
            .map(|file| (file, 0))
            .partition(|&(file, _)| is_near(file));
        let close = far.into_iter().filter(|&(file, _)| {
            let other = project.file(file).path();
            let (code, header) = if self.is_header {
                (other, own)
            } else {
                (own, other)
            };
            are_close(code, header) && self.is_linked(file)
        });
        (near, close.collect())
    }

    fn has_same_name(&self, file: FileId) -> bool {
        name_of(self.project.file(file).path()) == self.name
    }

    fn is_other_side(&self, file: FileId) -> bool {
        is_header(self.project.file(file).path()) != self.is_header
    }

    /// Whether the `.c` file includes the header, directly or not.
    fn is_linked(&self, other: FileId) -> bool {
        if self.is_header {
            self.project.sees(other, self.file)
        } else {
            self.project.sees(self.file, other)
        }
    }

    /// The files that share the most names. Those with less than half of the first one are left out.
    fn best(&self, mut files: Files) -> Vec<FileId> {
        files.sort_by_key(|&(file, count)| (Reverse(count), self.project.file(file).path()));
        let most = files.first().map_or(0, |(_, count)| *count);
        let files = files.into_iter().filter(|(_, count)| count * 2 >= most);
        files.map(|(file, _)| file).collect()
    }
}
