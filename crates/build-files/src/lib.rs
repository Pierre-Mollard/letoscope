#![doc = include_str!("../README.md")]

mod conditions;
mod files;
mod hash;
mod make;
mod text;

use conditions::Conditions;
use files::Files;
use text::{Word, describe, unknown_of};

pub use conditions::{Condition, Configuration, Partial, PartialPart, Test, Unclear, Unknown};

/// What the build files of a project say.
#[derive(Debug, Default)]
pub struct Build {
    /// In the order of the paths. The same file is there several times when it is compiled in
    /// different ways.
    pub compiled: Vec<Compiled>,
    /// The programs and the libraries, in the order of the paths.
    pub products: Vec<Product>,
    /// The configurations that a Makefile refuses, with `$(error)`. What is compiled says nothing of
    /// them.
    pub refused: Vec<(Box<str>, Condition)>,
    pub not_read: Vec<NotRead>,
}

/// A file that is compiled, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compiled {
    /// From the folder of the project.
    pub file: Box<str>,
    /// The command.
    pub place: Place,
    pub when: Condition,
    /// Where the compiler looks for the headers, in the order of the command.
    pub folders: Vec<Folder>,
    /// In order: the last one for a name is the good one.
    pub macros: Vec<Macro>,
    /// The headers of `-include`, from the folder of the project.
    pub included: Vec<(Condition, Box<str>)>,
    /// The options that nobody knows before the build, such as `$(CFLAGS)`.
    pub unknown: Vec<(Condition, Unknown)>,
}

/// `-Isrc`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub when: Condition,
    pub kind: FolderKind,
    /// From the folder of the project. `None` when it is outside, or not known.
    pub path: Option<Box<str>>,
    /// As it is written in the command, once the variables are replaced.
    pub text: Box<str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FolderKind {
    /// `-iquote`: only for `#include "a.h"`.
    Quoted,
    /// `-I`
    Usual,
    /// `-isystem`
    System,
    /// `-idirafter`
    Last,
}

/// `-DNAME=1`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Macro {
    pub when: Condition,
    pub name: Box<str>,
    /// `None` for `-UNAME`, which removes it.
    pub value: Option<Box<str>>,
}

/// What a build makes, and its files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Product {
    /// From the folder of the project.
    pub path: Box<str>,
    pub kind: ProductKind,
    /// The command that makes it, or the first one when there are several.
    pub place: Place,
    pub when: Condition,
    /// The files of the project that are compiled to make it. The conditions say when they are in
    /// the product, once it is made.
    pub files: Vec<(Condition, Box<str>)>,
    pub libraries: Vec<Library>,
    /// What it also contains and that is not in the project: a file that the build writes, or that
    /// nothing makes.
    pub missing: Vec<(Condition, Box<str>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProductKind {
    Program,
    StaticLibrary,
    SharedLibrary,
    /// What is written in the memory of a device: `objcopy -O binary`.
    Image,
}

/// A library that a product uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Library {
    pub when: Condition,
    /// The path of a library in the folder of the project, or the name of another one, such as `m`.
    pub name: Box<str>,
    pub is_inside: bool,
}

/// A line of a build file.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    /// From the folder of the project.
    pub file: Box<str>,
    /// Starts at 1. 0 when it is a rule that Make knows by itself.
    pub line: usize,
}

/// Something that can't be known without running the build.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NotRead {
    pub place: Place,
    pub reason: String,
}

impl Build {
    /// Reads the build files of a project. `paths` are those of all its files, from its folder, and
    /// `read` gives the text of one of them. Without what a build made: it would be taken for a part
    /// of the project.
    pub fn read<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        Self::read_with(paths, read, None)
    }

    /// The same for only one configuration: what this one compiles, without any condition.
    pub fn read_one<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
        configuration: &dyn Configuration,
    ) -> Self {
        Self::read_with(paths, read, Some(configuration))
    }

    fn read_with<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
        configuration: Option<&dyn Configuration>,
    ) -> Self {
        let paths: Vec<&str> = paths.into_iter().collect();
        let files = Files::new(paths, read);
        let mut conditions = Conditions::new(configuration);
        let found = make::read(&mut conditions, &files);
        let ways = found.compiled.iter();
        let mut compiled: Vec<_> = ways.map(|one| compiled(&conditions, one)).collect();
        compiled.sort_by(|one, other| (&one.file, &one.place).cmp(&(&other.file, &other.place)));
        let products = found.products.iter();
        let refused = found.refused.into_iter();
        Self {
            compiled,
            products: products.map(|one| product(&conditions, one)).collect(),
            refused: refused.map(|(file, when)| ((*file).into(), when)).collect(),
            not_read: found.not_read,
        }
    }
}

fn product(conditions: &Conditions, found: &make::Product) -> Product {
    let shown = |path: &str| describe(conditions, path).into();
    let paths = |words: &[Word]| {
        let words = words.iter();
        let paths = words.map(|word| (conditions.describe(word.when), shown(&word.text)));
        paths.collect()
    };
    let libraries = found.libraries.iter().map(|(word, is_inside)| Library {
        when: conditions.describe(word.when),
        name: shown(&word.text),
        is_inside: *is_inside,
    });
    Product {
        path: shown(&found.path),
        kind: found.kind,
        place: found.place.clone(),
        when: conditions.describe(found.when),
        files: paths(&found.files),
        libraries: libraries.collect(),
        missing: paths(&found.missing),
    }
}

/// The readable form of a command.
fn compiled(conditions: &Conditions, command: &make::Compile) -> Compiled {
    let folders = command.folders.iter().map(|folder| Folder {
        when: conditions.describe(folder.when),
        kind: folder.kind,
        path: folder.path.as_deref().map(Into::into),
        text: (*folder.text).into(),
    });
    let macros = command.macros.iter().map(|one| Macro {
        when: conditions.describe(one.when),
        name: one.name.as_str().into(),
        value: one.value.as_deref().map(Into::into),
    });
    let included = command.included.iter();
    let included = included.map(|word| (conditions.describe(word.when), (*word.text).into()));
    let unknown = command.unknown.iter().filter_map(|word: &Word| {
        let unknown = word.text.chars().next().and_then(unknown_of)?;
        Some((
            conditions.describe(word.when),
            conditions.get(unknown).clone(),
        ))
    });
    Compiled {
        file: (*command.files[0].text).into(),
        place: command.place.clone(),
        when: conditions.describe(command.when),
        folders: folders.collect(),
        macros: macros.collect(),
        included: included.collect(),
        unknown: unknown.collect(),
    }
}
