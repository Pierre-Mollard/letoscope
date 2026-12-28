//! The record of a session: every message between the editor and the server, with its time. It is only there when the user asks
//! for it, because it contains their code.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use lsp_server::{Connection, Message};
use serde_json::json;

/// Puts itself between the editor and the server, and writes a line of JSON for each message:
/// `{"at": 12.5, "from": "editor", "message": {...}}`. The time is in milliseconds, from the start.
pub fn record(editor: Connection, path: &Path) -> io::Result<Connection> {
    let file = Arc::new(Mutex::new(BufWriter::new(File::create(path)?)));
    let start = Instant::now();
    let (inside, server) = Connection::memory();
    let write = move |from: &str, message: &Message| {
        let at = start.elapsed().as_secs_f64() * 1000.0;
        let line = json!({ "at": at, "from": from, "message": message });
        let mut file = file.lock().expect("no thread stops here");
        // A full disk must not stop the server. Each line is there even if the session ends badly.
        let _ = writeln!(file, "{line}").and_then(|()| file.flush());
    };
    let (Connection { sender, receiver }, to_editor) = (inside, editor.sender);
    let write_answers = write.clone();
    thread::spawn(move || {
        for message in editor.receiver {
            write("editor", &message);
            if sender.send(message).is_err() {
                return;
            }
        }
    });
    thread::spawn(move || {
        for message in receiver {
            write_answers("server", &message);
            if to_editor.send(message).is_err() {
                return;
            }
        }
    });
    Ok(server)
}
