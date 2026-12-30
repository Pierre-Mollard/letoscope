#![doc = include_str!("../README.md")]

mod cmake;
mod conditions;
mod files;
mod framework;
mod hash;
mod json;
mod kbuild;
mod kconfig;
mod make;
mod meson;
mod one_build;
mod options;
mod targets;
mod text;

use std::rc::Rc;
use std::sync::Arc;

use conditions::{Conditions, When};
use files::Files;
use hash::HashMap;
use kbuild::Searches;
use kconfig::{Case, Kconfig, can_be_together};
use make::FolderOption;
use text::{Word, describe, unknown_of};

pub use conditions::{Condition, Configuration, Partial, PartialPart, Test, Unclear, Unknown};
pub use framework::{Framework, Visible};
pub use one_build::{Command, OneBuild};
pub use options::{
    OptionIndex, OptionName, OptionPlace, OptionText, SettledOption, has_options, options_in,
    settle_option,
};
pub use targets::{Target, TargetKind, Targets};

/// The variables of the environment that say where a tool or a framework is. With other values, a project isn't the same.
pub const VARIABLES: [&str; 2] = cmake::VARIABLES;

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
    /// The compiler, when the tool has its own one: the headers of the system are then with it.
    pub compiler: Option<&'static Compiler>,
    /// What the project uses and doesn't have in its folder.
    pub framework: Option<&'static Framework>,
}

/// A compiler that a tool installs for itself, instead of the one of the computer.
#[derive(Debug, PartialEq, Eq)]
pub struct Compiler {
    /// The environment variable with the folder of the tools.
    pub variable: &'static str,
    /// The same, from the home of the user, when there is no such variable.
    pub folder: &'static str,
    /// The folders of the compilers in it, the usual one first. Each one has a folder for each version.
    pub names: &'static [&'static str],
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
    pub folders: Arc<[Folder]>,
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

/// A file that Kbuild compiles. In its condition, a text has no quotes: `CONFIG_SYS_CPU = armv8`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KbuildFile {
    /// From the folder of the project.
    pub file: Box<str>,
    /// The Makefile that lists it.
    pub place: Place,
    pub when: Condition,
    /// The project, and the number of the file in it.
    number: (usize, usize),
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
    /// What a kernel can load: `usbcore.ko`.
    Module,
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

/// A part of the work, for a project that is read by several threads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    number: usize,
    count: usize,
    /// What is in this folder is only read for the others.
    without: Option<&'static str>,
}

impl Part {
    const ALL: Self = Self {
        number: 0,
        count: 1,
        without: None,
    };
}

impl Build {
    /// Reads the build files of a project. `paths` are those of all its files, from its folder, and
    /// `read` gives the text of one of them. Without what a build made: it would be taken for a part
    /// of the project.
    pub fn read<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        Self::read_with(paths, read, None, Part::ALL)
    }

    /// The same, with the rules of the Makefiles.
    fn read_rules<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
    ) -> (Self, Vec<targets::Rule>) {
        Self::read_all(paths, read, None, Part::ALL, true)
    }

    /// In how many parts it is worth reading a project, `most` at most. Several threads can each read one with
    /// [`Self::read_part`], since a project with hundreds of files of CMake takes several seconds. Each thread needs a
    /// stack of 8 MB.
    pub fn parts<'p>(paths: impl IntoIterator<Item = &'p str>, most: usize) -> usize {
        cmake::parts(paths, most)
    }

    /// One part of a project. [`Self::join`] puts them together.
    pub fn read_part<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
        number: usize,
        count: usize,
    ) -> Self {
        let part = Part {
            number,
            count,
            ..Part::ALL
        };
        Self::read_with(paths, read, None, part)
    }

    /// The whole project, from all its parts in order.
    pub fn join(parts: impl IntoIterator<Item = Self>) -> Self {
        let mut parts = parts.into_iter();
        let mut all = parts.next().unwrap_or_default();
        for mut part in parts {
            all.compiled.append(&mut part.compiled);
            all.products.append(&mut part.products);
            all.refused.append(&mut part.refused);
            all.not_read.append(&mut part.not_read);
            all.compiler = all.compiler.or(part.compiler);
            all.framework = all.framework.or(part.framework);
        }
        all.sort();
        all.not_read.dedup();
        all
    }

    fn sort(&mut self) {
        let compiled = &mut self.compiled;
        compiled.sort_by(|one, other| (&one.file, &one.place).cmp(&(&other.file, &other.place)));
        let products = &mut self.products;
        products.sort_by(|one, other| (&one.path, &one.place).cmp(&(&other.path, &other.place)));
        self.not_read.sort();
    }

    /// The same for only one configuration: what this one compiles, without any condition.
    pub fn read_one<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
        configuration: &dyn Configuration,
    ) -> Self {
        Self::read_with(paths, read, Some(configuration), Part::ALL)
    }

    fn read_with<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
        configuration: Option<&dyn Configuration>,
        part: Part,
    ) -> Self {
        Self::read_all(paths, read, configuration, part, false).0
    }

    fn read_all<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
        configuration: Option<&dyn Configuration>,
        part: Part,
        wants_rules: bool,
    ) -> (Self, Vec<targets::Rule>) {
        let paths: Vec<&str> = paths.into_iter().collect();
        let files = Files::new(paths, read);
        if part.number > 0 && !cmake::has_parts(&files) {
            return Default::default();
        }
        let mut conditions = Conditions::new(configuration);
        let mut found = make::read(&mut conditions, &files, wants_rules);
        if part.number > 0 {
            // The first one has it. It is only read to have the same conditions.
            found = make::Found::default();
        }
        found.join(cmake::read(&mut conditions, &files, part));
        if part.number == 0 {
            found.join(meson::read(&mut conditions, &files));
        }
        let ways = found.compiled.iter();
        let mut shown = Shown::new(&conditions);
        let compiled = ways.map(|one| compiled(&mut shown, one)).collect();
        let products = found.products.iter();
        let refused = found.refused.into_iter();
        let mut build = Self {
            compiled,
            products: products.map(|one| product(&mut shown, one)).collect(),
            refused: refused.map(|(file, when)| ((*file).into(), when)).collect(),
            not_read: found.not_read,
            compiler: found.compiler,
            framework: found.framework,
        };
        build.sort();
        let rules = found.targets.iter().map(|one| rule(&mut shown, one));
        (build, rules.collect())
    }
}

/// Linux, U-Boot, or another project made with Kbuild, for all the architectures and all the options.
pub struct Kbuild {
    /// The files that it compiles, in alphabetical order. A file is there once for each Makefile.
    pub files: Vec<KbuildFile>,
    /// The kernel, its modules, its libraries and its images.
    pub products: Vec<Product>,
    pub not_read: Vec<NotRead>,
    conditions: Conditions<'static>,
    /// One for each project in the folder.
    found: Vec<kbuild::Found>,
    options: Vec<Option<Kconfig>>,
}

/// Where the compiler looks for the headers of the C files that Kbuild compiles.
#[derive(Clone, Debug, Default)]
pub struct KbuildSearches {
    /// Each different one, once.
    pub all: Vec<KbuildSearch>,
    /// For each C file, the numbers of its own: one for each architecture that it can be compiled for. In
    /// alphabetical order.
    pub files: Vec<(Box<str>, Vec<usize>)>,
}

/// Where the compiler looks for the headers of a file, for one architecture.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KbuildSearch {
    /// In the order of the command. The one of the file itself is left out: only a build outside of the
    /// sources gives it.
    pub folders: Vec<KbuildFolder>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KbuildFolder {
    /// From the folder of the project. `None` when it is outside, or not known.
    pub path: Option<Box<str>>,
    pub kind: FolderKind,
    /// In all the builds that compile the file for this architecture. When it isn't sure, `false`.
    pub is_always: bool,
}

/// A macro that Kbuild gives to a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KbuildMacro {
    pub name: Box<str>,
    /// Each time the file is compiled. When it isn't sure, `false`.
    pub is_always: bool,
}

impl KbuildMacro {
    /// For a file that is compiled in two ways: only what both always give is always there.
    fn join(one: Vec<Self>, other: Vec<Self>) -> Vec<Self> {
        let is_always_in = |list: &[Self], name: &str| {
            let mut list = list.iter();
            list.any(|one| one.is_always && *one.name == *name)
        };
        let mut all = one.clone();
        let is_new = |new: &&Self| one.iter().all(|known| known.name != new.name);
        all.extend(other.iter().filter(is_new).cloned());
        for found in &mut all {
            found.is_always = is_always_in(&one, &found.name) && is_always_in(&other, &found.name);
        }
        all
    }
}

/// The options that each file needs, once the Kconfig files are read too.
#[derive(Debug)]
pub struct Together {
    files: HashMap<Box<str>, Vec<Arc<[Case]>>>,
}

impl Together {
    /// Whether two files can be compiled for the same build. When it isn't sure, they can: only what the
    /// options never allow is said to be impossible. A file that Kbuild doesn't compile can be anywhere.
    pub fn can_be(&self, one: &str, other: &str) -> bool {
        let (Some(one), Some(other)) = (self.files.get(one), self.files.get(other)) else {
            return true;
        };
        let mut pairs = one
            .iter()
            .flat_map(|one| other.iter().map(move |other| (one, other)));
        pairs.any(|(one, other)| can_be_together(one, other))
    }
}

/// An option of a project made with Kbuild, as its Kconfig files describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KbuildOption {
    /// `CONFIG_USB`
    pub name: Box<str>,
    pub kind: OptionKind,
    /// Where it is described.
    pub places: Vec<Place>,
    /// What it depends on.
    pub needs: Condition,
    /// The options that turn it on.
    pub selected_by: Vec<Box<str>>,
    /// The others of the same choice: only one of them is `y`.
    pub instead_of: Vec<Box<str>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionKind {
    /// `y`, or nothing.
    Bool,
    /// `y`, `m` for a module, or nothing.
    Tristate,
    /// A text or a number.
    Text,
}

impl Kbuild {
    /// `None` when there is no project made with Kbuild: `scripts/Makefile.build` is not there. How a file
    /// is compiled is only known by [`Kbuild::options`], and [`Build::read`] doesn't use Kbuild yet.
    pub fn read<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Self> {
        let paths: Vec<&str> = paths.into_iter().collect();
        let tops = paths.iter().filter_map(|path| {
            let top = path.strip_suffix(kbuild::SCRIPT)?;
            (top.is_empty() || top.ends_with('/')).then_some(top)
        });
        let tops: Vec<&str> = tops.collect();
        if tops.is_empty() {
            return None;
        }
        let made = tops.iter();
        let made = made.flat_map(|top| kbuild::MADE.map(|name| format!("{top}{name}")));
        let mut made: HashMap<String, String> = made.map(|path| (path, String::new())).collect();
        for top in &tops {
            made.extend(kbuild::generated::files(&paths, top, read));
        }
        let read = |path: &str| match made.get(path) {
            Some(text) => Some(text.clone()),
            None => read(path),
        };
        let all = paths.iter().copied().chain(made.keys().map(String::as_str));
        let files = Files::new(all, &read);
        let mut conditions = Conditions::new(None);
        let options = tops.iter();
        let options =
            options.map(|top| kconfig::read(&files, top, kbuild::has_stages(&files, top)));
        let mut options: Vec<_> = options.collect();
        let found = tops.iter().zip(&options).map(|(top, options)| {
            let switches = options.as_ref().map(Kconfig::switches);
            kbuild::read(&mut conditions, &files, top, switches.unwrap_or_default())
        });
        let mut found: Vec<_> = found.collect();
        let mut compiled = Vec::new();
        let mut products = Vec::new();
        let mut not_read = Vec::new();
        for (project, one) in found.iter_mut().enumerate() {
            let files = one.compiled.iter().enumerate();
            compiled.extend(files.map(|(number, file)| KbuildFile {
                file: (*file.file).into(),
                place: file.place.clone(),
                when: conditions.describe(file.when),
                number: (project, number),
            }));
            let mut shown = Shown::new(&conditions);
            products.extend(one.products.iter().map(|one| product(&mut shown, one)));
            not_read.append(&mut one.not_read);
            for (when, lost) in std::mem::take(&mut one.lost) {
                let options = options[project].as_mut();
                if options.is_none_or(|options| options.is_possible(&mut conditions, when)) {
                    not_read.push(lost);
                }
            }
        }
        compiled.sort_by(|one, other| (&one.file, &one.place).cmp(&(&other.file, &other.place)));
        not_read.sort();
        not_read.dedup();
        Some(Self {
            files: compiled,
            products,
            not_read,
            conditions,
            found,
            options,
        })
    }

    /// What the files of a build have in common, to compare them. It can be used by several threads.
    pub fn together(&mut self) -> Together {
        let mut files: HashMap<Box<str>, Vec<Arc<[Case]>>> = HashMap::default();
        for file in &self.files {
            let (project, number) = file.number;
            let Some(options) = &mut self.options[project] else {
                // Without the options, anything is possible.
                continue;
            };
            let when = self.found[project].compiled[number].when;
            let ways = files.entry(file.file.clone()).or_default();
            ways.push(options.cases(&mut self.conditions, when));
        }
        Together { files }
    }

    /// Where the compiler looks for the headers of each C file.
    pub fn searches(&mut self) -> KbuildSearches {
        let mut searches = KbuildSearches::default();
        for (found, options) in self.found.iter().zip(&mut self.options) {
            let mut all = Searches::new(found, std::mem::take(&mut searches.all));
            let files = found.compiled.iter();
            for file in files.filter(|file| file.file.ends_with(".c")) {
                let ways = all.of(&mut self.conditions, options, file);
                searches.files.push(((*file.file).into(), ways.to_vec()));
            }
            searches.all = all.all;
        }
        // A file is there once for each Makefile.
        searches.files.sort();
        searches.files.dedup_by(|(file, ways), (known, all)| {
            let is_same = file == known;
            if is_same {
                all.append(ways);
                all.sort_unstable();
                all.dedup();
            }
            is_same
        });
        searches
    }

    /// The macros that each C file gets, in alphabetical order.
    pub fn macros(&mut self) -> Vec<(Box<str>, Vec<KbuildMacro>)> {
        let mut files: Vec<(Box<str>, Vec<KbuildMacro>)> = Vec::new();
        for found in &self.found {
            let mut known = HashMap::default();
            let compiled = found.compiled.iter();
            files.extend(
                compiled
                    .filter(|file| file.file.ends_with(".c"))
                    .map(|file| {
                        let macros = found.macros(&mut self.conditions, file, &mut known);
                        ((*file.file).into(), macros)
                    }),
            );
        }
        files.sort_by(|(one, _), (other, _)| one.cmp(other));
        // A file is there once for each Makefile.
        files.dedup_by(|(file, macros), (known, all)| {
            let is_same = file == known;
            if is_same {
                *all = KbuildMacro::join(std::mem::take(all), std::mem::take(macros));
            }
            is_same
        });
        files
    }

    /// The names of all the options: `CONFIG_USB`.
    pub fn option_names(&self) -> Vec<String> {
        let names = self.options.iter().flatten().flat_map(Kconfig::names);
        names.map(|name| format!("CONFIG_{name}")).collect()
    }

    /// An option, from its name with or without `CONFIG_`.
    pub fn option(&mut self, name: &str) -> Option<KbuildOption> {
        let name = name.strip_prefix("CONFIG_").unwrap_or(name);
        let mut all = self.options.iter().flatten();
        let found = all.find_map(|options| options.show(&mut self.conditions, name))?;
        let names = |names: Vec<Rc<str>>| {
            let names = names.iter().map(|name| format!("CONFIG_{name}").into());
            names.collect()
        };
        Some(KbuildOption {
            name: format!("CONFIG_{name}").into(),
            kind: match found.kind {
                kconfig::Kind::Bool => OptionKind::Bool,
                kconfig::Kind::Tristate => OptionKind::Tristate,
                kconfig::Kind::Text => OptionKind::Text,
            },
            places: found.places,
            needs: self.conditions.describe(found.needs),
            selected_by: names(found.selected),
            instead_of: names(found.choice),
        })
    }

    /// The options whose value is not allowed by the Kconfig files in this configuration: none in a real
    /// one, and it is how this crate is checked.
    pub fn not_allowed(&mut self, configuration: &dyn Configuration) -> Vec<String> {
        let mut found = Vec::new();
        for options in self.options.iter_mut().flatten() {
            for name in options.names() {
                let name = format!("CONFIG_{name}");
                let limit = options.limit_of(&mut self.conditions, &name);
                let mut limit = limit.iter().flat_map(|limit| limit.iter());
                if limit.any(|limit| !self.conditions.can_hold(*limit, configuration)) {
                    found.push(name);
                }
            }
        }
        found
    }

    /// How a C file is compiled: its folders and its macros.
    pub fn options(&mut self, file: &KbuildFile) -> Compiled {
        let (project, number) = file.number;
        let found = &self.found[project];
        let options = found.options(&mut self.conditions, &found.compiled[number]);
        compiled(&mut Shown::new(&self.conditions), &options)
    }
}

/// The readable forms of the conditions. Hundreds of files often have the same ones.
struct Shown<'a, 'c> {
    conditions: &'a Conditions<'c>,
    known: HashMap<When, Condition>,
    /// The files of a program or of a library often have the same folders.
    folders: HashMap<Box<[FolderOption]>, Arc<[Folder]>>,
}

impl<'a, 'c> Shown<'a, 'c> {
    fn new(conditions: &'a Conditions<'c>) -> Self {
        Self {
            conditions,
            known: HashMap::default(),
            folders: HashMap::default(),
        }
    }

    fn folders(&mut self, all: &[FolderOption]) -> Arc<[Folder]> {
        if let Some(known) = self.folders.get(all) {
            return known.clone();
        }
        let found = all.iter().map(|folder| Folder {
            when: self.when(folder.when),
            kind: folder.kind,
            path: folder.path.as_deref().map(Into::into),
            text: (*folder.text).into(),
        });
        let found: Arc<[Folder]> = found.collect();
        self.folders.insert(all.into(), found.clone());
        found
    }

    fn when(&mut self, when: When) -> Condition {
        let known = self.known.entry(when);
        known
            .or_insert_with(|| self.conditions.describe(when))
            .clone()
    }
}

fn product(shown: &mut Shown, found: &make::Product) -> Product {
    let conditions = shown.conditions;
    let name = |path: &str| describe(conditions, path).into();
    let mut paths = |words: &[Word]| {
        let words = words.iter();
        let paths = words.map(|word| (shown.when(word.when), name(&word.text)));
        paths.collect()
    };
    let (files, missing) = (paths(&found.files), paths(&found.missing));
    let libraries = found.libraries.iter().map(|(word, is_inside)| Library {
        when: shown.when(word.when),
        name: name(&word.text),
        is_inside: *is_inside,
    });
    Product {
        path: name(&found.path),
        kind: found.kind,
        place: found.place.clone(),
        libraries: libraries.collect(),
        when: shown.when(found.when),
        files,
        missing,
    }
}

/// The readable form of a target.
fn rule(shown: &mut Shown, target: &make::targets::Target) -> targets::Rule {
    let conditions = shown.conditions;
    let name = |name: &make::targets::Name| -> Box<str> {
        let text = if name.is_name { &name.text } else { &name.path };
        describe(conditions, text).into()
    };
    let is_object = |name: &make::targets::Name| make::targets::is_object(&name.path);
    let (objects, others): (Vec<_>, Vec<_>) =
        target.needs.iter().partition(|(_, name)| is_object(name));
    targets::Rule {
        is_name: target.name.is_name,
        name: name(&target.name),
        place: target.place.clone(),
        when: shown.when(target.when),
        needs: others
            .into_iter()
            .map(|(when, one)| (shown.when(*when), name(one)))
            .collect(),
        objects: objects.len(),
    }
}

/// The readable form of a command.
fn compiled(shown: &mut Shown, command: &make::Compile) -> Compiled {
    let folders = shown.folders(&command.folders);
    let macros = command.macros.iter().map(|one| Macro {
        when: shown.when(one.when),
        name: (*one.name).into(),
        value: one.value.as_deref().map(Into::into),
    });
    let macros = macros.collect();
    let included = command.included.iter();
    let included = included.map(|word| (shown.when(word.when), (*word.text).into()));
    let included = included.collect();
    let unknown = command.unknown.iter().filter_map(|word: &Word| {
        let unknown = word.text.chars().next().and_then(unknown_of)?;
        let name = shown.conditions.get(unknown).clone();
        Some((shown.when(word.when), name))
    });
    let unknown = unknown.collect();
    Compiled {
        file: (*command.files[0].text).into(),
        place: command.place.clone(),
        when: shown.when(command.when),
        folders,
        macros,
        included,
        unknown,
    }
}
