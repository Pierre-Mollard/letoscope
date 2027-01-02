//! The program `letoscope`: it reads the command, and starts the right part. The LSP server, the tools of a coding
//! agent, the map of a project, or its graph as a text.

mod graph;

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "\
Usage:
  letoscope lsp                      start the LSP server. An editor does it, and talks to it with stdin and stdout.
                                     All the editors of a project use the same one: it is in the background, and stops
                                     10 minutes after the last one
  letoscope mcp                      the tools of a coding agent, with the same server. The agent starts it
  letoscope lsp --stay <minutes>     the same as lsp, with another time. Also for mcp and map
  letoscope lsp --alone              a server for this editor only. Also for mcp
  letoscope lsp --record <file>      the same, and all the messages are written in this file, with the code in them

  letoscope map <folder>             the map of a project, in a web page that only this computer can open
  letoscope graph <folder>           print the files of a project, and the links between them: what the map draws";

/// Reading a project asks for a lot of small pieces of memory, in several threads: it is faster than the one of the system.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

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
        ["lsp", "--alone"] => lsp::alone(None),
        ["mcp"] => lsp::mcp(Some(Duration::from_secs(60 * STAY))),
        ["mcp", "--stay", minutes] if minutes.parse::<u64>().is_ok() => {
            let minutes = minutes.parse().unwrap_or(STAY);
            lsp::mcp(Some(Duration::from_secs(60 * minutes)))
        }
        ["mcp", "--alone"] => lsp::mcp(None),
        ["map", folder] => map(folder.as_ref(), STAY),
        ["map", "--stay", minutes, folder] if minutes.parse::<u64>().is_ok() => {
            map(folder.as_ref(), minutes.parse().unwrap_or(STAY))
        }
        ["graph", folder] => graph::print(folder.as_ref()),
        ["lsp", "--record", path] => lsp::alone(Some(path.as_ref())),
        // The relay starts it.
        #[cfg(unix)]
        ["share", folder, seconds] => {
            let stay = Duration::from_secs(seconds.parse().unwrap_or_default());
            lsp::share(folder.as_ref(), stay).map_err(|error| format!("{folder}: {error}"))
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

/// The server of the editors reads the project, and this program shows it.
fn map(folder: &Path, minutes: u64) -> Result<(), String> {
    let wrong = |error| format!("{}: {error}", folder.display());
    let folder = folder.canonicalize().map_err(wrong)?;
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let read = |progress: &map::Progress| {
        let stay = Duration::from_secs(60 * minutes);
        lsp::outline(&folder, stay, &|text| progress.say(text))
    };
    map::serve(&name, read, |address| {
        println!("The map of {name} is at {address}\nCtrl-C stops it");
    })
}

#[cfg(unix)]
fn relay(minutes: u64) -> Result<(), String> {
    lsp::relay(Duration::from_secs(60 * minutes))
}

/// Without the sockets of Unix, each editor has its own server.
#[cfg(not(unix))]
fn relay(_: u64) -> Result<(), String> {
    lsp::alone(None)
}
