//! Reads a project from the disk, on all the processor cores.

#[path = "../../build-files/src/bin/build-files/files.rs"]
pub mod files;
#[path = "modes.rs"]
mod modes;
#[path = "together.rs"]
mod together;

pub use modes::Modes;
pub use together::Built;
use together::Reading;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use build_files::{Build, Compiled, Condition, FolderKind, KbuildMacro, KbuildSearches, Unknown};
use c_linker::{FileContent, GivenMacro, Project};
use c_parser::{
    IncludedFiles, Includes, Macros, SearchFolder, SearchPath, Source, is_configured, is_template,
};

/// Files in other languages that can include a C header.
const OTHERS: [&str; 10] = [
    "S", "cpp", "cc", "cxx", "hpp", "hh", "hxx", "inl", "dts", "dtsi",
];

/// Reads every `.c` and `.h` file of a folder, and the other files that they include. Those that
/// can't be read are reported and left out.
pub fn project(folder: &Path) -> io::Result<Project> {
    let (project, _) = project_and_build(folder, Modes::default())?;
    Ok(project)
}

/// The same, with what Kbuild says of the files, for Linux and U-Boot.
pub fn project_and_build(folder: &Path, modes: Modes) -> io::Result<(Project, Option<Built>)> {
    let (mut paths, is_tracked) = files::of_project(folder, modes.only_tracked)?;
    if modes.templates_first && !is_tracked {
        remove_configured(folder, &mut paths);
    }
    // Without them, nothing is known of the build.
    let made: &[String] = if modes.build_files { &paths } else { &[] };
    let build = read_build(folder, made);
    let built = Built::start(folder.to_owned(), made, &build);
    let mut searched = search_paths(&build, &paths);
    // What Kbuild compiles is only known later.
    let has_kbuild = built.as_ref().is_some_and(Reading::has_searches);
    let is_compiled =
        |path: &str| searched.contains_key(path) || has_kbuild && path.ends_with(".c");
    let read = |path: &str| {
        let path = folder.join(path);
        with_path(&path, fs::read(&path))
    };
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
    let contents = in_parallel(&paths, |path| {
        let bytes = read(path)?;
        Ok(FileContent::read(
            path,
            &Source::of_file(path, &bytes),
            &macros,
        ))
    })?;
    let mut project = Project::new(macros, contents);
    let mut given = given_macros(&build, &paths);
    let built = built.and_then(Reading::end);
    let of_kbuild = built.iter().flat_map(|built| built.macros.iter());
    for (file, macros) in of_kbuild {
        add_given(&mut given, file, macros);
    }
    project.set_given_macros(given);
    if let Some(built) = built.clone() {
        project.set_apart(move |one, other| built.is_never(one, other));
    }
    project.add_others(others);
    project.add_unused_templates(included.unused_templates(&headers));
    Ok((project, built))
}

/// Removes the headers that `./configure` made from a template of the project.
fn remove_configured(folder: &Path, paths: &mut Vec<String>) {
    let templates = paths.iter().filter(|path| is_template(path));
    let made = templates.filter_map(|template| {
        let header = template.strip_suffix(".in")?;
        paths
            .binary_search_by(|path| path.as_str().cmp(header))
            .ok()?;
        let text = fs::read(folder.join(header)).ok()?;
        is_configured(template, &text).then(|| header.to_owned())
    });
    let made: HashSet<_> = made.collect();
    paths.retain(|path| !made.contains(path));
}

/// Reads the Makefiles of a project, without running them.
pub fn read_build(folder: &Path, paths: &[String]) -> Build {
    let read = |path: &str| {
        let bytes = fs::read(folder.join(path)).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    Build::read(paths.iter().map(String::as_str), &read)
}

/// Whether a file is also compiled by a tool that is not read yet: the file of this tool is in one of
/// the folders around it.
fn other_tools(paths: &[String]) -> impl Fn(&str) -> bool {
    let tools = ["CMakeLists.txt", "meson.build", "SConstruct", "BUILD.bazel"];
    let folders = paths.iter().filter_map(move |path| {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        tools.contains(&name).then_some(folder)
    });
    let folders: HashSet<&str> = folders.collect();
    move |file| {
        let ends = file.match_indices('/').map(|(end, _)| end);
        let mut around = [""].into_iter().chain(ends.map(|end| &file[..end]));
        around.any(|folder| folders.contains(folder))
    }
}

/// The macros that the commands give to each C file. A file can be compiled in several ways.
pub fn given_macros<'b>(build: &'b Build, paths: &[String]) -> HashMap<&'b str, Vec<GivenMacro>> {
    let has_other_tool = other_tools(paths);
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
                is_always: folder.is_always,
                is_quoted: folder.kind == FolderKind::Quoted,
            })
        });
        SearchPath {
            folders: folders.collect(),
            is_open: false,
            is_unknown: false,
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
pub fn search_paths<'b>(
    build: &'b Build,
    paths: &'b [String],
) -> HashMap<&'b str, Vec<SearchPath>> {
    let has_other_tool = other_tools(paths);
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
    for one in compiled {
        let mut way = SearchPath::default();
        // First those that are only for `#include "a.h"`.
        let mut folders: Vec<_> = one.folders.iter().collect();
        folders.sort_by_key(|folder| folder.kind);
        for folder in folders {
            let Some(path) = &folder.path else {
                continue;
            };
            if has_files(paths, path) {
                way.folders.push(SearchFolder {
                    path: path.clone(),
                    is_always: folder.when == Condition::Always,
                    is_quoted: folder.kind == FolderKind::Quoted,
                });
            } else {
                way.is_open = true;
            }
        }
        // `./configure` can add folders of the project. The options of the user usually don't.
        let is_configured = |unknown: &Unknown| matches!(unknown, Unknown::Configure(_));
        way.is_open |= one
            .unknown
            .iter()
            .any(|(_, unknown)| is_configured(unknown));
        found.entry(&one.file).or_default().push(way);
    }
    found
}

/// Reads a file of a project again after a change, and those that depend on it. Gives their number,
/// or `None` when the whole project has to be read again, such as after a file is deleted.
pub fn update(project: &mut Project, folder: &Path, path: &str) -> io::Result<Option<usize>> {
    let read = |path: &str| {
        let path = folder.join(path);
        with_path(&path, fs::read(&path))
    };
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
