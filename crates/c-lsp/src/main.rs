//! The program `letoscope`. For now, its only command is the LSP server.

use std::process::ExitCode;

use lsp_server::Connection;

const USAGE: &str = "\
Usage:
  letoscope lsp [--record <file>]    start the LSP server. An editor does it, and talks to it with stdin and stdout.
                                     With --record, all the messages are written in this file, with the code in them";

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let record = match arguments[..] {
        ["lsp"] => None,
        ["lsp", "--record", path] => Some(path),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let (mut connection, _) = Connection::stdio();
    if let Some(path) = record {
        connection = match c_lsp::record(connection, path.as_ref()) {
            Ok(connection) => connection,
            Err(error) => {
                eprintln!("letoscope: {path}: {error}");
                return ExitCode::FAILURE;
            }
        };
    }
    // The other threads stop with the program, even in the middle of the reading of a project.
    match c_lsp::serve(connection) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("letoscope: {error}");
            ExitCode::FAILURE
        }
    }
}
