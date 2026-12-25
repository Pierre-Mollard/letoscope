//! Reads a project from the disk, on all the processor cores.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use c_linker::{FileContent, Project};
use c_parser::{IncludedFiles, Includes, Macros, Source, is_template};

/// Files in other languages that can include a C header.
const OTHERS: [&str; 10] = [
    "S", "cpp", "cc", "cxx", "hpp", "hh", "hxx", "inl", "dts", "dtsi",
];

/// Reads every `.c` and `.h` file of a folder, and the other files that they include. Those that
/// can't be read are reported and left out.
pub fn project(folder: &Path) -> io::Result<Project> {
    let mut paths = find_files(folder)?;
    paths.sort();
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
        Ok(Ok((included, None)))
    })?;
    let mut included = IncludedFiles::default();
    let mut others = Vec::new();
    let mut lost = HashSet::new();
    for found in found {
        match found {
            Ok((found, other)) => {
                included.join(found);
                others.extend(other);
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
    project.add_others(others);
    project.add_unused_templates(included.unused_templates(&headers));
    Ok(project)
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

/// The paths of all the files, from the folder. Symbolic links are not followed: they could loop,
/// or count a file twice.
fn find_files(folder: &Path) -> io::Result<Vec<String>> {
    let mut files = Vec::new();
    let mut left = vec![PathBuf::new()];
    while let Some(inside) = left.pop() {
        let path = folder.join(&inside);
        let entries = match with_path(&path, fs::read_dir(&path)) {
            Err(error) if inside != Path::new("") => {
                eprintln!("left out: {error}");
                continue;
            }
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = inside.join(entry.file_name());
            if kind.is_dir() {
                left.push(path);
            } else if kind.is_file() {
                files.push(path.to_string_lossy().into_owned());
            }
        }
    }
    Ok(files)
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
