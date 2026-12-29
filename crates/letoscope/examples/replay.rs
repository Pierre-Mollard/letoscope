//! Plays a recorded session again, and says which answers are not the same:
//!
//! ```text
//! cargo run --release -p letoscope --example replay -- <record> [<project>]
//! ```
//!
//! The project has to be as it was at the start of the session. A second folder can be given when it is somewhere else now.

#[path = "../tests/client/mod.rs"]
mod client;

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;
use std::{env, fs};

use lsp_server::{Message, RequestId, Response};
use serde_json::Value;

/// One line of a record.
struct Line {
    is_from_editor: bool,
    message: Message,
}

fn read(path: &str, folder: Option<&str>) -> Result<Vec<Line>, String> {
    let mut text = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    let first = text.lines().next().unwrap_or_default();
    let first: Value = serde_json::from_str(first).map_err(|error| format!("{path}: {error}"))?;
    let params = &first["message"]["params"];
    let old = params["workspaceFolders"][0]["uri"]
        .as_str()
        .or(params["rootUri"].as_str());
    if let (Some(new), Some(old)) = (folder, old) {
        let new = Path::new(new)
            .canonicalize()
            .map_err(|error| format!("{new}: {error}"))?;
        text = text.replace(old, &format!("file://{}", new.display()));
    }
    let lines = text.lines().zip(1..).map(|(line, number)| {
        let wrong = |error: &dyn std::fmt::Display| format!("{path}:{number}: {error}");
        let mut line: Value = serde_json::from_str(line).map_err(|error| wrong(&error))?;
        let message = serde_json::from_value(line["message"].take());
        Ok(Line {
            is_from_editor: line["from"] == "editor",
            message: message.map_err(|error| wrong(&error))?,
        })
    });
    lines.collect()
}

fn answers(lines: &[Line]) -> HashMap<&RequestId, &Response> {
    let answers = lines.iter().filter(|line| !line.is_from_editor);
    let answers = answers.filter_map(|line| match &line.message {
        Message::Response(response) => Some((&response.id, response)),
        _ => None,
    });
    answers.collect()
}

/// The places can come in any order.
fn sorted(value: &Value) -> Value {
    match value {
        Value::Array(list) => {
            let mut list: Vec<Value> = list.iter().map(sorted).collect();
            list.sort_by_key(Value::to_string);
            list.into()
        }
        _ => value.clone(),
    }
}

fn play(path: &str, folder: Option<&str>) -> Result<bool, String> {
    let lines = read(path, folder)?;
    let known = answers(&lines);
    let program = env::current_exe().map_err(|error| error.to_string())?;
    // `target/release/examples/replay`
    let program = program.ancestors().nth(2).unwrap_or(Path::new("."));
    let program = program.join("letoscope");
    let mut command = Command::new(&program);
    let command = command
        .args(["lsp", "--alone"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let process = command.stderr(Stdio::null()).spawn();
    let process = process.map_err(|error| format!("{}: {error}", program.display()))?;
    let mut server = client::Raw::new(process);
    let (mut count, mut different, mut times) = (0, 0, Vec::new());
    let mut waiting: HashMap<RequestId, (String, Instant)> = HashMap::new();
    for line in &lines {
        match (&line.message, line.is_from_editor) {
            (message, true) => {
                if let Message::Request(request) = message {
                    waiting.insert(request.id.clone(), (request.method.clone(), Instant::now()));
                }
                // The new server asks its own questions, and they are answered alone.
                if !matches!(message, Message::Response(_)) {
                    server.send(message.clone());
                }
            }
            // The next messages of the editor came after this answer.
            (Message::Response(old), false) => {
                while waiting.contains_key(&old.id) {
                    let new = server.receive().ok_or("the server has stopped")?;
                    let Message::Response(new) = new else {
                        continue;
                    };
                    let Some((method, start)) = waiting.remove(&new.id) else {
                        continue;
                    };
                    let time = start.elapsed().as_secs_f64() * 1000.0;
                    let old = known
                        .get(&new.id)
                        .map(|old| old.response_result.as_ref().map(sorted).ok());
                    let is_same = old == Some(new.response_result.as_ref().map(sorted).ok());
                    count += 1;
                    if !is_same {
                        different += 1;
                        println!("another answer to {method}, number {}", new.id);
                    }
                    times.push((time, method, new.id));
                }
            }
            // The end of a long work: the editor waited for it, or not.
            (Message::Notification(one), false)
                if one.method == "$/progress" && one.params["value"]["kind"] == "end" =>
            {
                server.wait_for_an_end();
            }
            _ => {}
        }
    }
    times.sort_by(|one, other| other.0.total_cmp(&one.0));
    println!("{count} answers, {different} are not the same");
    for (time, method, id) in times.iter().take(5) {
        println!("{time:8.1} ms  {method}, number {id}");
    }
    Ok(different == 0)
}

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match arguments[..] {
        [path] => play(path, None),
        [path, folder] => play(path, Some(folder)),
        _ => Err("give a record, and maybe the folder of the project".into()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
