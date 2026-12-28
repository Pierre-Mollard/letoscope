//! The program `letoscope`: for now, the LSP server, and the tools of a coding agent.

use std::process::ExitCode;
use std::time::Duration;

use lsp_server::Connection;

const USAGE: &str = "\
Usage:
  letoscope lsp                      start the LSP server. An editor does it, and talks to it with stdin and stdout.
                                     All the editors of a project use the same one: it is in the background, and stops
                                     10 minutes after the last one
  letoscope mcp                      the tools of a coding agent, with the same server. The agent starts it
  letoscope lsp --stay <minutes>     the same as lsp, with another time. Also for mcp
  letoscope lsp --alone              a server for this editor only. Also for mcp
  letoscope lsp --record <file>      the same, and all the messages are written in this file, with the code in them";

/// In minutes.
const STAY: u64 = 10;

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let done = match arguments[..] {
        ["lsp"] => relay(STAY),
        ["lsp", "--stay", minutes] if minutes.parse::<u64>().is_ok() => {
            relay(minutes.parse().unwrap_or(STAY))
        }
        ["lsp", "--alone"] => alone(None),
        ["mcp"] => c_lsp::mcp(Some(Duration::from_secs(60 * STAY))),
        ["mcp", "--stay", minutes] if minutes.parse::<u64>().is_ok() => {
            let minutes = minutes.parse().unwrap_or(STAY);
            c_lsp::mcp(Some(Duration::from_secs(60 * minutes)))
        }
        ["mcp", "--alone"] => c_lsp::mcp(None),
        ["lsp", "--record", path] => alone(Some(path)),
        // The relay starts it.
        #[cfg(unix)]
        ["share", folder, seconds] => {
            let stay = Duration::from_secs(seconds.parse().unwrap_or_default());
            c_lsp::share(folder.as_ref(), stay).map_err(|error| format!("{folder}: {error}"))
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    // The other threads stop with the program, even in the middle of the reading of a project.
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("letoscope: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
fn relay(minutes: u64) -> Result<(), String> {
    c_lsp::relay(Duration::from_secs(60 * minutes))
}

/// Without the sockets of Unix, each editor has its own server.
#[cfg(not(unix))]
fn relay(_: u64) -> Result<(), String> {
    alone(None)
}

fn alone(record: Option<&str>) -> Result<(), String> {
    let (mut connection, _) = Connection::stdio();
    if let Some(path) = record {
        let recorded = c_lsp::record(connection, path.as_ref());
        connection = recorded.map_err(|error| format!("{path}: {error}"))?;
    }
    c_lsp::serve(connection)
}
