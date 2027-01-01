//! The files of the project, as the caller gives them: nothing here reads the disk.

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeSet;
use std::ops::Bound;
use std::rc::Rc;

use crate::hash::{HashMap, HashSet};
use crate::make::lines::Cut;
use crate::make::variables::Raw;

pub(crate) struct Files<'f> {
    paths: BTreeSet<&'f str>,
    folders: HashSet<&'f str>,
    read: &'f dyn Fn(&str) -> Option<String>,
    texts: RefCell<HashMap<Box<str>, Option<Rc<str>>>>,
    /// What was already read of some texts, or found: the same file can be included thousands of times.
    cuts: RefCell<HashMap<Box<str>, Rc<Cut>>>,
    known: RefCell<HashMap<Rc<str>, Rc<Raw>>>,
    matching: RefCell<HashMap<Box<str>, Vec<Box<str>>>>,
    /// The headers with each name, found when somebody asks for the rivals of a folder.
    headers: OnceCell<HashMap<Box<str>, Vec<Box<str>>>>,
    rivals: RefCell<HashMap<Box<str>, Rivals>>,
    /// The only file with each name. `None` when there are several.
    names: OnceCell<HashMap<Box<str>, Option<Box<str>>>>,
}

/// Some folders, from the one of the project, in order.
pub(crate) type Rivals = Rc<[Box<str>]>;

/// The texts that are remembered take memory: those that come later are often made for only one Makefile.
const MOST_KNOWN: usize = 50_000;

/// The files that a compiler searches in its folders.
const HEADERS: [&str; 5] = [".h", ".hpp", ".hh", ".hxx", ".inc"];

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
            cuts: RefCell::default(),
            known: RefCell::default(),
            matching: RefCell::default(),
            headers: OnceCell::new(),
            rivals: RefCell::default(),
            names: OnceCell::new(),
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

    /// The folders with a header that this one also has, at the same path inside: which one is first then matters.
    pub fn rivals(&self, folder: &str) -> Rivals {
        if let Some(known) = self.rivals.borrow().get(folder) {
            return known.clone();
        }
        let is_header = |path: &&str| HEADERS.iter().any(|end| path.ends_with(end));
        fn name_of(path: &str) -> &str {
            path.rsplit('/').next().unwrap_or(path)
        }
        let headers = self.headers.get_or_init(|| {
            let mut found: HashMap<Box<str>, Vec<Box<str>>> = HashMap::default();
            for path in self.paths().filter(is_header) {
                let same_name = found.entry(name_of(path).into()).or_default();
                same_name.push(path.into());
            }
            found
        });
        let start = match folder {
            "" => String::new(),
            _ => format!("{folder}/"),
        };
        let from = (Bound::Included(&*start), Bound::Unbounded);
        let own = self.paths.range::<str, _>(from).copied();
        let own = own.take_while(|path| path.starts_with(&start));
        let mut found = BTreeSet::new();
        for path in own.filter(is_header) {
            let inside = &path[start.len()..];
            let others = headers.get(name_of(path)).into_iter().flatten();
            found.extend(others.filter_map(|other| {
                let other = other.strip_suffix(inside)?;
                let other = other.strip_suffix('/').or(other.is_empty().then_some(""))?;
                (other != folder).then(|| other.into())
            }));
        }
        let found: Rivals = found.into_iter().collect();
        self.rivals
            .borrow_mut()
            .insert(folder.into(), found.clone());
        found
    }

    /// The path of the only file with this name, in any folder. `None` when there are several.
    pub fn only_one(&self, name: &str) -> Option<&'f str> {
        let names = self.names.get_or_init(|| {
            let mut found: HashMap<Box<str>, Option<Box<str>>> = HashMap::default();
            for path in self.paths() {
                let name = path.rsplit('/').next().unwrap_or(path);
                let same = found.entry(name.into());
                same.and_modify(|other| *other = None)
                    .or_insert_with(|| Some(path.into()));
            }
            found
        });
        let path = names.get(name)?.as_deref()?;
        self.paths.get(path).copied()
    }

    /// The `CMakeLists.txt` below a folder, the most outside first.
    pub fn lists_in(&self, start: &str) -> Vec<&'f str> {
        let from = (Bound::Included(start), Bound::Unbounded);
        let inside = self.paths.range::<str, _>(from).copied();
        let inside = inside.take_while(|path| path.starts_with(start));
        let mut found: Vec<&str> = inside
            .filter(|path| path.ends_with("/CMakeLists.txt"))
            .collect();
        found.sort_by_key(|path| (path.matches('/').count(), *path));
        found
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

    /// The lines of a Makefile, from its path and its text.
    pub fn cut(&self, path: &str, text: &Rc<str>) -> Rc<Cut> {
        if let Some(known) = self.cuts.borrow().get(path) {
            return known.clone();
        }
        let cut = Rc::new(Cut::new(text.clone()));
        self.cuts.borrow_mut().insert(path.into(), cut.clone());
        cut
    }

    /// A part of a Makefile, with its variables.
    pub fn known(&self, text: &str) -> Rc<Raw> {
        if let Some(known) = self.known.borrow().get(text) {
            return known.clone();
        }
        let raw = Raw::new(text);
        let mut known = self.known.borrow_mut();
        if known.len() < MOST_KNOWN {
            known.insert(raw.text.clone(), raw.clone());
        }
        raw
    }

    /// The files and the folders that a pattern such as `src/*.c` gives, in order.
    pub fn matching(&self, pattern: &str) -> Vec<&'f str> {
        if let Some(known) = self.matching.borrow().get(pattern) {
            let own = |path: &str| {
                let file = self.paths.get(path).copied();
                file.or_else(|| self.folders.get(path).copied())
            };
            return known.iter().filter_map(|path| own(path)).collect();
        }
        let found = self.find_matching(pattern);
        let known = found.iter().map(|path| Box::from(*path)).collect();
        self.matching.borrow_mut().insert(pattern.into(), known);
        found
    }

    fn find_matching(&self, pattern: &str) -> Vec<&'f str> {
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
        // `tests/*/*.c` searches in each folder of `tests`.
        let depth = folder.matches('/').count();
        let is_inside = |path: &str| {
            let end = path.match_indices('/').nth(depth);
            folder.is_empty() || end.is_some_and(|(end, _)| matches(folder, &path[..end]))
        };
        let known = match folder.find(['*', '?', '[']) {
            Some(end) => folder[..end].to_owned(),
            None if folder.is_empty() => String::new(),
            None => format!("{folder}/"),
        };
        let from = (Bound::Included(&*known), Bound::Unbounded);
        let files = self.paths.range::<str, _>(from).copied();
        let files = files.take_while(|path| path.starts_with(&known));
        let is_like =
            |path: &&str| matches(name, path.rsplit('/').next().unwrap_or(path)) && is_inside(path);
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

    /// `file(GLOB_RECURSE ... "tests/*/*.c")` of CMake.
    #[test]
    fn patterns_inside() {
        let paths = [
            "a.c",
            "tests/main.c",
            "tests/one/a.c",
            "tests/one/a.h",
            "tests/one/deep/b.c",
            "tests/two/c.c",
            "tests-2/one/d.c",
        ];
        let files = Files::new(paths, &|_| None);
        let inside = ["tests/one/a.c", "tests/one/deep/b.c", "tests/two/c.c"];
        assert_eq!(files.matching_inside("tests/*/*.c"), inside);
        assert_eq!(files.matching_inside("tests/o*/*.c"), inside[..2]);
        assert_eq!(files.matching_inside("tests/*.c").len(), 4);
        assert_eq!(files.matching_inside("*.c").len(), 6);
    }

    #[test]
    fn folders_with_the_same_header() {
        let paths = [
            "a/hal/x.h",
            "b/hal/x.h",
            "b/y.h",
            "c/x.h",
            "hal/x.h",
            "d/y.c",
            "e/y.c",
        ];
        let files = Files::new(paths, &|_| None);
        let rivals = |folder| files.rivals(folder).join(" ");
        assert_eq!(rivals("a"), " b");
        assert_eq!(rivals("c"), "a/hal b/hal hal");
        assert!(files.rivals("d").is_empty());
    }

    #[test]
    fn paths() {
        assert_eq!(joined("a/b", "../c/./d.c").as_deref(), Some("a/c/d.c"));
        assert_eq!(joined("a", "..").as_deref(), Some(""));
        assert_eq!(joined("a", "../../b"), None);
        assert_eq!(joined("a", "/usr/include"), None);
    }
}
