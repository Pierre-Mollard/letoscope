//! Reads a project from the disk, on all the processor cores, and gives the linker what the build files say.
//! The commands and the LSP server both use it.

#[path = "../../build-files/src/bin/build-files/files.rs"]
pub mod files;
#[path = "folders.rs"]
mod folders;
#[path = "framework.rs"]
mod framework;
#[path = "modes.rs"]
mod modes;
#[path = "system.rs"]
mod system;
#[path = "together.rs"]
mod together;

use folders::FolderConditions;
pub use framework::{Installed, Written};
pub use modes::Modes;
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
use c_linker::{FileContent, GivenMacro, Part, Program, Project};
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
    /// Called when one more hundredth of the C files is read, with their number out of 100.
    pub progress: &'a (dyn Fn(usize) + Sync),
}

impl<'a> Reader<'a> {
    /// Only the disk.
    pub fn new(folder: &'a Path) -> Self {
        Self {
            folder,
            open: &|_| None,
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
    /// Where its compiler looks for the headers of the system.
    pub system: SystemFolders,
    /// What it uses outside its folder, and that is nowhere on the disk.
    pub missing: Option<&'static Framework>,
}

/// The same, when some files are open in an editor.
pub fn read_project(reader: &Reader, modes: Modes) -> io::Result<Found> {
    let folder = reader.folder;
    let (mut paths, is_tracked) = files::of_project(folder, modes.only_tracked)?;
    if modes.templates_first && !is_tracked {
        files::remove_configured(folder, &mut paths);
    }
    // Without them, nothing is known of the build.
    let made: &[String] = if modes.build_files { &paths } else { &[] };
    let build = read_build(folder, made);
    let framework = framework::of_build(folder, &build, made);
    let built = Built::start(folder.to_owned(), made, &build);
    let mut conditions = FolderConditions::new(&build);
    let mut searched = search_paths(&build, &paths, &mut conditions);
    // What Kbuild compiles is only known later.
    let has_kbuild = built.as_ref().is_some_and(Reading::has_searches);
    let is_compiled =
        |path: &str| searched.contains_key(path) || has_kbuild && path.ends_with(".c");
    let read = |path: &str| reader.read(path);
    let is_other = |path: &str| {
        let kind = path.rsplit_once('.').map(|(_, kind)| kind);
        kind.is_some_and(|kind| OTHERS.contains(&kind))
    };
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
        if is_other(path) {
            return Ok(Ok((included, Some(Includes::find(path, &bytes)))));
        }
        included.add(path, &bytes);
        // What a compiled file includes says who sees each header.
        let own = is_compiled(path).then(|| Includes::find(path, &bytes));
        Ok(Ok((included, own)))
    })?;
    if let Some(built) = &built {
        add_kbuild(&mut searched, &built.searches(), &paths);
    }
    let mut included = IncludedFiles::default();
    let mut others = Vec::new();
    let mut compiled = Vec::new();
    let mut lost = HashSet::new();
    for found in found {
        match found {
            Ok((found, includes)) => {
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
    paths.retain(|path| !lost.contains(path));
    let headers = included.headers(paths.iter().cloned());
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
    paths.retain(|path| is_c_file(path) || headers.binary_search(path).is_ok());
    let count = AtomicUsize::new(0);
    let contents = in_parallel(&paths, |path| {
        let bytes = read(path)?;
        let content = FileContent::read(path, &Source::of_file(path, &bytes), &macros);
        let before = count.fetch_add(1, Ordering::Relaxed);
        let percent = |count: usize| count * 100 / paths.len();
        if percent(before + 1) > percent(before) {
            (reader.progress)(percent(before + 1));
        }
        Ok(content)
    })?;
    let mut project = Project::new(macros, contents);
    let mut given = given_macros(&build, &paths);
    let built = built.and_then(Reading::end);
    let of_kbuild = built.iter().flat_map(|built| built.macros.iter());
    for (file, macros) in of_kbuild {
        add_given(&mut given, file, macros);
    }
    project.set_given_macros(given);
    let programs = programs(&build, &mut conditions);
    let (conditions, counts) = conditions.end();
    project.set_folder_conditions(conditions, &counts);
    // Another tool can put a file in programs that nobody knows.
    let has_other_tool = other_tools(&build, &paths);
    project.set_programs(&programs, |path| !has_other_tool(path));
    if let Some(built) = built.clone() {
        project.set_apart(move |one, other| built.is_never(one, other));
    }
    project.add_others(others);
    project.add_unused_templates(included.unused_templates(&headers));
    let system = SystemFolders::new(build.compiler);
    let missing = build.framework.filter(|_| framework.is_none());
    let system = system.with(framework);
    Ok(Found {
        project,
        built,
        system,
        missing,
    })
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
pub fn read_build(folder: &Path, paths: &[String]) -> Build {
    let read = |path: &str| {
        let bytes = fs::read(folder.join(path)).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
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
fn other_tools(build: &Build, paths: &[String]) -> impl Fn(&str) -> bool {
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
fn add_given<'b>(
    given: &mut HashMap<&'b str, Vec<GivenMacro>>,
    file: &'b str,
    macros: &[KbuildMacro],
) {
    let macros = macros.iter().map(|one| GivenMacro {
        name: one.name.clone(),
        is_always: one.is_always,
    });
    let macros: Vec<_> = macros.collect();
    let Some(known) = given.get_mut(file) else {
        given.insert(file, macros);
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

/// Reads a file of a project again after a change, and those that depend on it. Gives their number,
/// or `None` when the whole project has to be read again, such as after a file is deleted.
pub fn update(project: &mut Project, reader: &Reader, path: &str) -> io::Result<Option<usize>> {
    let read = |path: &str| reader.read(path);
    let code = match read(path) {
        Err(_) if project.find_file(path).is_some() => return Ok(None),
        code => code?,
    };
    let Some(changed) = project.change(path, &Source::of_file(path, &code)) else {
        return Ok(None);
    };
    let contents = in_parallel(&changed, |&file| {
        let path = project.file(file).path();
        let bytes = read(path)?;
        let source = Source::of_file(path, &bytes);
        Ok(FileContent::read(path, &source, project.macros()))
    });
    // From here, the project isn't right until all of them are replaced.
    let Ok(contents) = contents else {
        return Ok(None);
    };
    project.replace(contents);
    Ok(Some(changed.len()))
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
