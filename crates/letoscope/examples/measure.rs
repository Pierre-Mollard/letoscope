//! Measures the server on some projects, and writes a table to compare with an older one:
//!
//! ```text
//! cargo run --release -p letoscope --example measure -- ~/redis ~/esp-idf ~/linux
//! ```
//!
//! Nothing else has to run at the same time: it would count too. The numbers are always the same questions for the same files.

#[path = "../tests/client/mod.rs"]
mod client;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use serde_json::json;

use client::{Client, Random, c_files, names, position};

const ROWS: [&str; 12] = [
    "C files",
    "First start",
    "Second start",
    "Definition: half of them",
    "Definition: 99 of 100",
    "Definition: the worst",
    "Uses of the 5 most common names",
    "A letter, then the completion: half",
    "A letter, then the completion: the worst",
    "Memory after the start",
    "Memory at the end",
    "The most memory",
];

/// How many names are asked.
const QUESTIONS: usize = 300;
const LETTERS: usize = 60;

fn shown(time: Duration) -> String {
    let time = time.as_secs_f64() * 1000.0;
    match time {
        0.0..10.0 => format!("{time:.1} ms"),
        10.0..1000.0 => format!("{time:.0} ms"),
        _ => format!("{:.1} s", time / 1000.0),
    }
}

/// Starts the server, and gives the time until the project is read.
fn start(program: &Path, folder: &Path, index: &Path) -> (Client, Duration) {
    let start = Instant::now();
    let mut command = Command::new(program);
    let options = json!({ "index": index });
    let mut server = Client::start(command.args(["lsp", "--alone"]), folder, &options);
    server.wait_for_the_project();
    (server, start.elapsed())
}

fn measure(program: &Path, folder: &Path) -> Result<Vec<String>, String> {
    let folder = folder
        .canonicalize()
        .map_err(|error| format!("{}: {error}", folder.display()))?;
    let files = c_files(&folder);
    if files.is_empty() {
        return Err(format!("{}: there is no C file", folder.display()));
    }
    let index = env::temp_dir().join(format!("letoscope-measure-{}", std::process::id()));
    let _ = fs::remove_dir_all(&index);
    let (server, first) = start(program, &folder, &index);
    // The index is written after the answer.
    thread::sleep(Duration::from_secs(5));
    server.stop();
    let (mut server, second) = start(program, &folder, &index);
    let _ = fs::remove_dir_all(&index);
    // Kbuild can still be read.
    thread::sleep(Duration::from_secs(8));
    let megabytes =
        |memory: Option<u64>| memory.map_or("?".into(), |memory| format!("{memory} MB"));
    let after = server.memory().map(|(now, _)| now);
    let mut random = Random::new(1);
    let mut questions = Vec::new();
    let mut common: HashMap<String, (usize, String, usize)> = HashMap::new();
    while questions.len() < QUESTIONS {
        let path = random.pick(&files);
        let Ok(text) = fs::read_to_string(folder.join(path)) else {
            continue;
        };
        let places = names(&text);
        // A few names of each file: a file that has just been opened takes longer.
        for _ in 0..places.len().min(5) {
            let (offset, name) = *random.pick(&places);
            questions.push((path.clone(), offset));
            let known = common
                .entry(name.to_owned())
                .or_insert((0, path.clone(), offset));
            known.0 += 1;
        }
    }
    let mut times = Vec::new();
    let mut open = String::new();
    let mut text = String::new();
    for (path, offset) in &questions {
        if *path != open {
            if !open.is_empty() {
                server.close(&open);
            }
            text = fs::read_to_string(folder.join(path)).unwrap_or_default();
            open.clone_from(path);
            server.open(path, &text);
        }
        let start = Instant::now();
        server.places("textDocument/definition", path, &text, *offset);
        times.push(start.elapsed());
    }
    server.close(&open);
    times.sort();
    let part =
        |times: &[Duration], hundredths: usize| shown(times[(times.len() - 1) * hundredths / 100]);
    // The names that come most often are not always those with the most uses, but they are close.
    let mut common: Vec<_> = common.into_iter().collect();
    common.sort_by(|one, other| (other.1.0, &one.0).cmp(&(one.1.0, &other.0)));
    let mut uses = Vec::new();
    for (name, (_, path, offset)) in &common {
        let text = fs::read_to_string(folder.join(path)).unwrap_or_default();
        server.open(path, &text);
        let start = Instant::now();
        let count = server
            .places("textDocument/references", path, &text, *offset)
            .len();
        let time = start.elapsed();
        server.close(path);
        // A keyword, or a local name.
        if count > 100 {
            uses.push(format!("{name}, {count}: {}", shown(time)));
        }
        if uses.len() == 5 {
            break;
        }
    }
    // A letter at the end of a name, as when somebody writes.
    let mut letters = Vec::new();
    let sources: Vec<&String> = files.iter().filter(|path| path.ends_with(".c")).collect();
    while letters.len() < LETTERS {
        let path = random.pick(&sources);
        let Ok(text) = fs::read_to_string(folder.join(path)) else {
            continue;
        };
        let places = names(&text);
        if places.is_empty() {
            continue;
        }
        server.open(path, &text);
        for version in 0..5 {
            let (offset, name) = *random.pick(&places);
            let at = position(&text, offset + name.len());
            let file = json!({ "uri": server.uri(path), "version": version + 2 });
            let change = json!([{ "range": { "start": at, "end": at }, "text": "a" }]);
            server.tell(
                "textDocument/didChange",
                json!({ "textDocument": file, "contentChanges": change }),
            );
            let mut after = at.clone();
            after["character"] = json!(at["character"].as_u64().unwrap_or_default() + 1);
            let start = Instant::now();
            let _ = server.ask(
                "textDocument/completion",
                json!({ "textDocument": file, "position": after }),
            );
            letters.push(start.elapsed());
            let back = json!([{ "range": { "start": at, "end": after }, "text": "" }]);
            server.tell(
                "textDocument/didChange",
                json!({ "textDocument": file, "contentChanges": back }),
            );
        }
        server.close(path);
    }
    letters.sort();
    let end = server.memory();
    server.stop();
    Ok(vec![
        files.len().to_string(),
        shown(first),
        shown(second),
        part(&times, 50),
        part(&times, 99),
        part(&times, 100),
        uses.join("<br>"),
        part(&letters, 50),
        part(&letters, 100),
        megabytes(after),
        megabytes(end.map(|(now, _)| now)),
        megabytes(end.map(|(_, most)| most)),
    ])
}

fn main() -> ExitCode {
    let folders: Vec<PathBuf> = env::args().skip(1).map(PathBuf::from).collect();
    if folders.is_empty() {
        eprintln!("give the folders of some projects");
        return ExitCode::from(2);
    }
    // `target/release/examples/measure`
    let own = env::current_exe().unwrap_or_default();
    let program = own
        .ancestors()
        .nth(2)
        .unwrap_or(Path::new("."))
        .join("letoscope");
    if !program.is_file() {
        eprintln!(
            "{} is not there: cargo build --release -p letoscope",
            program.display()
        );
        return ExitCode::FAILURE;
    }
    let mut columns = Vec::new();
    for folder in &folders {
        eprintln!("{}...", folder.display());
        match measure(&program, folder) {
            Ok(column) => columns.push((folder, column)),
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        }
    }
    let name = |folder: &Path| {
        folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let names: Vec<String> = columns.iter().map(|(folder, _)| name(folder)).collect();
    println!("| | {} |", names.join(" | "));
    println!("|---|{}", "---|".repeat(names.len()));
    for (number, row) in ROWS.iter().enumerate() {
        let values: Vec<&str> = columns.iter().map(|(_, column)| &*column[number]).collect();
        println!("| {row} | {} |", values.join(" | "));
    }
    ExitCode::SUCCESS
}
