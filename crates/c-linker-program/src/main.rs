//! Commands to try the linker by hand and to check it on whole projects.

mod ask;
mod calls;
mod check;
mod files;
mod includes;
mod name;
#[cfg(test)]
mod tests;

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use ask::Asked;
use c_linker::Project;
use c_linker_load as load;

const USAGE: &str = "\
Usage:
  c-linker check <folder>              print the share of each kind of link, and the missing headers
  c-linker name <folder> <place>       print what the names at a place refer to
  c-linker where <folder> <what>       print where something is defined, declared and used
  c-linker callers <folder> <what> [depth]
                                       print what calls a function, then what calls these ones
  c-linker calls <folder> <what> [depth]
                                       print what a function calls, then what these ones call
  c-linker files <folder> <file>       print the files that a file really uses, and those that use it
  c-linker includes <folder> <file>    print what each #include of a file is good for, or, for a
                                       folder, those whose own content isn't used
  c-linker ask <folder>                read the project once, then answer the questions typed, such
                                       as `where mutex_lock` or `callers src/main.c:12 3`.
                                       After a change in a file, `update src/main.c` reads it again,
                                       and only the files that depend on it

A place is a file from the folder, and a line: src/main.c:12, or src/main.c:12:4 for only one name.
<what> is a place, or a name for everything that has this name.";

const QUESTIONS: [&str; 6] = ["name", "where", "callers", "calls", "files", "includes"];

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let result = match arguments[..] {
        ["check", folder] => check(Path::new(folder)),
        ["ask", folder] => ask(Path::new(folder)),
        [question, folder, ref about @ ..]
            if QUESTIONS.contains(&question) && !about.is_empty() =>
        {
            answer(Path::new(folder), question, &about.join(" "))
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // The reader stopped early, for example `| head`.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("c-linker: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check(folder: &Path) -> io::Result<()> {
    let project = load::project(folder)?;
    io::stdout().write_all(check::check(&project)?.as_bytes())
}

fn answer(folder: &Path, question: &str, about: &str) -> io::Result<()> {
    let (project, built) = load::project_and_build(folder, load::Modes::default())?;
    let asked = Asked::new(&project, folder, built.as_ref());
    io::stdout().write_all(answer_to(&asked, question, about)?.as_bytes())
}

fn answer_to(asked: &Asked, question: &str, about: &str) -> io::Result<String> {
    match question {
        "name" => name::name(asked, about),
        "where" => name::find(asked, about),
        "callers" => calls::callers(asked, about),
        "calls" => calls::calls(asked, about),
        "files" => files::files(asked, about),
        "includes" => includes::includes(asked, about),
        _ => Ok(format!("unknown question: {question}\n")),
    }
}

fn ask(folder: &Path) -> io::Result<()> {
    let (mut project, mut built) = read(folder)?;
    let mut lines = io::stdin().lock().lines();
    loop {
        // Each change of the project needs a new one: it keeps the lines of the files.
        let asked = Asked::new(&project, folder, built.as_ref());
        let changed = loop {
            let Some(line) = lines.next() else {
                return Ok(());
            };
            let line = line?;
            let (question, about) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
            match question {
                "" => {}
                "update" => break about.trim().trim_start_matches("./").to_owned(),
                _ => {
                    let answer = answer_to(&asked, question, about.trim())?;
                    io::stdout().write_all(answer.as_bytes())?;
                    io::stdout().flush()?;
                }
            }
        };
        let start = Instant::now();
        let reader = load::Reader::new(folder);
        let update = |project: &mut Project| -> io::Result<Option<usize>> {
            let Some(count) = load::update(project, &reader, &changed)? else {
                return Ok(None);
            };
            let old: Vec<_> = project.old_files().collect();
            let changed = load::read_old(project, &reader, &old);
            Ok(changed.is_empty().then_some(count + old.len()))
        };
        match update(&mut project) {
            Ok(Some(count)) => {
                let (count, time) = (ask::count(count, "file"), start.elapsed().as_secs_f32());
                println!("{count} read again in {time:.2} s");
            }
            Ok(None) => (project, built) = read(folder)?,
            Err(error) => println!("{error}"),
        }
    }
}

/// Reads the project, and says how long it took.
fn read(folder: &Path) -> io::Result<(Project, Option<load::Built>)> {
    let start = Instant::now();
    let (project, built) = load::project_and_build(folder, load::Modes::default())?;
    let count = project.files().count();
    let time = start.elapsed().as_secs_f32();
    eprintln!("{count} files read in {time:.1} s. Ask a question, such as: name src/main.c:12");
    Ok((project, built))
}
