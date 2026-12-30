//! Where the headers are, from the commands that a build left behind: `compile_commands.json`. Only for the files that no build file
//! explains, as those of Meson, Bazel or SCons: these tools are not read.
//!
//! It is only one build, so its macros say nothing here. A header that is not in its folders can still be any one with its name.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use build_files::{Build, Command, FolderKind, OneBuild};
use c_parser::{BuildWhen, NamedPath, SearchFolder, SearchPath};

use super::disk::BuildTexts;
use super::has_files;
use super::left;
use super::selected::cleaned;
use super::system::SystemFolders;

const NAME: &str = "compile_commands.json";

/// Where most tools write it. They are asked even when they are not there: the project is read again once they are.
const USUAL: [&str; 3] = [
    NAME,
    "build/compile_commands.json",
    "builddir/compile_commands.json",
];

/// What the commands say.
#[derive(Debug, Default)]
pub struct Commands {
    /// The ways to compile each file, in order.
    pub ways: BTreeMap<String, Vec<SearchPath>>,
    /// The file that has the commands of each file.
    pub by: HashMap<Box<str>, Box<str>>,
    /// The headers of `-include` of each file.
    pub included: Vec<(Box<str>, Vec<Box<str>>)>,
    /// The folders outside the project, in the order where they are found.
    outside: Vec<PathBuf>,
    /// Those inside: the build can write headers there.
    inside: Vec<PathBuf>,
    /// The folder of the project.
    root: PathBuf,
    /// The compiler, when it isn't the one of this computer, and its `--sysroot`.
    compiler: Option<(PathBuf, Option<PathBuf>)>,
}

impl Commands {
    /// `paths` are all the files of the project. `has_kbuild`: Kbuild says enough of them.
    pub fn read(texts: &BuildTexts, paths: &[String], build: &Build, has_kbuild: bool) -> Self {
        let known: HashSet<&str> = build.compiled.iter().map(|one| &*one.file).collect();
        let is_left = |path: &str| path.ends_with(".c") && !known.contains(path);
        if has_kbuild || !paths.iter().any(|path| is_left(path)) {
            return Self::default();
        }
        // The other builds have other folders.
        let all = left::commands(texts.folder()).into_iter();
        let own = all.filter(|one| texts.leftovers.has(&one.build));
        let mut names: Vec<String> = own.map(|one| one.path).collect();
        let is_away = |name: &&str| !texts.folder().join(name).exists();
        names.extend(USUAL.iter().copied().filter(is_away).map(str::to_owned));
        let root = texts.folder();
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
        let mut found = Self::default();
        let mut compilers: HashSet<Option<(PathBuf, Option<PathBuf>)>> = HashSet::new();
        let mut known = (HashSet::new(), HashMap::new());
        for name in names {
            let text = texts.read(&name);
            let build = text.and_then(|text| OneBuild::read(&name, &text));
            for one in build.and_then(|build| build.commands).into_iter().flatten() {
                let path = cleaned(Path::new(&one.file));
                let path = path.strip_prefix(&root).ok().and_then(Path::to_str);
                let Some(path) = path.filter(|path| {
                    is_left(path) && paths.binary_search_by(|one| (**one).cmp(path)).is_ok()
                }) else {
                    continue;
                };
                compilers.insert(other_compiler(&one));
                let by = found.by.entry(path.into());
                by.or_insert_with(|| name.as_str().into());
                found.add(path, &one, (&root, paths), &mut known);
            }
        }
        // With several ones, nothing says which headers are the right ones.
        if compilers.len() == 1 {
            found.compiler = compilers.into_iter().next().flatten();
        }
        found.included.sort();
        found.root = root;
        found
    }

    fn add(
        &mut self,
        path: &str,
        one: &Command,
        (root, paths): (&Path, &[String]),
        (seen, there): &mut (HashSet<PathBuf>, HashMap<PathBuf, bool>),
    ) {
        let mut folders: Vec<&(FolderKind, String)> = one.folders.iter().collect();
        folders.sort_by_key(|(kind, _)| *kind);
        let mut own = Vec::new();
        let mut all = Vec::new();
        for (kind, folder) in folders {
            let folder = cleaned(Path::new(folder));
            all.push(folder.clone());
            let inside = folder.strip_prefix(root).ok().and_then(Path::to_str);
            if let Some(inside) = inside.filter(|inside| has_files(paths, inside)) {
                own.push(SearchFolder {
                    path: inside.into(),
                    when: BuildWhen::Always,
                    is_quoted: *kind == FolderKind::Quoted,
                });
            }
            if !seen.insert(folder.clone()) || !folder.is_dir() {
                continue;
            }
            match inside {
                Some(_) => self.inside.push(folder),
                None => self.outside.push(folder),
            }
        }
        let way = SearchPath {
            folders: own.into(),
            when: BuildWhen::Sometimes,
            // Another build can have other folders.
            is_open: true,
            has_unknown_folder: true,
            ..SearchPath::default()
        };
        let ways = self.ways.entry(path.to_owned()).or_default();
        if !ways.contains(&way) {
            ways.push(way);
        }
        let is_first = ways.len() == 1;
        let mut is_there = |path: &Path| {
            let known = there.entry(path.to_owned());
            *known.or_insert_with(|| path.is_file())
        };
        // As the compiler does it: from the folder of the command first.
        let mut included = Vec::new();
        for name in &one.included {
            let first = [cleaned(&Path::new(&one.folder).join(name))];
            let others = all.iter().map(|folder| cleaned(&folder.join(name)));
            let Some(file) = first.into_iter().chain(others).find(|file| is_there(file)) else {
                continue;
            };
            let inside = file.strip_prefix(root).ok().and_then(Path::to_str);
            let inside = inside.filter(|inside| {
                paths
                    .binary_search_by(|one| one.as_str().cmp(inside))
                    .is_ok()
            });
            let whole = inside.or(file.to_str());
            included.extend(whole.map(Box::from));
        }
        // Only what all the commands of a file have.
        let known = self.included.iter_mut().find(|(one, _)| **one == *path);
        match known {
            Some((_, known)) => known.retain(|one| included.contains(one)),
            None if is_first && !included.is_empty() => {
                self.included.push((path.into(), included));
            }
            None => {}
        }
    }

    /// The folders where a build wrote headers, from the build files that it also wrote.
    pub fn add_made(&mut self, root: &Path, folders: impl IntoIterator<Item = PathBuf>) {
        self.root = fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
        for folder in folders {
            let folder = cleaned(&self.root.join(folder));
            if folder.is_dir() && !self.inside.contains(&folder) {
                self.inside.push(folder);
            }
        }
    }

    /// Adds the folders of the commands to those of the system.
    pub fn folders(&self, system: SystemFolders) -> SystemFolders {
        if self.ways.is_empty() && self.inside.is_empty() {
            return system;
        }
        let system = match &self.compiler {
            Some((compiler, root)) => system.of_compiler_at(compiler, root.as_deref()),
            None => system,
        };
        system.with_commands(&self.outside, &self.inside, &self.root)
    }
}

/// The compiler of a command, when it isn't the one of this computer.
fn other_compiler(one: &Command) -> Option<(PathBuf, Option<PathBuf>)> {
    let compiler = PathBuf::from(one.compiler.as_ref()?);
    let is_usual = one.is_native
        && ["/usr/bin", "/bin", ""].iter().any(|folder| {
            compiler
                .parent()
                .is_some_and(|own| own == Path::new(folder))
        });
    (!is_usual).then(|| (compiler, one.system.as_ref().map(PathBuf::from)))
}

/// The macros of the build files that are the path of a header: `-DCONFIG_FILE='"a.h"'`.
pub fn named_paths(build: &Build) -> Vec<NamedPath> {
    let macros = build.compiled.iter().flat_map(|one| &one.macros);
    let mut known = HashSet::new();
    let found = macros.filter_map(|one| {
        let value = one.value.as_deref().filter(|value| value.contains('.'))?;
        // The same ones are in thousands of files.
        known.insert((&one.name, value)).then_some(())?;
        NamedPath::read(&one.name, &value.replace('\\', ""))
    });
    found.collect()
}

/// The headers of the project that the build files always give to a file, with `-include`.
pub fn always_included(build: &Build, paths: &[String]) -> Vec<(Box<str>, Vec<Box<str>>)> {
    let mut found: BTreeMap<&str, Vec<Box<str>>> = BTreeMap::new();
    for one in build.compiled.iter().filter(|one| one.file.ends_with(".c")) {
        let own = one.included.iter().filter(|(when, path)| {
            *when == build_files::Condition::Always
                && paths.binary_search_by(|one| (**one).cmp(path)).is_ok()
        });
        let own: Vec<Box<str>> = own.map(|(_, path)| path.clone()).collect();
        found
            .entry(&one.file)
            .and_modify(|known| known.retain(|path| own.contains(path)))
            .or_insert(own);
    }
    let found = found.into_iter().filter(|(_, list)| !list.is_empty());
    found.map(|(path, list)| (path.into(), list)).collect()
}
