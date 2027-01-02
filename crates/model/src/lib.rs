#![doc = include_str!("../README.md")]

mod outline;
mod texts;

use std::ops::Range;

pub use outline::{Area, COLORS, Drawing, Outline, OutlineLink, WrongBytes};
use texts::{TextId, Texts};

/// The number of a file in its graph.
pub type FileNumber = u32;

/// A file, before it is in a graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point {
    /// From the folder of the project.
    pub path: Box<str>,
    /// When it is built. `None` when it always is, or when nothing says it.
    pub when: Option<Box<str>>,
}

/// How sure it is that something is used, the surest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Sureness {
    Certain,
    /// It is right in some builds, and the conditions say which ones.
    DependsOnBuild,
    /// A call that can reach several functions while the program runs.
    Possible,
    /// Several things can be the right one, and nothing says which one.
    CantTell,
}

/// What a file has of the thing that is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    Definition,
    /// It only announces it.
    Declaration,
}

/// A place where a file uses something of another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Use {
    name: TextId,
    when: Option<TextId>,
    /// The offset in the file that uses it, in bytes.
    pub start: u32,
    pub sureness: Sureness,
    pub target: Target,
}

/// A use, before it is in a graph.
#[derive(Clone, Copy, Debug)]
pub struct NewUse<'t> {
    pub to: FileNumber,
    pub name: &'t str,
    pub start: u32,
    pub sureness: Sureness,
    pub target: Target,
    /// `None` when it is always there.
    pub when: Option<&'t str>,
}

/// All that a file uses in another one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub from: FileNumber,
    pub to: FileNumber,
    /// The surest of its uses.
    pub sureness: Sureness,
    uses: Range<usize>,
}

impl Link {
    /// How many uses there are. There is always one.
    pub fn count(&self) -> usize {
        self.uses.len()
    }
}

/// A line that includes another file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Include {
    pub from: FileNumber,
    pub to: FileNumber,
    /// The offset of the line in the file that includes, in bytes.
    pub start: u32,
    pub sureness: Sureness,
    when: Option<TextId>,
}

/// What goes out of one file. It can be found on any thread, before the graph is made.
#[derive(Debug, Default)]
pub struct FileLinks {
    names: Texts,
    conditions: Texts,
    uses: Vec<(FileNumber, Use)>,
    /// `from` is not known yet.
    includes: Vec<Include>,
}

/// The files of a project, and the links between them.
#[derive(Debug, Default)]
pub struct Graph {
    files: Vec<Point>,
    /// In the order of `from`, then of `to`.
    links: Vec<Link>,
    /// Those of each link are together, in the order of the file.
    uses: Vec<Use>,
    /// In the order of the files, then of the lines.
    includes: Vec<Include>,
    names: Texts,
    conditions: Texts,
}

impl FileLinks {
    pub fn add_use(&mut self, new: NewUse) {
        let one = Use {
            name: self.names.add(new.name),
            when: new.when.map(|when| self.conditions.add(when)),
            start: new.start,
            sureness: new.sureness,
            target: new.target,
        };
        self.uses.push((new.to, one));
    }

    pub fn add_include(
        &mut self,
        to: FileNumber,
        start: u32,
        sureness: Sureness,
        when: Option<&str>,
    ) {
        self.includes.push(Include {
            from: 0,
            to,
            start,
            sureness,
            when: when.map(|when| self.conditions.add(when)),
        });
    }
}

impl Graph {
    /// `found` has what goes out of each file, in the same order. What a file uses in itself is left out.
    ///
    /// # Panics
    ///
    /// When `found` has not one item for each file, or when a link goes to a file that is not there.
    pub fn new(files: Vec<Point>, found: Vec<FileLinks>) -> Self {
        assert_eq!(files.len(), found.len(), "one item for each file");
        let mut graph = Self {
            files,
            ..Self::default()
        };
        for (from, one) in (0..).zip(found) {
            graph.add(from, one);
        }
        graph
    }

    fn add(&mut self, from: FileNumber, found: FileLinks) {
        let names = self.names.join(&found.names);
        let conditions = self.conditions.join(&found.conditions);
        let mut uses = found.uses;
        uses.retain(|&(to, _)| to != from);
        uses.sort_by_key(|&(to, one)| {
            (to, one.start, one.name, one.target, one.sureness, one.when)
        });
        uses.dedup();
        for same in uses.chunk_by(|(one, _), (other, _)| one == other) {
            let to = same[0].0;
            assert!(
                (to as usize) < self.files.len(),
                "the file {to} is not there"
            );
            let start = self.uses.len();
            self.uses.extend(same.iter().map(|(_, one)| Use {
                name: names[one.name.index()],
                when: one.when.map(|when| conditions[when.index()]),
                ..*one
            }));
            let all = same.iter().map(|(_, one)| one.sureness);
            self.links.push(Link {
                from,
                to,
                sureness: all.min().expect("a link has a use"),
                uses: start..self.uses.len(),
            });
        }
        let includes = found.includes.into_iter().map(|one| {
            assert!(
                (one.to as usize) < self.files.len(),
                "the file {} is not there",
                one.to
            );
            Include {
                from,
                when: one.when.map(|when| conditions[when.index()]),
                ..one
            }
        });
        self.includes.extend(includes);
    }

    pub fn files(&self) -> &[Point] {
        &self.files
    }

    pub fn path(&self, file: FileNumber) -> &str {
        &self.files[file as usize].path
    }

    pub fn links(&self) -> &[Link] {
        &self.links
    }

    /// The links that go out of a file.
    pub fn links_from(&self, file: FileNumber) -> &[Link] {
        let start = self.links.partition_point(|link| link.from < file);
        let end = self.links.partition_point(|link| link.from <= file);
        &self.links[start..end]
    }

    pub fn includes(&self) -> &[Include] {
        &self.includes
    }

    pub fn uses(&self, link: &Link) -> &[Use] {
        &self.uses[link.uses.clone()]
    }

    pub fn name(&self, one: &Use) -> &str {
        self.names.get(one.name)
    }

    /// `None` when it is always there.
    pub fn condition(&self, one: &Use) -> Option<&str> {
        one.when.map(|when| self.conditions.get(when))
    }

    /// The same for an include.
    pub fn include_condition(&self, one: &Include) -> Option<&str> {
        one.when.map(|when| self.conditions.get(when))
    }

    /// The link is there when one of these conditions is true. Empty when it always is.
    pub fn conditions(&self, link: &Link) -> Vec<&str> {
        let uses = self.uses(link).iter();
        let Some(mut all) = uses.map(|one| one.when).collect::<Option<Vec<_>>>() else {
            return Vec::new();
        };
        all.sort();
        all.dedup();
        all.into_iter()
            .map(|one| self.conditions.get(one))
            .collect()
    }
}
