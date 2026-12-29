#![doc = include_str!("../README.md")]

mod clang;
mod compare;
mod facts;

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use c_parser::{IncludedFiles, Macros, Source, is_header};

use clang::{Clang, Command};
use compare::Why;
use facts::{Files, Shared};

const USAGE: &str = "\
Usage: c-parser-compare <project> [<folder of compile_commands.json>]

Reads a project with clang and with our parser, and prints what is not the same.";

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let (project, build) = match &arguments[..] {
        [project] => (project, project),
        [project, build] => (project, build),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(Path::new(project), Path::new(build)) {
        Ok((report, is_explained)) => {
            // The reader can stop early, for example `| head`.
            let _ = io::stdout().write_all(report.as_bytes());
            if is_explained {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("c-parser-compare: {error}");
            ExitCode::from(2)
        }
    }
}

/// Gives the report, and whether all the differences are explained.
fn run(project: &Path, build: &Path) -> Result<(String, bool), String> {
    let project =
        fs::canonicalize(project).map_err(|error| format!("{}: {error}", project.display()))?;
    let clang = Clang::load()?;
    let commands = distinct(clang.commands(build)?);
    let shared = Shared::default();
    let (files, failures) = read_with_clang(&clang, &commands, &project, &shared);

    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_by(|(one, _), (other, _)| one.cmp(other));
    let macros = macros(&project)?;
    let results = in_parallel(&files, |(path, seen)| {
        let from_project = path.strip_prefix(&*project.to_string_lossy());
        let from_project = from_project.unwrap_or(path).trim_start_matches('/');
        compare::compare(&shared.text(path), from_project, &macros, seen)
    });

    let mut lines: BTreeMap<Option<Why>, Vec<String>> = BTreeMap::new();
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let (mut checked_back, mut in_macro_definitions) = (0, 0);
    for ((path, _), result) in files.iter().zip(results) {
        let text = shared.text(path);
        let source = Source::new(&text);
        let path = Path::new(path);
        let path = path.strip_prefix(&project).unwrap_or(path);
        for difference in result.differences {
            let position = source.position(difference.offset);
            lines.entry(difference.why).or_default().push(format!(
                "{}:{}:{}: {}: clang: {}; ours: {}",
                path.display(),
                position.line,
                position.column,
                difference.name,
                difference.clang,
                difference.ours
            ));
        }
        for (kind, (seen, same)) in result.counts {
            let count = counts.entry(kind).or_default();
            count.0 += seen;
            count.1 += same;
        }
        checked_back += result.checked_back;
        in_macro_definitions += result.in_macro_definitions;
    }

    let mut out = String::new();
    let unexplained = lines.remove(&None).unwrap_or_default();
    for (why, lines) in &lines {
        let why = why.expect("the others were removed");
        let _ = writeln!(out, "Explained: {why}");
        for line in lines {
            let _ = writeln!(out, "  {line}");
        }
        out.push('\n');
    }
    let _ = writeln!(out, "Not explained: {}", unexplained.len());
    for line in &unexplained {
        let _ = writeln!(out, "  {line}");
    }
    let _ = writeln!(out, "\nNot compiled by clang: {}", failures.len());
    for failure in &failures {
        let _ = writeln!(out, "  {failure}");
    }

    let _ = writeln!(out, "\n{:<40}{:>10}{:>10}", "", "clang", "same");
    for (kind, (seen, same)) in counts {
        let _ = writeln!(out, "{kind:<40}{seen:>10}{same:>10}");
    }
    let compiled = commands.len() - failures.len();
    let _ = writeln!(out, "\n{:<60}{compiled:>10}", "compiled files");
    let _ = writeln!(out, "{:<60}{:>10}", "files compared", files.len());
    let _ = writeln!(
        out,
        "{:<60}{checked_back:>10}",
        "names of our parser checked with clang"
    );
    let _ = writeln!(
        out,
        "{:<60}{in_macro_definitions:>10}",
        "names in directives, not compared"
    );
    for (why, lines) in &lines {
        let why = why.expect("the others were removed").to_string();
        let _ = writeln!(out, "{:<60}{:>10}", why, lines.len());
    }
    let _ = writeln!(
        out,
        "{:<60}{:>10}",
        "differences not explained",
        unexplained.len()
    );
    Ok((out, unexplained.is_empty()))
}

/// The macros of all the headers of a project, and of the other files that something includes.
fn macros(project: &Path) -> Result<Macros, String> {
    let mut files = Vec::new();
    find_files(project, &mut files).map_err(|error| format!("{error}"))?;
    let from_project = |path: &Path| {
        let path = path.strip_prefix(project).unwrap_or(path);
        path.to_string_lossy().into_owned()
    };
    let is_code = |path: &&PathBuf| {
        let path = path.to_string_lossy();
        path.ends_with(".c") || is_header(&path)
    };
    let code: Vec<_> = files.iter().filter(is_code).collect();
    let found = in_parallel(&code, |path| {
        let mut included = IncludedFiles::default();
        included.add(&from_project(path), &fs::read(path).unwrap_or_default());
        included
    });
    let mut included = IncludedFiles::default();
    for found in found {
        included.join(found);
    }
    let headers = included.headers(files.iter().map(|path| from_project(path)));
    let found = in_parallel(&headers, |header| {
        let text = fs::read(project.join(header)).unwrap_or_default();
        let mut macros = Macros::default();
        macros.add(header, &Source::of_file(header, &text));
        macros
    });
    let mut macros = Macros::default();
    for found in found {
        macros.join(found);
    }
    Ok(macros)
}

fn find_files(folder: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            find_files(&path, files)?;
        } else if kind.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

/// A build can compile the same file several times in the same way.
fn distinct(mut commands: Vec<Command>) -> Vec<Command> {
    for command in &mut commands {
        command.arguments = without_outputs(&command.arguments);
    }
    commands.sort();
    commands.dedup();
    commands
}

/// Removes everything that makes clang write a file: this tool only reads.
fn without_outputs(arguments: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            // What follows is a file.
            "-o" | "-MF" | "-MT" | "-MQ" | "-MJ" => _ = arguments.next(),
            other if other.starts_with("-M") || other.starts_with("-Wp,-M") => {}
            other if other.starts_with("-save-temps") || other.starts_with("--serialize-") => {}
            _ => kept.push(argument.clone()),
        }
    }
    kept
}

fn read_with_clang(
    clang: &Clang,
    commands: &[Command],
    project: &Path,
    shared: &Shared,
) -> (Files, Vec<String>) {
    let all: Mutex<Files> = Mutex::new(HashMap::new());
    let failures = in_parallel(commands, |command| match clang.read(command) {
        Ok(unit) => {
            let files = facts::collect(&unit, project, shared);
            let mut all = all.lock().expect("no thread stops while merging");
            for (path, seen) in files {
                all.entry(path).or_default().merge(seen);
            }
            None
        }
        Err(error) => Some(format!("{}: {error}", command.file)),
    });
    let all = all.into_inner().expect("the threads are finished");
    (all, failures.into_iter().flatten().collect())
}

/// Does the same work on every item, on all the processor cores. The results are in the order of
/// the items.
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let one_thread = || {
        let mut results = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else {
                return results;
            };
            results.push((at, work(item)));
        }
    };
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    let mut results = Vec::new();
    thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(one_thread)).collect();
        for worker in workers {
            results.extend(worker.join().expect("a thread crashed"));
        }
    });
    results.sort_by_key(|(at, _)| *at);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::without_outputs;

    #[test]
    fn nothing_is_written() {
        let command = "clang -Wp,-MMD,a.d -MMD -MF b.d -MP -O2 -c a.c -o a.o -Wall";
        let arguments: Vec<_> = command.split(' ').map(String::from).collect();
        assert_eq!(
            without_outputs(&arguments).join(" "),
            "clang -O2 -c a.c -Wall"
        );
    }
}
