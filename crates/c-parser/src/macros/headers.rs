//! Which headers a file can see through its `#include` lines.
//!
//! The folders where a compiler looks for headers are not known. So `<asm/page.h>` is every header
//! whose path ends like this, or the closest ones when some are closer to the file.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use crate::directive::{DirectiveKind, Directives, Include};
use crate::source::Source;

pub(super) type HeaderId = u32;

/// A set of headers.
#[derive(Debug, Default)]
pub(super) struct Headers(Vec<u64>);

/// A path, cut into names.
#[derive(Debug, Default, PartialEq)]
struct Path {
    folders: Vec<Box<str>>,
    name: Box<str>,
}

/// A file, and what it includes.
#[derive(Debug, Default)]
pub(super) struct File {
    path: Path,
    includes: Vec<Written>,
}

/// An `#include` line.
#[derive(Debug)]
struct Written {
    path: Path,
    /// `"name"`: first looked for in the folder of the file.
    is_local: bool,
}

#[derive(Debug, Default)]
pub(super) struct Graph {
    files: Vec<File>,
    links: OnceLock<Links>,
    /// What each header can see.
    seen: RwLock<HashMap<HeaderId, Arc<Headers>>>,
}

#[derive(Debug, Default)]
struct Links {
    by_name: HashMap<Box<str>, Vec<HeaderId>>,
    /// For each header, those that each of its includes can be.
    included: Vec<Vec<Vec<HeaderId>>>,
}

impl Headers {
    pub fn contains(&self, id: HeaderId) -> bool {
        let word = self.0.get(id as usize / 64);
        word.is_some_and(|word| word >> (id % 64) & 1 == 1)
    }

    /// Adds a header. `false` when it was already there.
    fn insert(&mut self, id: HeaderId) -> bool {
        let at = id as usize / 64;
        if at >= self.0.len() {
            self.0.resize(at + 1, 0);
        }
        let is_new = !self.contains(id);
        self.0[at] |= 1 << (id % 64);
        is_new
    }
}

impl Path {
    fn new(text: &str) -> Self {
        let mut folders: Vec<Box<str>> = Vec::new();
        let mut names = text.split('/').filter(|name| !matches!(*name, "" | "."));
        let name = names.next_back().unwrap_or_default().into();
        folders.extend(names.map(Box::from));
        Self { folders, name }
    }

    /// The folders of a file included from this one, without the `..`.
    fn join<'p>(&'p self, other: &'p Self) -> Vec<&'p str> {
        let mut folders: Vec<&str> = Vec::new();
        for folder in self.folders.iter().chain(&other.folders) {
            if &**folder == ".." && folders.last().is_some_and(|last| *last != "..") {
                folders.pop();
            } else {
                folders.push(folder);
            }
        }
        folders
    }

    fn is_in(&self, folders: &[&str]) -> bool {
        self.folders
            .iter()
            .map(|folder| &**folder)
            .eq(folders.iter().copied())
    }

    /// Whether it ends like an included path.
    fn ends_with(&self, included: &Self) -> bool {
        let folders = included.folders.iter().rev();
        let mut folders = folders.take_while(|folder| &***folder != "..");
        let mut own = self.folders.iter().rev();
        self.name == included.name && folders.all(|folder| own.next() == Some(folder))
    }

    /// The number of folders in common, from the start.
    fn common(&self, other: &Self) -> usize {
        let pairs = self.folders.iter().zip(&other.folders);
        pairs.take_while(|(one, two)| one == two).count()
    }
}

impl File {
    pub fn read(path: &str, source: &Source, directives: &Directives) -> Self {
        let includes = directives.list.iter().filter_map(|directive| {
            let (token, is_local) = match &directive.kind {
                DirectiveKind::Include(Include::System(token)) => (token, false),
                DirectiveKind::Include(Include::Local(token)) => (token, true),
                _ => return None,
            };
            let text = source.text(token);
            let text = String::from_utf8_lossy(&text);
            let text = text.trim_matches(['<', '>', '"']);
            Some(Written {
                path: Path::new(text),
                is_local,
            })
        });
        Self {
            includes: includes.collect(),
            path: Path::new(path),
        }
    }
}

impl Graph {
    pub fn len(&self) -> HeaderId {
        self.files.len() as HeaderId
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn push(&mut self, file: File) {
        self.join(Self {
            files: vec![file],
            ..Self::default()
        });
    }

    pub fn join(&mut self, other: Self) {
        self.files.extend(other.files);
        self.links = OnceLock::new();
        self.seen = RwLock::default();
    }

    /// The headers that a file includes, and those that they include.
    pub fn seen_from(&self, file: &File) -> Headers {
        let links = self.links();
        let mut seen = Headers::default();
        let mut left = Vec::new();
        for written in &file.includes {
            let found = self.find(written, file, &links.by_name);
            self.add_closest(&found, file, file, &mut seen, &mut left);
        }
        while let Some(id) = left.pop() {
            let from = &self.files[id as usize];
            for found in &links.included[id as usize] {
                self.add_closest(found, file, from, &mut seen, &mut left);
            }
        }
        seen
    }

    /// The same for a header.
    pub fn seen_from_header(&self, id: HeaderId) -> Arc<Headers> {
        let known = self
            .seen
            .read()
            .expect("no thread stops here")
            .get(&id)
            .cloned();
        known.unwrap_or_else(|| {
            let seen = Arc::new(self.seen_from(&self.files[id as usize]));
            let mut all = self.seen.write().expect("no thread stops here");
            all.insert(id, seen.clone());
            seen
        })
    }

    /// The number of a header, from its path.
    pub fn find_path(&self, path: &str) -> Option<HeaderId> {
        let path = Path::new(path);
        let same_name = self.links().by_name.get(&path.name)?.iter().copied();
        let mut found = same_name.filter(|&id| self.files[id as usize].path == path);
        found.next()
    }

    /// Whether one of these includes of a header can be another header.
    pub fn includes(&self, header: HeaderId, numbers: &[u32], other: HeaderId) -> bool {
        let included = &self.links().included[header as usize];
        let mut found = numbers.iter().filter_map(|&at| included.get(at as usize));
        found.any(|found| found.contains(&other))
    }

    /// Adds the headers that are the closest to the first file, then to the one that contains
    /// the `#include`.
    fn add_closest(
        &self,
        found: &[HeaderId],
        first: &File,
        from: &File,
        seen: &mut Headers,
        left: &mut Vec<HeaderId>,
    ) {
        let mut add = |id: HeaderId| {
            if seen.insert(id) {
                left.push(id);
            }
        };
        if let [only] = found {
            return add(*only);
        }
        let closeness = |id: HeaderId| {
            let path = &self.files[id as usize].path;
            (path.common(&first.path), path.common(&from.path))
        };
        let best = found.iter().map(|&id| closeness(id)).max();
        for &id in found {
            if Some(closeness(id)) == best {
                add(id);
            }
        }
    }

    fn links(&self) -> &Links {
        self.links.get_or_init(|| {
            let mut links = Links::default();
            for (id, file) in self.files.iter().enumerate() {
                let ids = links.by_name.entry(file.path.name.clone()).or_default();
                ids.push(id as HeaderId);
            }
            let included = self.files.iter().map(|file| {
                let written = file.includes.iter();
                written
                    .map(|written| self.find(written, file, &links.by_name))
                    .collect()
            });
            links.included = included.collect();
            links
        })
    }

    /// All the headers that an `#include` can be.
    fn find(
        &self,
        written: &Written,
        from: &File,
        by_name: &HashMap<Box<str>, Vec<HeaderId>>,
    ) -> Vec<HeaderId> {
        let same_name = by_name
            .get(&written.path.name)
            .into_iter()
            .flatten()
            .copied();
        let path = |id: HeaderId| &self.files[id as usize].path;
        if written.is_local {
            let folders = from.path.join(&written.path);
            let mut exact = same_name.clone().filter(|&id| path(id).is_in(&folders));
            if let Some(exact) = exact.next() {
                return vec![exact];
            }
        }
        same_name
            .filter(|&id| path(id).ends_with(&written.path))
            .collect()
    }
}
