#![doc = include_str!("../README.md")]

#[allow(dead_code)]
#[path = "../../c-parser-compare/src/clang.rs"]
mod clang;
mod facts;
#[allow(dead_code)]
#[path = "../../c-linker/src/bin/c-linker/load.rs"]
mod load;
mod symbols;
mod texts;
mod uses;

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;

use c_linker::FileId;

use clang::{Clang, Command};
use facts::{Fact, Shared, Target};
use load::in_parallel;
use texts::{Texts, word};
use uses::{Comparison, Outcome};

const USAGE: &str = "\
Usage:
  c-linker-compare uses <project> [<folder of compile_commands.json> [<n>]]
        what each name refers to, for clang and for us; with <n>, only 1 compiled file out of n
  c-linker-compare symbols <project> <folder of compile_commands.json> [<program>...]
        which file defines what each object needs, for the linker and for us; a build that makes
        several programs needs them all

Prints what is not the same.";

/// The report, and whether all the differences are explained.
type Report = Result<(String, bool), String>;

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let report = match arguments[..] {
        ["uses", project] => uses(project, project, 1),
        ["uses", project, build] => uses(project, build, 1),
        ["uses", project, build, n] if n.parse().is_ok_and(|n: usize| n > 0) => {
            uses(project, build, n.parse().unwrap_or(1))
        }
        ["symbols", project, build, ref programs @ ..] => symbols(project, build, programs),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match report {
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
            eprintln!("c-linker-compare: {error}");
            ExitCode::from(2)
        }
    }
}

fn text(error: io::Error) -> String {
    error.to_string()
}

fn real_path(path: &str) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|error| format!("{path}: {error}"))
}

/// Compares what each name refers to with clang.
fn uses(project: &str, build: &str, step: usize) -> Report {
    let folder = real_path(project)?;
    let clang = Clang::load()?;
    let commands = distinct(clang.commands(Path::new(build))?);
    let commands: Vec<_> = commands.into_iter().step_by(step).collect();
    let shared = Shared::default();
    let all: Mutex<HashSet<Fact>> = Mutex::default();
    let failures = in_parallel(&commands, |command| {
        Ok(match clang.read(command) {
            Ok(unit) => {
                let facts = facts::collect(&unit, &folder, &shared);
                all.lock().expect("no thread stops here").extend(facts);
                None
            }
            Err(error) => Some(format!("{}: {error}", command.file)),
        })
    });
    let failures: Vec<_> = failures.map_err(text)?.into_iter().flatten().collect();
    let all = all.into_inner().expect("the threads are finished");
    let mut facts: Vec<_> = all.into_iter().collect();
    facts::without_builtins(&mut facts);
    facts.sort();
    let facts: Vec<_> = facts
        .chunk_by(|one, other| one.file == other.file)
        .collect();

    let project = load::project(&folder).map_err(text)?;
    let files = shared.into_files();
    let texts = Texts::new(folder, files.paths);
    let numbers = 0..texts.paths.len() as u32;
    let comparison = Comparison {
        project: &project,
        files: numbers
            .map(|file| project.find_file(texts.path(file)))
            .collect(),
        texts: &texts,
        through: files.through,
        compiled: files.compiled,
    };
    let results = in_parallel(&facts, |facts| Ok(comparison.compare(facts))).map_err(text)?;

    let mut lines: BTreeMap<_, Vec<String>> = BTreeMap::new();
    let mut counts: BTreeMap<Outcome, usize> = BTreeMap::new();
    for results in results {
        for (outcome, count) in results.counts {
            *counts.entry(outcome).or_default() += count;
        }
        for one in results.differences {
            let Fact {
                file,
                offset,
                used,
                target,
                ..
            } = one.fact;
            let target = match target {
                Target::Local { .. } => "in the function".into(),
                Target::InFunction => "declared in the function".into(),
                Target::Outside => "outside the project".into(),
                Target::Project(file, offset) => format!("in {}", texts.place(file, offset)),
                Target::OnlyNamed(file, offset) => {
                    format!("only named in {}", texts.place(file, offset))
                }
            };
            let used = format!("{used:?}").to_lowercase();
            lines.entry(one.why).or_default().push(format!(
                "{}: {}: {}: clang: {used} {target}; ours: {}",
                texts.place(file, offset),
                word(&texts.get(file), offset as usize),
                one.outcome,
                one.ours
            ));
        }
    }
    let mut out = describe(&lines);
    let _ = writeln!(out, "\nNot compiled by clang: {}", failures.len());
    for failure in &failures {
        let _ = writeln!(out, "  {failure}");
    }
    let _ = writeln!(
        out,
        "\n{:<100}{:>10}",
        "compiled files",
        commands.len() - failures.len()
    );
    let _ = writeln!(out, "{:<100}{:>10}", "files compared", facts.len());
    let is_explained = add_counts(&mut out, &counts, &lines);
    Ok((out, is_explained))
}

/// Compares the file that defines each symbol with the symbol tables of a build.
fn symbols(project: &str, build: &str, programs: &[&str]) -> Report {
    let folder = real_path(project)?;
    let clang = Clang::load()?;
    let mut commands = clang.commands(Path::new(build))?;
    commands.sort();
    commands.dedup();
    let project = load::project(&folder).map_err(text)?;
    let read = |command: &Command| Ok(symbols::object(&project, &folder, command));
    let objects = in_parallel(&commands, read).map_err(text)?;
    let objects: Result<Vec<_>, _> = objects.into_iter().filter_map(Result::transpose).collect();
    let objects = objects?;
    let mut groups = Vec::new();
    for program in programs {
        groups.push(symbols::together(&objects, Path::new(program))?);
    }
    if programs.is_empty() {
        groups.push((0..objects.len()).collect());
    }
    let definers: Vec<_> = groups
        .iter()
        .map(|group| symbols::definers(&objects, group))
        .collect();
    let numbers: Vec<_> = (0..objects.len()).collect();
    let results = in_parallel(&numbers, |&number| {
        let around = groups.iter().zip(&definers);
        let around = around.filter(|(group, _)| group.contains(&number));
        let definers: Vec<_> = around.map(|(_, definers)| definers).collect();
        Ok(symbols::compare(&project, &objects, number, &definers))
    });

    let path = |file: &FileId| project.file(*file).path();
    let results = results.map_err(text)?;
    let differences = results.iter().flat_map(|results| &results.differences);
    let names: HashSet<_> = differences.map(|one| one.name.as_str()).collect();
    let written = symbols::written(&project, &folder, &names).map_err(text)?;
    let mut lines: BTreeMap<_, Vec<String>> = BTreeMap::new();
    let mut counts: BTreeMap<symbols::Outcome, usize> = BTreeMap::new();
    let mut outside = 0;
    for results in results {
        outside += results.outside;
        for (outcome, count) in results.counts {
            *counts.entry(outcome).or_default() += count;
        }
        for one in results.differences {
            let right: Vec<_> = one.right.iter().map(path).collect();
            let ours: Vec<_> = one.ours.iter().map(|place| path(&place.file)).collect();
            let why = symbols::why(&project, &folder, &one, &written);
            lines.entry(why).or_default().push(format!(
                "{}: {}: {}: linker: {}; ours: {}",
                path(&one.user),
                one.name,
                one.outcome,
                right.join(", "),
                ours.join(", ")
            ));
        }
    }
    let mut out = describe(&lines);
    let _ = writeln!(out, "\n{:<100}{:>10}", "objects", objects.len());
    let _ = writeln!(
        out,
        "{:<100}{outside:>10}",
        "symbols that no object of a C file defines"
    );
    let is_explained = add_counts(&mut out, &counts, &lines);
    Ok((out, is_explained))
}

/// All the differences, those that are not explained last.
fn describe<Why: std::fmt::Display + Ord>(lines: &BTreeMap<Option<Why>, Vec<String>>) -> String {
    let mut out = String::new();
    for (why, lines) in lines.iter().rev() {
        let _ = match why {
            Some(why) => writeln!(out, "Explained: {why}"),
            None => writeln!(out, "Not explained: {}", lines.len()),
        };
        for line in lines {
            let _ = writeln!(out, "  {line}");
        }
        out.push('\n');
    }
    out
}

/// The number of uses for each outcome, and of differences for each reason. True when all of them
/// have a reason.
fn add_counts<Outcome: std::fmt::Display, Why: std::fmt::Display + Ord>(
    out: &mut String,
    counts: &BTreeMap<Outcome, usize>,
    lines: &BTreeMap<Option<Why>, Vec<String>>,
) -> bool {
    out.push('\n');
    for (outcome, count) in counts {
        let _ = writeln!(out, "{:<100}{count:>10}", outcome.to_string());
    }
    out.push('\n');
    for (why, lines) in lines {
        if let Some(why) = why {
            let _ = writeln!(out, "{:<100}{:>10}", why.to_string(), lines.len());
        }
    }
    let unexplained = lines.get(&None).map_or(0, Vec::len);
    let _ = writeln!(out, "{:<100}{unexplained:>10}", "differences not explained");
    unexplained == 0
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

#[cfg(test)]
mod tests {
    use super::without_outputs;

    #[test]
    fn nothing_is_written() {
        let list = |text: &str| text.split(' ').map(String::from).collect::<Vec<_>>();
        let command = "clang -DA -Wp,-MMD,a.d -MF b.d -save-temps -c a.c -o a.o -MD -Wall";
        let expected = "clang -DA -c a.c -Wall";
        assert_eq!(without_outputs(&list(command)), list(expected));
    }
}
