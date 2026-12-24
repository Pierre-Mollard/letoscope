//! Commands to try the parser by hand and to check it on whole projects.

mod check;
mod describe;

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use c_parser::Source;

const USAGE: &str = "\
Usage:
  c-parser tokens <file>               print the tokens of a C file
  c-parser directives <file>           print its includes, macros and conditions
  c-parser declarations <file>         print its functions, types and global variables
  c-parser info <file>                 print what is known about the file as a whole
  c-parser check-tokens <folder>       read every .c and .h file, and report the problems
  c-parser check-directives <folder>   the same for includes, macros and conditions
  c-parser check-declarations <folder> the same for functions, types and global variables
  c-parser check-coverage <folder>     print the share of the code that is understood, and the skipped parts
  c-parser check-info <folder>         count them, and list the headers not protected against double inclusion";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [command, path] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let path = Path::new(path);
    let result = match command.to_str() {
        Some("tokens") => print_file(path, describe::tokens),
        Some("directives") => print_file(path, describe::directives),
        Some("declarations") => print_file(path, describe::declarations),
        Some("info") => print_file(path, describe::info),
        Some("check-tokens") => check::folder(path, check::tokens),
        Some("check-directives") => check::folder(path, check::directives),
        Some("check-declarations") => check::folder(path, check::declarations),
        Some("check-coverage") => check::folder(path, check::coverage),
        Some("check-info") => check::folder(path, check::info),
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

fn print_file(path: &Path, describe: fn(&Source) -> String) -> io::Result<ExitCode> {
    let bytes = with_path(path, fs::read(path))?;
    io::stdout().write_all(describe(&Source::new(&bytes)).as_bytes())?;
    Ok(ExitCode::SUCCESS)
}
