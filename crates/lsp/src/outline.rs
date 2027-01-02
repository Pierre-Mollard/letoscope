//! What the map asks to the server of the project, that the editors also use.

use std::fs;
use std::path::Path;
use std::time::Duration;

use lsp_server::{Connection, Message, Notification, Request};
use model::Outline;
use serde_json::{Value, json};

use crate::{own, uri};

const FIRST: i32 = 0;
const ASKED: i32 = 1;

/// The files of a project and the links between them, once it is read. `say` gets what the server is doing. The server is started if
/// needed, and stays for `stay` after that.
pub fn outline(folder: &Path, stay: Duration, say: &dyn Fn(String)) -> Result<Outline, String> {
    let wrong = |error| format!("{}: {error}", folder.display());
    let folder = folder.canonicalize().map_err(wrong)?;
    if !folder.is_dir() {
        return Err(format!("{} is not a folder", folder.display()));
    }
    let server = connect(&folder, stay);
    let path = ask(&server, &folder, say)?;
    let wrong = |error: &dyn std::fmt::Display| format!("{path}: {error}");
    let bytes = fs::read(&path).map_err(|error| wrong(&error))?;
    let outline = Outline::from_bytes(&bytes).map_err(|error| wrong(&error))?;
    // It is only for us. Another map can have removed it just before.
    let _ = fs::remove_file(&path);
    Ok(outline)
}

fn connect(folder: &Path, stay: Duration) -> Connection {
    #[cfg(unix)]
    match crate::share::join(folder, stay) {
        Ok(server) => return server,
        Err(error) => eprintln!("letoscope: this map has its own server: {error}"),
    }
    let _ = (folder, stay);
    let (inside, server) = Connection::memory();
    std::thread::spawn(move || crate::serve(server));
    inside
}

/// The path of the file that the server has written.
fn ask(server: &Connection, folder: &Path, say: &dyn Fn(String)) -> Result<String, String> {
    const GONE: &str = "the server has stopped";
    let send = |message: Message| server.sender.send(message).map_err(|_| GONE.to_owned());
    // As an agent, it waits for the whole project.
    let first = json!({
        "processId": null,
        "rootUri": uri::from_path(folder),
        "capabilities": { "window": { "workDoneProgress": true } },
        "initializationOptions": { "agent": true },
    });
    send(Request::new(FIRST.into(), "initialize".into(), first).into())?;
    send(Notification::new("initialized".into(), json!({})).into())?;
    send(Request::new(ASKED.into(), own::OUTLINE.into(), Value::Null).into())?;
    let mut title = String::new();
    for message in &server.receiver {
        match message {
            Message::Notification(message) if message.method == "$/progress" => {
                let value = &message.params["value"];
                if let Some(new) = value["title"].as_str() {
                    title = new.to_owned();
                }
                match value["percentage"].as_u64() {
                    Some(part) if part > 0 => say(format!("{title}: {part} %")),
                    // Some things don't count what they do.
                    _ if value["kind"] == "begin" => say(title.clone()),
                    _ => {}
                }
            }
            Message::Response(answer) if answer.id == ASKED.into() => {
                send(Request::new((ASKED + 1).into(), "shutdown".into(), Value::Null).into())?;
                send(Notification::new("exit".into(), Value::Null).into())?;
                let found = answer.response_result.map_err(|error| error.message)?;
                let path = found.as_str().ok_or("the server gave nothing")?;
                return Ok(path.to_owned());
            }
            _ => {}
        }
    }
    Err(GONE.into())
}
