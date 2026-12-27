//! The program `letoscope`. For now, its only command is the LSP server.

use std::process::ExitCode;

use lsp_server::Connection;

const USAGE: &str = "\
Usage:
  letoscope lsp    start the LSP server. An editor does it, and talks to it with stdin and stdout";

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let ["lsp"] = arguments[..] else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let (connection, _) = Connection::stdio();
    // The other threads stop with the program, even in the middle of the reading of a project.
    match c_lsp::serve(connection) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("letoscope: {error}");
            ExitCode::FAILURE
        }
    }
}
