//! The names to compare with what is being typed.
//!
//! Linux has five million names, and a file sees a hundred thousand of them. So these ones are put side by side once for
//! each file, and only they are compared at each letter. The others are in an index, by their first letters.

use std::collections::{HashMap, HashSet};

use c_linker::{FileId, Kind, NameId, Place, Project};
use c_parser::{is_header, is_template};

use crate::matching::Typed;

/// A name that is declared outside the functions, with one of its declarations.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub id: NameId,
    pub place: Place,
    pub kind: Kind,
}

/// Some names, with their texts one after the other: in the ones of the project, each of them would be far from the next
/// one, and the processor would wait for the memory.
#[derive(Default)]
pub struct Names {
    text: String,
    /// Where each name ends in the text.
    list: Vec<(u32, Entry)>,
}

impl Names {
    /// Those that are declared in some files, once for each kind of thing. The first declaration is kept.
    pub fn declared_in(
        project: &Project,
        files: impl Iterator<Item = FileId>,
        is_right: impl Fn(Place) -> bool,
    ) -> Self {
        let mut all: Vec<Entry> = Vec::new();
        for file in files {
            let places = project.places(file).filter(|&place| is_right(place));
            all.extend(places.map(|place| {
                let declared = project.declared(place);
                Entry {
                    id: declared.name(),
                    place,
                    kind: declared.kind,
                }
            }));
        }
        all.sort_unstable_by_key(|one| (one.id, one.kind, one.place));
        all.dedup_by_key(|one| (one.id, one.kind));
        let mut names = Self::default();
        names.list.reserve_exact(all.len());
        for one in all {
            names.text += project.name(one.id);
            names.list.push((names.text.len() as u32, one));
        }
        names
    }

    pub fn all(&self) -> impl Iterator<Item = (&str, &Entry)> {
        let mut start = 0;
        self.list.iter().map(move |(end, one)| {
            let name = &self.text[start..*end as usize];
            start = *end as usize;
            (name, one)
        })
    }

    /// Those that match, and how well.
    pub fn matching<'n>(
        &'n self,
        typed: &'n Typed,
    ) -> impl Iterator<Item = (f32, &'n str, &'n Entry)> {
        let mut start = 0;
        self.list.iter().filter_map(move |(end, one)| {
            let name = &self.text[start..*end as usize];
            start = *end as usize;
            Some((typed.quality(name)?, name, one))
        })
    }
}

/// The names of the macros that a build defines or not, from a template: any file can use them.
pub fn from_templates(project: &Project) -> impl Iterator<Item = FileId> {
    let files = project.files();
    files.filter(|&file| is_template(project.file(file).path()))
}

/// The number of letters that the index needs.
pub const FIRST: usize = 3;

/// All the names of a project, by their first letters.
pub struct Index {
    /// The number of names when it was made. The next ones are looked at one by one.
    count: usize,
    /// For the first letters, where their names are in the list.
    starts: HashMap<[u8; FIRST], (u32, u32)>,
    list: Vec<NameId>,
}

fn first_letters(name: &str) -> Option<[u8; FIRST]> {
    let first: [u8; FIRST] = name.as_bytes().get(..FIRST)?.try_into().ok()?;
    Some(first.map(|byte| byte.to_ascii_lowercase()))
}

impl Index {
    pub fn new(project: &Project) -> Self {
        let mut starts: HashMap<[u8; FIRST], (u32, u32)> = HashMap::new();
        for (_, name) in project.names_from(0) {
            if let Some(first) = first_letters(name) {
                starts.entry(first).or_default().1 += 1;
            }
        }
        let mut end = 0;
        for (start, count) in starts.values_mut() {
            (*start, end) = (end, end + *count);
            // It grows again when the names are added.
            *count = 0;
        }
        let mut list = vec![NameId::default(); end as usize];
        let mut count = 0;
        for (id, name) in project.names_from(0) {
            count += 1;
            if let Some((start, added)) =
                first_letters(name).and_then(|first| starts.get_mut(&first))
            {
                list[(*start + *added) as usize] = id;
                *added += 1;
            }
        }
        Self {
            count,
            starts,
            list,
        }
    }

    /// Those that start with these letters, small or capital. Nothing when there are not enough letters.
    pub fn starting_with(&self, project: &Project, typed: &str) -> Vec<NameId> {
        let Some(first) = first_letters(typed) else {
            return Vec::new();
        };
        let range = self.starts.get(&first);
        let known = range.map_or(&[][..], |&(start, count)| {
            &self.list[start as usize..(start + count) as usize]
        });
        let is_right = |name: &str| {
            let start = name.as_bytes().get(..typed.len());
            start.is_some_and(|start| start.eq_ignore_ascii_case(typed.as_bytes()))
        };
        let known = known.iter().copied();
        let known = known.filter(|&id| is_right(project.name(id)));
        let new = project.names_from(self.count);
        let new = new.filter(|(_, name)| is_right(name)).map(|(id, _)| id);
        known.chain(new).collect()
    }
}

/// The macros that an `#if` tests somewhere.
pub fn tested(project: &Project) -> Vec<NameId> {
    let mut found = HashSet::new();
    for file in project.files() {
        found.extend(tested_in(project, file));
    }
    let mut found: Vec<NameId> = found.into_iter().collect();
    found.sort();
    found
}

pub fn tested_in(project: &Project, file: FileId) -> impl Iterator<Item = NameId> {
    let uses = project.file(file).uses().iter();
    uses.filter(|used| used.is_test()).map(|used| used.name())
}

/// A path that some files include.
pub struct Included {
    pub path: Box<str>,
    /// How many times with `"`, then with `<`.
    pub counts: [usize; 2],
    /// The files that do it, in order.
    pub files: Vec<FileId>,
    /// How many of them are not headers.
    pub in_code: usize,
}

/// All of them, in the order of the letters.
pub struct IncludedPaths {
    pub list: Vec<Included>,
    /// From the last part of each path, such as `stat.h` for `sys/stat.h`.
    by_name: HashMap<Box<str>, Vec<usize>>,
}

fn last_part(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl IncludedPaths {
    pub fn new(project: &Project) -> Self {
        let mut found: HashMap<&str, ([usize; 2], Vec<FileId>, usize)> = HashMap::new();
        for file in project.files() {
            let file_path = project.file(file).path();
            for include in project.file(file).includes() {
                let (counts, files, in_code) = found.entry(&include.path).or_default();
                counts[usize::from(!include.is_local)] += 1;
                if files.last() != Some(&file) {
                    files.push(file);
                    *in_code += usize::from(!is_header(file_path));
                }
            }
        }
        let list = found.into_iter().map(|(path, (counts, files, in_code))| {
            let path = path.into();
            Included {
                path,
                counts,
                files,
                in_code,
            }
        });
        let mut list: Vec<Included> = list.collect();
        list.sort_by(|one, other| one.path.cmp(&other.path));
        let mut by_name: HashMap<Box<str>, Vec<usize>> = HashMap::new();
        for (at, one) in list.iter().enumerate() {
            let same = by_name.entry(last_part(&one.path).into()).or_default();
            same.push(at);
        }
        Self { list, by_name }
    }

    /// Those that end with the same name as a path.
    pub fn with_name(&self, path: &str) -> impl Iterator<Item = &Included> {
        let found = self.by_name.get(last_part(path)).into_iter().flatten();
        found.map(|&at| &self.list[at])
    }

    /// Those that can be a header, from some folder.
    pub fn to_header(&self, project: &Project, header: FileId) -> impl Iterator<Item = &Included> {
        let path = project.file(header).path();
        self.with_name(path).filter(move |one| {
            let mut end = &*one.path;
            while let Some(rest) = end.strip_prefix("../").or(end.strip_prefix("./")) {
                end = rest;
            }
            let folder = path.strip_suffix(end);
            folder.is_some_and(|folder| folder.is_empty() || folder.ends_with('/'))
        })
    }
}
