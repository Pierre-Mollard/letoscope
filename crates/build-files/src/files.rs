//! The files of the project, as the caller gives them: nothing here reads the disk.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::Bound;
use std::rc::Rc;

use crate::hash::{HashMap, HashSet};

pub(crate) struct Files<'f> {
    paths: BTreeSet<&'f str>,
    folders: HashSet<&'f str>,
    read: &'f dyn Fn(&str) -> Option<String>,
    texts: RefCell<HashMap<Box<str>, Option<Rc<str>>>>,
}

impl<'f> Files<'f> {
    pub fn new(
        paths: impl IntoIterator<Item = &'f str>,
        read: &'f dyn Fn(&str) -> Option<String>,
    ) -> Self {
        let paths: BTreeSet<_> = paths.into_iter().collect();
        let mut folders = HashSet::from_iter([""]);
        for path in &paths {
            let mut inside = *path;
            while let Some((folder, _)) = inside.rsplit_once('/') {
                if !folders.insert(folder) {
                    break;
                }
                inside = folder;
            }
        }
        Self {
            paths,
            folders,
            read,
            texts: RefCell::default(),
        }
    }

    pub fn paths(&self) -> impl Iterator<Item = &'f str> {
        self.paths.iter().copied()
    }

    pub fn has(&self, path: &str) -> bool {
        self.paths.contains(path)
    }

    pub fn has_folder(&self, path: &str) -> bool {
        self.folders.contains(path)
    }

    /// The text of a file of the project.
    pub fn text(&self, path: &str) -> Option<Rc<str>> {
        if !self.has(path) {
            return None;
        }
        if let Some(known) = self.texts.borrow().get(path) {
            return known.clone();
        }
        let text: Option<Rc<str>> = (self.read)(path).map(Into::into);
        self.texts.borrow_mut().insert(path.into(), text.clone());
        text
    }

    /// The files and the folders that a pattern such as `src/*.c` gives, in order.
    pub fn matching(&self, pattern: &str) -> Vec<&'f str> {
        let start = pattern.find(['*', '?', '[']);
        let Some(start) = start else {
            let file = self.paths.get(pattern).copied();
            let folder = || self.folders.get(pattern).copied();
            return file.or_else(folder).into_iter().collect();
        };
        // Everything that starts like the pattern is together.
        let start = &pattern[..start];
        let from = (Bound::Included(start), Bound::Unbounded);
        let files = self.paths.range::<str, _>(from).copied();
        let files = files.take_while(|path| path.starts_with(start));
        let depth = pattern.matches('/').count();
        let mut found: Vec<_> = files
            .filter_map(|path| {
                // `src/*` also gives the folders.
                let end = path.match_indices('/').nth(depth);
                let path = end.map_or(path, |(end, _)| &path[..end]);
                // A hidden file is only given when the pattern says it: `.*`.
                let mut names = pattern.split('/').zip(path.split('/'));
                let is_hidden =
                    names.any(|(wanted, name)| name.starts_with('.') && !wanted.starts_with('.'));
                (!is_hidden && matches(pattern, path)).then_some(path)
            })
            .collect();
        found.sort();
        found.dedup();
        found
    }
}

impl<'f> Files<'f> {
    /// The files of a folder and of those inside, whose names are like the end of a pattern: `src/*.c`.
    pub fn matching_inside(&self, pattern: &str) -> Vec<&'f str> {
        let (folder, name) = pattern.rsplit_once('/').unwrap_or(("", pattern));
        let start = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let from = (Bound::Included(&*start), Bound::Unbounded);
        let files = self.paths.range::<str, _>(from).copied();
        let files = files.take_while(|path| path.starts_with(&start));
        let is_like = |path: &&str| matches(name, path.rsplit('/').next().unwrap_or(path));
        files.filter(is_like).collect()
    }
}

/// Whether a path is one of a pattern with `*`, `?` and `[a-z]`. A `*` stays in one folder.
fn matches(pattern: &str, path: &str) -> bool {
    let Some(first) = pattern.chars().next() else {
        return path.is_empty();
    };
    let rest = &pattern[first.len_utf8()..];
    let mut letters = path.chars();
    match first {
        '*' => {
            let end = path.find('/').unwrap_or(path.len());
            let mut ends = path[..end].char_indices().map(|(at, _)| at).chain([end]);
            ends.any(|at| matches(rest, &path[at..]))
        }
        '?' => letters.next().is_some_and(|one| one != '/') && matches(rest, letters.as_str()),
        '[' if let Some((set, rest)) = rest.split_once(']') => {
            letters.next().is_some_and(|one| is_in(set, one)) && matches(rest, letters.as_str())
        }
        _ => letters.next() == Some(first) && matches(rest, letters.as_str()),
    }
}

/// Whether a letter is in `a-z_`, or not in `!a-z`.
fn is_in(set: &str, one: char) -> bool {
    let positive = set.strip_prefix(['!', '^']);
    let letters: Vec<_> = positive.unwrap_or(set).chars().collect();
    let mut at = 0;
    let mut found = false;
    while at < letters.len() {
        if at + 2 < letters.len() && letters[at + 1] == '-' {
            found |= (letters[at]..=letters[at + 2]).contains(&one);
            at += 3;
        } else {
            found |= letters[at] == one;
            at += 1;
        }
    }
    found == positive.is_none()
}

/// A path from the folder of the project, from one that starts in a folder: `../a.c` in `src` is
/// `a.c`. `None` when it is outside of the project.
pub(crate) fn joined(folder: &str, path: &str) -> Option<String> {
    if path.starts_with('/') {
        return None;
    }
    let mut names: Vec<&str> = folder.split('/').filter(|name| !name.is_empty()).collect();
    for name in path.split('/') {
        match name {
            "" | "." => {}
            ".." => _ = names.pop()?,
            _ => names.push(name),
        }
    }
    Some(names.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        let paths = [
            "Makefile",
            "src/a.c",
            "src/b.c",
            "src/b.h",
            "src/sub/c.c",
            "src-2/d.c",
        ];
        let files = Files::new(paths, &|_| None);
        assert_eq!(files.matching("src/*.c"), ["src/a.c", "src/b.c"]);
        assert_eq!(
            files.matching("src/*"),
            ["src/a.c", "src/b.c", "src/b.h", "src/sub"]
        );
        assert_eq!(files.matching("src*/[!a-c].?"), ["src-2/d.c"]);
        assert_eq!(files.matching("src*"), ["src", "src-2"]);
        assert_eq!(files.matching("src/a.c"), ["src/a.c"]);
        assert_eq!(files.matching("src"), ["src"]);
        assert!(files.matching("*.c").is_empty());
        assert!(files.has_folder("src/sub") && files.has_folder("") && !files.has_folder("sub"));
    }

    #[test]
    fn paths() {
        assert_eq!(joined("a/b", "../c/./d.c").as_deref(), Some("a/c/d.c"));
        assert_eq!(joined("a", "..").as_deref(), Some(""));
        assert_eq!(joined("a", "../../b"), None);
        assert_eq!(joined("a", "/usr/include"), None);
    }
}
