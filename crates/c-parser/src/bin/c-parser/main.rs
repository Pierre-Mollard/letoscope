//! Commands to try the parser by hand and to check it on whole projects.

mod check;
mod describe;

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use c_parser::{CFile, Headers, Source};
use check::Project;

const USAGE: &str = "\
Usage:
  c-parser tokens <file>               print the tokens of a C file
  c-parser directives <file>           print its includes, macros and conditions. With the folder of
                                       the project, also the headers that each include can be
  c-parser declarations <file>         print its functions, types and global variables
  c-parser uses <file>                 print what each function, type and variable uses
  c-parser locals <file>               print the variables, parameters and labels of its functions, and
                                       the lines where each one is used
  c-parser info <file>                 print what is known about the file as a whole
  c-parser check-tokens <folder>       read every .c and .h file, and report the problems
  c-parser check-directives <folder>   the same for includes, macros and conditions
  c-parser check-declarations <folder> the same for functions, types and global variables
  c-parser check-uses <folder>         the same for the uses
  c-parser check-coverage <folder>     print the share of the code that is understood, and the skipped parts
  c-parser check-info <folder>         count them, and list the headers not protected against double inclusion

The folder of the project can be added at the end, to know the macros of all its headers. Without it,
a file only knows its own macros, and a folder those of its headers.";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (command, path, project) = match args.as_slice() {
        [command, path] => (command, path, None),
        [command, path, project] => (command, path, Some(Path::new(project))),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let path = Path::new(path);
    let check_folder =
        |path, check| check::folder(path, &Project::new(project.unwrap_or(path))?, check);
    let result = match command.to_str() {
        Some("tokens") => print_file(path, project, describe::tokens),
        Some("directives") => print_file(path, project, describe::directives),
        Some("declarations") => print_file(path, project, describe::declarations),
        Some("uses") => print_file(path, project, describe::uses),
        Some("locals") => print_locals(path, project),
        Some("info") => print_file(path, project, describe::info),
        Some("check-tokens") => check::folder(path, &Project::default(), check::tokens),
        Some("check-directives") => check::folder(path, &Project::default(), check::directives),
        Some("check-declarations") => check_folder(path, check::declarations),
        Some("check-uses") => check_folder(path, check::uses),
        Some("check-coverage") => check_folder(path, check::coverage),
        Some("check-info") => check_folder(path, check::info),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => code,
        // The reader stopped early, for example `| head`.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("c-parser: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Adds the path to the error.
fn with_path<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

fn print_locals(path: &Path, project: Option<&Path>) -> io::Result<ExitCode> {
    let project = project.map(Project::new).transpose()?.unwrap_or_default();
    let bytes = with_path(path, fs::read(path))?;
    let source = Source::of_file(&path.to_string_lossy(), &bytes);
    let locals = project.locals(path, &source);
    io::stdout().write_all(describe::locals(&source, &locals).as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

fn print_file(
    path: &Path,
    project: Option<&Path>,
    describe: fn(&Source, &CFile, &Headers) -> String,
) -> io::Result<ExitCode> {
    let project = project.map(Project::new).transpose()?.unwrap_or_default();
    let bytes = with_path(path, fs::read(path))?;
    let source = Source::of_file(&path.to_string_lossy(), &bytes);
    let text = describe(&source, &project.read(path, &source), project.headers());
    io::stdout().write_all(text.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}
