//! Reads a project from the disk, on all the processor cores, and gives the linker what the build files say.
//! The commands and the LSP server both use it.

#[path = "disk.rs"]
mod disk;
#[path = "../../build-files/src/bin/build-files/files.rs"]
pub mod files;
#[path = "folders.rs"]
mod folders;
#[path = "framework.rs"]
mod framework;
mod index;
#[path = "modes.rs"]
mod modes;
#[path = "other.rs"]
mod other;
#[path = "pointers.rs"]
mod pointers;
mod selected;
#[path = "system.rs"]
mod system;
#[path = "together.rs"]
mod together;

pub use beyond_c::text_of;
pub use build_files::VARIABLES;
pub use disk::{
    BuildFiles, BuildTexts, Difference, Stamp, Stamps, changed_files, committed, difference,
    files_with_word, index_of, is_built_otherwise, is_ignored, untracked_files,
};
use folders::FolderConditions;
pub use framework::{Installed, Written};
pub use index::IndexFile;
pub use modes::Modes;
pub use other::{has_other_names, other_file};
pub use pointers::follow_pointers;
pub use selected::{SelectedBuild, Ways, builds};
pub use system::{System, SystemFolders};
pub use together::Built;
use together::Reading;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use build_files::{
    Build, Compiled, Condition, Folder, FolderKind, Framework, KbuildMacro, KbuildSearches,
    ProductKind, Unknown,
};
use c_linker::{
    FileContent, FileId, GivenMacro, Kept, OtherFile, Part, Program, Project, SavedProject,
    TextHash,
};
use c_parser::{
    BuildWhen, IncludedFiles, Includes, Macros, SearchFolder, SearchPath, Source, is_template,
};

/// Files in other languages that can include a C header.
const OTHERS: [&str; 10] = [
    "S", "cpp", "cc", "cxx", "hpp", "hh", "hxx", "inl", "dts", "dtsi",
];

/// Where the files of a project are read: on the disk, except for those that an editor is changing.
#[derive(Clone, Copy)]
pub struct Reader<'a> {
    pub folder: &'a Path,
    /// The text of a file that is open in an editor, from its path in the project.
    pub open: &'a (dyn Fn(&str) -> Option<Vec<u8>> + Sync),
    /// The files to read that git doesn't track, from the folder of the project.
    pub added: &'a [String],
    /// Called when one more hundredth of the C files is read, with their number out of 100.
    pub progress: &'a (dyn Fn(usize) + Sync),
}

impl<'a> Reader<'a> {
    /// Only the disk.
    pub fn new(folder: &'a Path) -> Self {
        Self {
            folder,
            open: &|_| None,
            added: &[],
            progress: &|_| {},
        }
    }

    fn read(&self, path: &str) -> io::Result<Vec<u8>> {
        if let Some(text) = (self.open)(path) {
            return Ok(text);
        }
        let path = self.folder.join(path);
        with_path(&path, fs::read(&path))
    }
}

/// Reads every `.c` and `.h` file of a folder, and the other files that they include. Those that
/// can't be read are reported and left out.
pub fn project(folder: &Path) -> io::Result<Project> {
    let (project, _) = project_and_build(folder, Modes::default())?;
    Ok(project)
}

/// The same, with what Kbuild says of the files, for Linux and U-Boot.
pub fn project_and_build(folder: &Path, modes: Modes) -> io::Result<(Project, Option<Built>)> {
    let found = read_project(&Reader::new(folder), modes)?;
    Ok((found.project, found.built))
}

/// What is known of a project.
pub struct Found {
    pub project: Project,
    pub built: Option<Built>,
    /// What the other build files say of each C file.
    pub ways: Arc<Ways>,
    /// Where its compiler looks for the headers of the system.
    pub system: SystemFolders,
    /// What it uses outside its folder, and that is nowhere on the disk.
    pub missing: Option<&'static Framework>,
    /// All its files, with those that are not read, and what they were on the disk before the reading.
    pub stamps: Stamps,
    /// The files that say how it is built. Some of them are not files of the project, or don't exist yet.
    pub build: BuildFiles,
    /// How many C files were really read.
    pub count: usize,
    /// What Kbuild says, when it is not known yet. Until then, some answers have too many places. It only happens with
    /// [`read_with_index`].
    pub late: Option<Late>,
}

/// What Kbuild says of a project that is already read.
pub struct Late {
    reading: Reading,
    texts: BuildTexts,
    given: GivenMacros,
}

/// The same, once it is known.
pub struct Settled {
    built: Option<Built>,
    files: BuildFiles,
    given: GivenMacros,
}

/// The macros that the build files give to each file.
type GivenMacros = HashMap<String, Vec<GivenMacro>>;

impl Late {
    /// Waits for it.
    pub fn wait(self) -> Settled {
        Settled {
            built: self.reading.end(),
            files: self.texts.files(),
            given: self.given,
        }
    }
}

impl Settled {
    /// Gives it to the project. It is then the same as if Kbuild had been read first.
    pub fn apply(self, project: &mut Project) -> (Option<Built>, BuildFiles) {
        set_built(project, self.built.as_ref(), self.given);
        (self.built, self.files)
    }
}

fn set_built(project: &mut Project, built: Option<&Built>, mut given: GivenMacros) {
    let of_kbuild = built.iter().flat_map(|built| built.macros.iter());
    for (file, macros) in of_kbuild {
        add_given(&mut given, file, macros);
    }
    let given = given.iter();
    project.set_given_macros(given.map(|(path, macros)| (path.as_str(), macros.clone())));
    if let Some(built) = built.cloned() {
        project.set_apart(move |one, other| built.is_never(one, other));
    }
}

/// The same, when some files are open in an editor.
pub fn read_project(reader: &Reader, modes: Modes) -> io::Result<Found> {
    Prepared::read(reader, modes)?.finish(reader, Old::Nothing)
}

/// The same with what the last reading left on the disk. The result is the same as without it: a file is read again when it
/// has changed, or when something that it contains can mean something else.
pub fn read_with_index(reader: &Reader, modes: Modes, index: &IndexFile) -> io::Result<Found> {
    thread::scope(|scope| {
        let saved = scope.spawn(|| index.load());
        let prepared = Prepared::read(reader, modes)?;
        // A mistake there is not worth more than a slow start.
        let saved = saved.join().ok().flatten();
        prepared.finish(
            reader,
            saved.map_or(Old::Nothing, |saved| Old::Saved(Box::new(saved))),
        )
    })
}

/// What is known from an older reading.
pub enum Old {
    Nothing,
    Project(Box<Project>),
    Saved(Box<SavedProject>),
}

/// The first part of the reading of a project: everything but the content of its C files, which takes the longest. It
/// doesn't need an older reading, so this one can still answer in the meantime.
pub struct Prepared {
    /// The files of the project, with those that are not read, and what they were on the disk.
    stamps: Stamps,
    texts_of_build: BuildTexts,
    /// The C files, and the other ones that they include, in order.
    paths: Vec<String>,
    texts: HashMap<String, TextHash>,
    macros: Macros,
    others: Vec<Includes>,
    other_files: Vec<OtherFile>,
    unused_templates: Vec<String>,
    given: GivenMacros,
    programs: Vec<Program>,
    conditions: (Vec<c_parser::Condition>, HashMap<String, usize>),
    /// The files that another tool can put in programs that nobody knows.
    unknown: HashSet<String>,
    built: BuiltLater,
    ways: Arc<Ways>,
    system: SystemFolders,
    missing: Option<&'static Framework>,
}

/// What Kbuild says, that is found on another thread.
enum BuiltLater {
    Reading(Option<Reading>),
    Known(Option<Built>),
}

impl BuiltLater {
    fn end(self) -> Option<Built> {
        match self {
            Self::Reading(reading) => reading.and_then(Reading::end),
            Self::Known(built) => built,
        }
    }
}

impl Prepared {
    pub fn read(reader: &Reader, modes: Modes) -> io::Result<Self> {
        let folder = reader.folder;
        let mut paths = disk::paths(folder, reader.added, modes)?;
        // Before they are read: a file that changes in the meantime then has another one.
        let stamp = |path: &String| Ok((path.clone(), Stamp::of(&folder.join(path))));
        let stamps = in_parallel(&paths, stamp)?.into_iter().collect();
        let texts_of_build = BuildTexts::new(folder);
        // Without them, nothing is known of the build.
        let made: &[String] = if modes.build_files { &paths } else { &[] };
        let build = read_build(&texts_of_build, made);
        let framework = framework::of_build(&texts_of_build, &build, made);
        let built = Built::start(texts_of_build.clone(), made, &build);
        let mut conditions = FolderConditions::new(&build);
        let mut searched = search_paths(&build, &paths, &mut conditions);
        // What Kbuild compiles is only known later.
        let has_kbuild = built.as_ref().is_some_and(Reading::has_searches);
        let is_compiled =
            |path: &str| searched.contains_key(path) || has_kbuild && path.ends_with(".c");
        let read = |path: &str| reader.read(path);
        let code: Vec<_> = paths
            .iter()
            .filter(|path| is_c_file(path) || is_template(path) || is_other(path))
            .collect();
        let found = in_parallel(&code, |path| {
            let bytes = match read(path) {
                Ok(bytes) => bytes,
                Err(error) => return Ok(Err((path.to_string(), error))),
            };
            let mut included = IncludedFiles::default();
            let text = (path.to_string(), TextHash::new(&bytes));
            if is_other(path) {
                return Ok(Ok((included, Some(Includes::find(path, &bytes)), text)));
            }
            included.add(path, &bytes);
            // What a compiled file includes says who sees each header.
            let own = is_compiled(path).then(|| Includes::find(path, &bytes));
            Ok(Ok((included, own, text)))
        })?;
        if let Some(built) = &built {
            add_kbuild(&mut searched, &built.searches(), &paths);
        }
        let with_names: Vec<&String> = paths.iter().filter(|path| has_other_names(path)).collect();
        // One that can't be read has no names.
        let other_files = in_parallel(&with_names, |path| {
            Ok(read(path).ok().and_then(|bytes| other_file(path, &bytes)))
        })?;
        let mut included = IncludedFiles::default();
        let mut others = Vec::new();
        let mut compiled = Vec::new();
        let mut texts = HashMap::new();
        let mut lost = HashSet::new();
        for found in found {
            match found {
                Ok((found, includes, (path, text))) => {
                    texts.insert(path, text);
                    included.join(found);
                    let Some(includes) = includes else {
                        continue;
                    };
                    match searched.remove(&*includes.path) {
                        Some(ways) => compiled.push((includes, ways)),
                        None if includes.path.ends_with(".c") => {}
                        None => others.push(includes),
                    }
                }
                Err((path, error)) => {
                    eprintln!("left out: {error}");
                    lost.insert(path);
                }
            }
        }
        let is_there = |path: &&String| !lost.contains(*path);
        let headers = included.headers(paths.iter().filter(is_there).cloned());
        let found = in_parallel(&headers, |path| {
            let mut macros = Macros::default();
            macros.add(path, &Source::of_file(path, &read(path)?));
            Ok(macros)
        })?;
        let mut macros = Macros::default();
        for found in found {
            macros.join(found);
        }
        macros.set_search_paths(compiled);
        macros.headers().prepare();
        paths.retain(|path| {
            let is_read = is_c_file(path) || headers.binary_search(path).is_ok();
            is_read && !lost.contains(path)
        });
        let given = given_macros(&build, &paths).into_iter();
        let given = given.map(|(path, macros)| (path.to_owned(), macros));
        let given = given.collect();
        let programs = programs(&build, &mut conditions);
        // Another tool can put a file in programs that nobody knows.
        let has_other_tool = other_tools(&build, &paths);
        let ways = Arc::new(Ways::new(&build, &has_other_tool));
        let unknown = paths.iter().filter(|path| has_other_tool(path));
        let unknown = unknown.cloned().collect();
        let system = SystemFolders::new(build.compiler);
        Ok(Self {
            stamps,
            texts_of_build,
            texts,
            macros,
            others,
            other_files: other_files.into_iter().flatten().collect(),
            unused_templates: included.unused_templates(&headers),
            given,
            programs,
            conditions: conditions.end(),
            unknown,
            built: BuiltLater::Reading(built),
            ways,
            missing: build.framework.filter(|_| framework.is_none()),
            system: system.with(framework),
            paths,
        })
    }

    /// Waits for everything that is still being read.
    pub fn wait(self) -> Self {
        Self {
            built: BuiltLater::Known(self.built.end()),
            ..self
        }
    }

    /// The second part. What can't have changed since an older reading is not read again.
    pub fn finish(self, reader: &Reader, old: Old) -> io::Result<Found> {
        let macros = self.macros;
        // A file that is not in the first part was included by its extension, or is a template.
        let read = |path: &str| reader.read(path);
        let missing = self
            .paths
            .iter()
            .filter(|path| !self.texts.contains_key(*path));
        let missing = missing.map(|path| Ok((path.clone(), TextHash::new(&read(path)?))));
        let missing: HashMap<String, TextHash> = missing.collect::<io::Result<_>>()?;
        let texts = self.paths.iter().map(|path| {
            let text = self.texts.get(path).or_else(|| missing.get(path));
            (path.as_str(), *text.expect("all of them are there"))
        });
        let is_saved = matches!(old, Old::Saved(_));
        let kept = match old {
            Old::Nothing => Kept::default(),
            Old::Project(old) => old.keep(&macros, texts),
            Old::Saved(old) => old.keep(&macros, texts),
        };
        let left = self.paths.iter().filter(|path| !kept.has(path));
        let left: Vec<&String> = left.collect();
        let count = AtomicUsize::new(0);
        let contents = in_parallel(&left, |path| {
            let bytes = read(path)?;
            let content = FileContent::read(path, &Source::of_file(path, &bytes), &macros);
            let before = count.fetch_add(1, Ordering::Relaxed);
            let percent = |count: usize| count * 100 / left.len();
            if percent(before + 1) > percent(before) {
                (reader.progress)(percent(before + 1));
            }
            Ok(content)
        })?;
        let count = contents.len();
        let paths = self.paths.iter().map(String::as_str);
        let mut project = Project::with_kept(macros, kept, paths, contents);
        let (built, late) = match self.built {
            // It would be the only thing to wait for.
            BuiltLater::Reading(Some(reading)) if is_saved && !reading.is_ready() => {
                let late = Late {
                    reading,
                    texts: self.texts_of_build.clone(),
                    given: self.given.clone(),
                };
                (None, Some(late))
            }
            built => (built.end(), None),
        };
        set_built(&mut project, built.as_ref(), self.given);
        let (conditions, counts) = self.conditions;
        project.set_folder_conditions(conditions, &counts);
        project.set_programs(&self.programs, |path| !self.unknown.contains(path));
        project.add_others(self.others);
        project.set_other_files(self.other_files);
        project.add_unused_templates(self.unused_templates);
        Ok(Found {
            project,
            built,
            ways: self.ways,
            system: self.system,
            missing: self.missing,
            stamps: self.stamps,
            build: self.texts_of_build.files(),
            count,
            late,
        })
    }
}

/// What the build files link together.
fn programs<'b>(build: &'b Build, conditions: &mut FolderConditions<'b>) -> Vec<Program> {
    // An image has the same files as its program.
    let linked = build.products.iter();
    let linked = linked.filter(|one| one.kind != ProductKind::Image);
    let programs = linked.map(|one| {
        let mut part = |when: &'b Condition, path: &str| Part {
            path: path.into(),
            when: conditions.when(when),
        };
        let files = one.files.iter();
        let files = files.map(|(when, path)| part(when, path)).collect();
        let libraries = one.libraries.iter().filter(|library| library.is_inside);
        let libraries = libraries.map(|one| part(&one.when, &one.name)).collect();
        Program {
            name: one.path.clone(),
            when: conditions.when(&one.when),
            is_static: one.kind == ProductKind::StaticLibrary,
            files,
            libraries,
        }
    });
    programs.collect()
}

/// The one of the first thread, on Linux.
const STACK: usize = 8 << 20;

/// Reads the Makefiles of a project, without running them.
pub fn read_build(texts: &BuildTexts, paths: &[String]) -> Build {
    let read = |path: &str| texts.read(path);
    let names = || paths.iter().map(String::as_str);
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    let count = Build::parts(names(), threads);
    let read_part = |number| Build::read_part(names(), &read, number, count);
    // The conditions are trees, and some of them are deep.
    let start = || thread::Builder::new().stack_size(STACK);
    thread::scope(|scope| {
        let others = (1..count).map(|number| {
            let started = start().spawn_scoped(scope, move || read_part(number));
            started.expect("the computer has room for a thread")
        });
        let others: Vec<_> = others.collect();
        let first = read_part(0);
        let others = others.into_iter();
        let others = others.map(|other| other.join().expect("a thread crashed"));
        Build::join(std::iter::once(first).chain(others))
    })
}

/// Whether a file is also compiled by a tool that is not read yet: the file of this tool is in one of
/// the folders around it. It can also be a file of CMake that nobody knows how to start.
fn other_tools(build: &Build, paths: &[String]) -> impl Fn(&str) -> bool + use<> {
    let tools = ["meson.build", "SConstruct", "BUILD.bazel"];
    let folder_of = |path: &str| {
        path.rsplit_once('/')
            .map_or("", |(folder, _)| folder)
            .to_owned()
    };
    let is_tool = |path: &&String| tools.contains(&path.rsplit('/').next().unwrap_or(path));
    let mut folders: HashSet<String> = paths
        .iter()
        .filter(is_tool)
        .map(|path| folder_of(path))
        .collect();
    // The line is only known for what is read.
    let unread = build
        .not_read
        .iter()
        .map(|one| &one.place)
        .filter(|place| place.line == 0);
    let unread = unread.filter(|place| place.file.ends_with("CMakeLists.txt"));
    folders.extend(unread.map(|place| folder_of(&place.file)));
    move |file| {
        let ends = file.match_indices('/').map(|(end, _)| end);
        let mut around = [""].into_iter().chain(ends.map(|end| &file[..end]));
        around.any(|folder| folders.contains(folder))
    }
}

/// The macros that the commands give to each C file. A file can be compiled in several ways.
pub fn given_macros<'b>(build: &'b Build, paths: &[String]) -> HashMap<&'b str, Vec<GivenMacro>> {
    let has_other_tool = other_tools(build, paths);
    let mut ways: HashMap<&str, Vec<&Compiled>> = HashMap::new();
    for one in build.compiled.iter().filter(|one| one.file.ends_with(".c")) {
        ways.entry(&one.file).or_default().push(one);
    }
    let given = ways.into_iter().map(|(file, ways)| {
        let is_always_in = |way: &&Compiled, name: &str| {
            let mut macros = way.macros.iter();
            macros.any(|one| *one.name == *name && one.when == Condition::Always)
        };
        let all = ways.iter().flat_map(|way| &way.macros);
        let macros = all.map(|one| GivenMacro {
            name: one.name.clone(),
            is_always: ways.iter().all(|way| is_always_in(way, &one.name)) && !has_other_tool(file),
        });
        (file, macros.collect())
    });
    given.collect()
}

/// Adds the macros that Kbuild gives to a file. When a Makefile also compiles it, only what both always give is
/// always there.
fn add_given(given: &mut HashMap<String, Vec<GivenMacro>>, file: &str, macros: &[KbuildMacro]) {
    let macros = macros.iter().map(|one| GivenMacro {
        name: one.name.clone(),
        is_always: one.is_always,
    });
    let macros: Vec<_> = macros.collect();
    let Some(known) = given.get_mut(file) else {
        given.insert(file.to_owned(), macros);
        return;
    };
    let is_always_in = |list: &[GivenMacro], name: &str| {
        let mut list = list.iter();
        list.any(|one| one.is_always && *one.name == *name)
    };
    let mut all = known.clone();
    all.extend(macros.iter().cloned());
    for one in &mut all {
        one.is_always = is_always_in(known, &one.name) && is_always_in(&macros, &one.name);
    }
    *known = all;
}

/// Whether a folder contains a file of the project. Otherwise, it is made by the build.
fn has_files(paths: &[String], folder: &str) -> bool {
    let inside = format!("{folder}/");
    let start = paths.partition_point(|path| *path < inside);
    let is_inside = |path: &String| path.starts_with(&inside);
    folder.is_empty() || paths.get(start).is_some_and(is_inside)
}

/// Adds where the headers of the files that Kbuild compiles are. One that is not there is made by the build:
/// it isn't in the project.
fn add_kbuild<'b>(
    searched: &mut HashMap<&'b str, Vec<SearchPath>>,
    searches: &KbuildSearches,
    paths: &'b [String],
) {
    let ways = searches.all.iter().map(|search| {
        let mut folders: Vec<_> = search.folders.iter().collect();
        folders.sort_by_key(|folder| folder.kind);
        let folders = folders.into_iter().filter_map(|folder| {
            let path = folder.path.as_ref()?;
            has_files(paths, path).then(|| SearchFolder {
                path: path.clone(),
                when: match folder.is_always {
                    true => BuildWhen::Always,
                    false => BuildWhen::Sometimes,
                },
                is_quoted: folder.kind == FolderKind::Quoted,
            })
        });
        SearchPath {
            folders: folders.collect(),
            when: BuildWhen::Sometimes,
            ..SearchPath::default()
        }
    });
    let ways: Vec<_> = ways.collect();
    for (file, numbers) in &searches.files {
        // The path of the project: it lives longer.
        let Ok(at) = paths.binary_search_by(|path| path.as_str().cmp(file)) else {
            continue;
        };
        let known = searched.entry(&paths[at]).or_default();
        known.extend(numbers.iter().map(|&number| ways[number].clone()));
    }
}

/// Where the compiler looks for the headers of each C file, for all the ways to compile it.
fn search_paths<'f, 'b: 'f>(
    build: &'b Build,
    paths: &'f [String],
    conditions: &mut FolderConditions<'b>,
) -> HashMap<&'f str, Vec<SearchPath>> {
    let has_other_tool = other_tools(build, paths);
    let unknown = || SearchPath {
        is_unknown: true,
        ..SearchPath::default()
    };
    let mut found: HashMap<&str, Vec<SearchPath>> = HashMap::new();
    let compiled = build.compiled.iter().filter(|one| one.file.ends_with(".c"));
    let mut compiled = compiled.peekable();
    if compiled.peek().is_none() {
        return found;
    }
    // They can include the same headers as the files of the Makefiles.
    let others = paths
        .iter()
        .filter(|path| path.ends_with(".c") && has_other_tool(path));
    found.extend(others.map(|path| (path.as_str(), vec![unknown()])));
    let mut known = HashMap::new();
    for one in compiled {
        // The files of a program often share the same list, and it can have hundreds of folders.
        let list = Arc::as_ptr(&one.folders);
        let known = known.entry(list);
        let mut way = known
            .or_insert_with(|| search_path(&one.folders, paths, conditions))
            .clone();
        way.when = conditions.when(&one.when);
        // `./configure` can add folders of the project. The options of the user usually don't.
        let is_configured = |unknown: &Unknown| matches!(unknown, Unknown::Configure(_));
        way.has_unknown_folder = one.unknown.iter().any(|(_, one)| is_configured(one));
        way.is_open |= way.has_unknown_folder;
        found.entry(&one.file).or_default().push(way);
    }
    found
}

/// The folders of a command that are in the project.
fn search_path<'b>(
    folders: &'b [Folder],
    paths: &[String],
    conditions: &mut FolderConditions<'b>,
) -> SearchPath {
    let mut way = SearchPath::default();
    let mut inside = Vec::with_capacity(folders.len());
    // First those that are only for `#include "a.h"`.
    let mut folders: Vec<_> = folders.iter().collect();
    folders.sort_by_key(|folder| folder.kind);
    for folder in folders {
        let Some(folder) = conditions.folder(folder) else {
            continue;
        };
        if has_files(paths, &folder.path) {
            inside.push(folder);
        } else {
            way.is_open = true;
        }
    }
    way.folders = inside.into();
    way
}

/// Reads a file of a project again after a change. Gives how many files were read, or `None` when the project can't
/// follow the change: it is still the one of before, and [`Prepared::finish`] can use it. After an error, it isn't right
/// anymore.
///
/// The files that contain a macro that has changed are then in [`Project::old_files`], for [`read_old`].
pub fn update(project: &mut Project, reader: &Reader, path: &str) -> io::Result<Option<usize>> {
    let read = |path: &str| reader.read(path);
    if has_other_names(path) {
        let bytes = read(path)?;
        if let Some(file) = other_file(path, &bytes) {
            project.replace_other_file(file, is_other(path).then(|| Includes::find(path, &bytes)));
        }
        if !is_c_file(path) {
            return Ok(Some(0));
        }
    }
    let code = match read(path) {
        Err(_) if project.find_file(path).is_some() => return Ok(None),
        code => code?,
    };
    let Some(changed) = project.change(path, &Source::of_file(path, &code)) else {
        return Ok(None);
    };
    // From here, the project isn't right until all of them are replaced.
    let contents = in_parallel(&changed, |&file| {
        let own = project.file(file).path();
        let bytes = read(own)?;
        if own != path && !project.has_text(file, &bytes) {
            return Err(io::Error::other(format!("{own} has changed too")));
        }
        let source = Source::of_file(own, &bytes);
        Ok(FileContent::read(own, &source, project.macros()))
    });
    project.replace(contents?);
    Ok(Some(changed.len()))
}

/// Reads some of the files again that contain a macro that has changed. Gives those that are not the same on the disk
/// anymore: they are left as they are, for [`update`].
pub fn read_old(project: &mut Project, reader: &Reader, files: &[FileId]) -> Vec<FileId> {
    let found = in_parallel(files, |&file| {
        let path = project.file(file).path();
        let bytes = reader.read(path).ok();
        let Some(bytes) = bytes.filter(|bytes| project.has_text(file, bytes)) else {
            return Ok(Err(file));
        };
        let source = Source::of_file(path, &bytes);
        Ok(Ok(FileContent::read(path, &source, project.macros())))
    });
    let found = found.expect("no error is given").into_iter();
    let (contents, others): (Vec<_>, Vec<_>) = found.partition(Result::is_ok);
    project.replace(contents.into_iter().flatten().collect());
    others.into_iter().filter_map(Result::err).collect()
}

/// Whether a file in another language can include a C header.
fn is_other(path: &str) -> bool {
    let kind = path.rsplit_once('.').map(|(_, kind)| kind);
    kind.is_some_and(|kind| OTHERS.contains(&kind))
}

fn is_c_file(path: &str) -> bool {
    path.ends_with(".c") || path.ends_with(".h")
}

/// Adds the path to the error.
pub fn with_path<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

/// Does the same work on every item, on all the processor cores. The results are in the order of
/// the items.
pub fn in_parallel<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> io::Result<R> + Sync,
) -> io::Result<Vec<R>> {
    let next = AtomicUsize::new(0);
    let one_thread = || {
        let mut results = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else {
                return io::Result::Ok(results);
            };
            results.push((at, work(item)?));
        }
    };
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    let mut results = Vec::with_capacity(items.len());
    thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(one_thread)).collect();
        for worker in workers {
            results.extend(worker.join().expect("a thread crashed")?);
        }
        io::Result::Ok(())
    })?;
    results.sort_by_key(|(at, _)| *at);
    Ok(results.into_iter().map(|(_, result)| result).collect())
}
