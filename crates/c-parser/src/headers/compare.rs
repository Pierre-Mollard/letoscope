//! Which files can lead to other headers than in another version of a project. Most of them can't, and knowing it is much
//! faster than looking for what each one sees.

use super::{BuildWhen, HeaderId, Headers, Includes, Links, ROOT, header_name};
use crate::hash::{HashMap, HashSet};

/// The differences between the paths of two versions.
pub(crate) struct Paths {
    /// The ends of the paths of the headers that can lead to something else: `gpio.h` and `driver/gpio.h`. `None` when
    /// all of them can.
    risky: Option<HashSet<Box<str>>>,
    versions: [Version; 2],
}

/// What is compared of one version.
struct Version {
    /// The path of each folder.
    folders: Vec<Box<str>>,
    /// The number of each way to compile: the same in both versions when it has the same folders.
    ways: Vec<u32>,
}

/// The folders of a way, whether each one is only for `#include "a.h"`, and always there.
type Key = (Vec<(u32, bool, bool)>, bool, bool);

/// The numbers of what is in one of the versions.
#[derive(Default)]
struct Numbers {
    folders: HashMap<Box<str>, u32>,
    ways: HashMap<Key, u32>,
}

/// All the ways to write the end of a path: `c.h`, `b/c.h` and `a/b/c.h`.
fn ends(path: &str) -> impl Iterator<Item = &str> {
    let starts = path.match_indices('/').map(|(at, _)| at + 1);
    [0].into_iter().chain(starts).map(|start| &path[start..])
}

/// `../a/b.h` is `a/b.h` from another folder.
fn written_end(path: &str) -> &str {
    let mut end = path;
    while let Some(rest) = end.strip_prefix("../").or(end.strip_prefix("./")) {
        end = rest;
    }
    match end.rfind("/../").or(end.rfind("/./")) {
        // `a/../b.h` can be any `b.h`.
        Some(_) => end.rsplit('/').next().unwrap_or(end),
        None => end,
    }
}

impl Paths {
    /// `changed` are the paths of the headers that are only in one version, or that include something else.
    pub fn new(old: &Headers, new: &Headers, changed: &[&str]) -> Self {
        let mut numbers = Numbers::default();
        let versions = [old, new].map(|headers| Version::new(headers.links(), &mut numbers));
        let copies = |headers: &Headers, version: &Version| -> HashSet<Box<str>> {
            let copies = (0..).zip(&headers.links().copies);
            let copies = copies.filter(|&(id, copy)| id != ROOT && id == *copy);
            copies
                .map(|(id, _)| version.folders[id as usize].clone())
                .collect()
        };
        // They decide which header is the closest one, for all the files.
        let is_same_shape = copies(old, &versions[0]) == copies(new, &versions[1]);
        Self {
            risky: is_same_shape.then(|| risky(new, changed)),
            versions,
        }
    }

    /// Whether a file can see something else. `old` is what it includes, in both versions.
    pub fn can_differ(&self, old: &Headers, new: &Headers, includes: &Includes) -> bool {
        let Some(risky) = &self.risky else {
            return true;
        };
        let mut paths = includes.list.iter().map(|one| written_end(&one.path));
        if paths.any(|path| risky.contains(path)) {
            return true;
        }
        let place = |headers: &Headers, version: &'_ Version| {
            let (around, folders) = headers.links().around_file(&includes.path);
            let folder = folders.last();
            let folder = folder.map(|&folder| version.folders[folder as usize].clone());
            let ways = around.set.map(|set| {
                let ways = headers.links().sets[set as usize].iter();
                let mut ways: Vec<u32> = ways.map(|&way| version.ways[way as usize]).collect();
                ways.sort();
                ways.dedup();
                ways
            });
            (folder, ways)
        };
        place(old, &self.versions[0]) != place(new, &self.versions[1])
    }
}

impl Version {
    fn new(links: &Links, numbers: &mut Numbers) -> Self {
        let mut names: Vec<&str> = vec![""; links.names.len()];
        for (name, &id) in &links.names {
            names[id as usize] = name;
        }
        let mut folders: Vec<Box<str>> = vec!["".into()];
        // The parent has a smaller number.
        for folder in links.folders.iter().skip(1) {
            let name = names[folder.name as usize];
            let path = match folder.parent {
                ROOT => name.into(),
                parent => format!("{}/{name}", folders[parent as usize]).into(),
            };
            folders.push(path);
        }
        let of_folders = folders.iter().map(|path| {
            let next = numbers.folders.len() as u32;
            *numbers.folders.entry(path.clone()).or_insert(next)
        });
        let of_folders: Vec<u32> = of_folders.collect();
        let ways = links.ways.iter().map(|way| {
            let list = way.folders.iter().map(|one| {
                let number = of_folders[one.folder as usize];
                (number, one.is_quoted, one.when == BuildWhen::Always)
            });
            let next = numbers.ways.len() as u32;
            let key = (list.collect(), way.is_open, way.is_unknown);
            *numbers.ways.entry(key).or_insert(next)
        });
        Self {
            ways: ways.collect(),
            folders,
        }
    }
}

/// From some headers, all those that can include them, directly or not.
fn risky(new: &Headers, changed: &[&str]) -> HashSet<Box<str>> {
    let mut including: HashMap<&str, Vec<HeaderId>> = HashMap::default();
    for (id, file) in (0..).zip(&new.files) {
        for one in &file.list {
            including
                .entry(written_end(&one.path))
                .or_default()
                .push(id);
        }
    }
    let mut found = HashSet::default();
    let mut known: HashSet<HeaderId> = HashSet::default();
    let mut left: Vec<&str> = changed.to_vec();
    while let Some(path) = left.pop() {
        for end in ends(header_name(path)) {
            if !found.insert(Box::from(end)) {
                continue;
            }
            for &id in including.get(end).into_iter().flatten() {
                if known.insert(id) {
                    left.push(new.path(id));
                }
            }
        }
    }
    found
}
