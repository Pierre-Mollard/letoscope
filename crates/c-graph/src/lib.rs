#![doc = include_str!("../README.md")]

mod code;
mod elsewhere;

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use c_linker::{FileId, LinkKind, Project};
use c_parser::Condition;
use model::{FileLinks, FileNumber, Graph, Point, Sureness};

use elsewhere::Devices;

/// Which point each file is. They are in the order of their paths.
struct Points<'p> {
    project: &'p Project,
    numbers: HashMap<&'p str, FileNumber>,
    /// The same for the C files, from their numbers in the project.
    of_code: HashMap<FileId, FileNumber>,
}

impl Points<'_> {
    fn of(&self, file: FileId) -> FileNumber {
        self.of_code[&file]
    }

    fn of_path(&self, path: &str) -> FileNumber {
        self.numbers[path]
    }
}

/// The graph of a whole project. `built_when` is what the caller knows of when a file is built, from its path: what the linker knows comes after.
pub fn graph(project: &Project, built_when: impl Fn(&str) -> Option<String>) -> Graph {
    // A header can also be a part of a linker script.
    let mut paths: Vec<&str> = project
        .files()
        .map(|file| project.file(file).path())
        .chain(project.other_files().iter().map(|file| &*file.path))
        .collect();
    paths.sort_unstable();
    paths.dedup();
    let numbers: HashMap<&str, FileNumber> = paths.iter().copied().zip(0..).collect();
    let of_code = project.files();
    let of_code = of_code.map(|file| (file, numbers[project.file(file).path()]));
    let points = Points {
        project,
        of_code: of_code.collect(),
        numbers,
    };
    let devices = Devices::new(project);
    let found = in_parallel(&paths, |path| {
        let mut links = FileLinks::default();
        if let Some(file) = project.find_file(path) {
            code::add(&points, file, &mut links);
        }
        if let Some(file) = project.other_file(path) {
            elsewhere::add(&points, &devices, file, &mut links);
        }
        links
    });
    let files = paths.iter().map(|&path| {
        let known = || {
            let when = project.built_when(project.find_file(path)?)?;
            shown(&when)
        };
        Point {
            path: path.into(),
            when: built_when(path).or_else(known).map(Into::into),
        }
    });
    Graph::new(files.collect(), found)
}

/// `None` for what is outside the project.
fn sureness(kind: LinkKind) -> Option<Sureness> {
    match kind {
        LinkKind::Certain => Some(Sureness::Certain),
        LinkKind::DependsOnBuild => Some(Sureness::DependsOnBuild),
        LinkKind::Possible => Some(Sureness::Possible),
        LinkKind::CantTell => Some(Sureness::CantTell),
        LinkKind::Outside => None,
    }
}

/// `None` when it is always true.
fn shown(condition: &Condition) -> Option<String> {
    (*condition != Condition::Always).then(|| condition.to_string())
}

/// On all the processor cores. The results are in the order of the items.
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    const NO_CRASH: &str = "no thread stops here";
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<(usize, R)>> = Mutex::default();
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let at = next.fetch_add(1, Ordering::Relaxed)
                    && let Some(item) = items.get(at)
                {
                    let found = work(item);
                    done.lock().expect(NO_CRASH).push((at, found));
                }
            });
        }
    });
    let mut done = done.into_inner().expect(NO_CRASH);
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, found)| found).collect()
}
