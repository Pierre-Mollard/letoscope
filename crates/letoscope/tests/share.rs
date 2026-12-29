//! Several editors with one server, as real programs.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use lsp_server::{Message, Notification, Request, Response};
use serde_json::{Value, json};

/// Nothing takes longer, even on a slow computer.
const MOST: Duration = Duration::from_secs(20);

/// A project, with its own place for the sockets.
struct Place(PathBuf);

impl Place {
    fn new(files: &[(&str, &str)]) -> Self {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let number = LAST.fetch_add(1, Ordering::Relaxed);
        // The path of a socket can't be long.
        let name = format!("letoscope-share-{}-{number}", std::process::id());
        let place = Self(std::env::temp_dir().join(name));
        for (path, text) in files {
            place.write(path, text);
        }
        place
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join("project").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn sockets(&self) -> usize {
        let files = fs::read_dir(self.0.join("run/letoscope"))
            .into_iter()
            .flatten()
            .flatten();
        let sockets = files.filter(|one| one.path().extension().is_some_and(|end| end == "sock"));
        sockets.count()
    }

    fn wait_for_the_end(&self) {
        let start = Instant::now();
        while self.sockets() > 0 {
            assert!(start.elapsed() < MOST, "the server is still there");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Editor {
    relay: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    folder: PathBuf,
    last: i32,
    /// The messages at the end of the progress.
    done: Vec<String>,
    wrong: BTreeMap<String, Vec<String>>,
    versions: BTreeMap<String, i32>,
}

impl Editor {
    fn start(place: &Place) -> Self {
        let mut relay = Command::new(env!("CARGO_BIN_EXE_letoscope"));
        let relay = relay
            .args(["lsp", "--stay", "0"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let relay = relay.env("XDG_RUNTIME_DIR", place.0.join("run"));
        let mut relay = relay
            .env("XDG_CACHE_HOME", place.0.join("cache"))
            .spawn()
            .unwrap();
        let folder = place.0.join("project");
        let mut editor = Self {
            input: relay.stdin.take().unwrap(),
            output: BufReader::new(relay.stdout.take().unwrap()),
            relay,
            folder,
            last: 0,
            done: Vec::new(),
            wrong: BTreeMap::new(),
            versions: BTreeMap::new(),
        };
        let capabilities = json!({ "window": { "workDoneProgress": true }, "general": { "positionEncodings": ["utf-8"] } });
        let params =
            json!({ "processId": null, "rootUri": editor.uri(""), "capabilities": capabilities });
        editor.ask("initialize", params);
        editor.tell("initialized", json!({}));
        while editor.done.is_empty() {
            editor.receive();
        }
        editor
    }

    fn uri(&self, path: &str) -> String {
        let path = self.folder.join(path);
        format!("file://{}", path.to_str().unwrap().trim_end_matches('/'))
    }

    fn send(&mut self, message: Message) {
        message.write(&mut self.input).unwrap();
    }

    fn receive(&mut self) -> Message {
        let message = Message::read(&mut self.output)
            .unwrap()
            .expect("the server is there");
        match &message {
            Message::Request(request) => {
                let answer = Response::new_ok(request.id.clone(), Value::Null);
                self.send(answer.into());
            }
            Message::Notification(one) if one.method == "$/progress" => {
                let value = &one.params["value"];
                if value["kind"] == "end" {
                    self.done
                        .push(value["message"].as_str().unwrap_or_default().to_owned());
                }
            }
            Message::Notification(one) if one.method == "textDocument/publishDiagnostics" => {
                let path = Path::new(one.params["uri"].as_str().unwrap());
                let name = path.file_name().unwrap().to_str().unwrap().to_owned();
                let list = one.params["diagnostics"].as_array().unwrap().iter();
                let list = list.map(|one| one["message"].as_str().unwrap().to_owned());
                self.wrong.insert(name, list.collect());
            }
            _ => {}
        }
        message
    }

    fn tell(&mut self, method: &str, params: Value) {
        self.send(Notification::new(method.into(), params).into());
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.last += 1;
        let id = self.last;
        self.send(Request::new(id.into(), method.into(), params).into());
        loop {
            if let Message::Response(response) = self.receive()
                && response.id == id.into()
            {
                return response.response_result.unwrap();
            }
        }
    }

    fn open(&mut self, path: &str) {
        let text = fs::read_to_string(self.folder.join(path)).unwrap();
        let document =
            json!({ "uri": self.uri(path), "languageId": "c", "version": 1, "text": text });
        self.tell("textDocument/didOpen", json!({ "textDocument": document }));
        self.versions.insert(path.to_owned(), 1);
    }

    /// The file has this text in the editor, and not on the disk.
    fn change(&mut self, path: &str, text: &str) {
        let version = self.versions.get_mut(path).unwrap();
        *version += 1;
        let document = json!({ "version": *version, "uri": self.uri(path) });
        let params = json!({ "textDocument": document, "contentChanges": [{ "text": text }] });
        self.tell("textDocument/didChange", params);
    }

    /// The lines of the definitions of the name at a place, from 0.
    fn definition(&mut self, path: &str, line: u32, column: u32) -> Vec<u64> {
        let params = json!({
            "textDocument": { "uri": self.uri(path) },
            "position": { "line": line, "character": column },
        });
        let found = self.ask("textDocument/definition", params);
        let found = found.as_array().cloned().unwrap_or_default().into_iter();
        let lines = found.map(|one| one["range"]["start"]["line"].as_u64().unwrap());
        lines.collect()
    }

    fn wait_for_wrong(&mut self, path: &str, count: usize) {
        let start = Instant::now();
        while self
            .wrong
            .get(path)
            .is_none_or(|wrong| wrong.len() != count)
        {
            assert!(start.elapsed() < MOST, "{path}: {:?}", self.wrong);
            self.receive();
        }
    }

    fn leave(mut self) {
        self.ask("shutdown", Value::Null);
        self.tell("exit", Value::Null);
        assert!(self.relay.wait().unwrap().success());
    }
}

const MAIN: &str = "void push(int a);\nint main(void) { push(1); }\n";
const QUEUE: &str =
    "#ifdef CONFIG_FAST\nvoid push(int a) { }\n#else\nvoid push(int a) { a++; }\n#endif\n";

#[test]
fn two_editors() {
    let files = [
        ("main.c", MAIN),
        ("queue.c", QUEUE),
        (".config", "CONFIG_FAST=y\n"),
    ];
    let place = Place::new(&files);
    let mut one = Editor::start(&place);
    let mut other = Editor::start(&place);
    assert_eq!(place.sockets(), 1);
    assert_eq!(other.done, ["2 files, already read for another editor"]);
    for editor in [&mut one, &mut other] {
        editor.open("main.c");
        editor.open("queue.c");
        assert_eq!(editor.definition("main.c", 1, 18), [1, 3]);
    }
    // What one doesn't save is only for it, whoever asks first.
    one.change("queue.c", &format!("\n\n{QUEUE}"));
    for _ in 0..3 {
        assert_eq!(one.definition("main.c", 1, 18), [3, 5]);
        assert_eq!(other.definition("main.c", 1, 18), [1, 3]);
    }
    other.change("main.c", &format!("\n{MAIN}"));
    assert_eq!(one.definition("main.c", 1, 18), [3, 5]);
    assert_eq!(other.definition("main.c", 2, 18), [1, 3]);
    // Each one looks at its own build.
    let select = json!({ "command": "letoscope.selectBuild", "arguments": [".config"] });
    other.ask("workspace/executeCommand", select);
    assert_eq!(other.definition("main.c", 2, 18), [1]);
    assert_eq!(one.definition("main.c", 1, 18), [3, 5]);
    assert_eq!(other.definition("main.c", 2, 18), [1]);
    // The one that leaves takes its texts with it.
    one.leave();
    assert_eq!(other.definition("main.c", 2, 18), [1]);
    let mut third = Editor::start(&place);
    third.open("main.c");
    assert_eq!(third.definition("main.c", 1, 18), [1]);
    third.leave();
    assert_eq!(place.sockets(), 1);
    other.leave();
    place.wait_for_the_end();
}

/// An editor that doesn't ask anything still sees what the other one saves.
#[test]
fn saved_by_the_other() {
    let main = "#include \"queue.h\"\nint main(void) { push(1); }\n";
    let place = Place::new(&[("main.c", main), ("queue.h", "void push(int a);\n")]);
    let (mut one, mut other) = (Editor::start(&place), Editor::start(&place));
    one.open("main.c");
    one.wait_for_wrong("main.c", 0);
    other.open("queue.h");
    let new = "void push(int a, int b);\n";
    other.change("queue.h", new);
    place.write("queue.h", new);
    let document = json!({ "textDocument": { "uri": other.uri("queue.h") } });
    other.tell("textDocument/didSave", document);
    one.wait_for_wrong("main.c", 1);
    assert_eq!(one.wrong["main.c"], ["`push` takes 2 arguments, and not 1"]);
    // An editor that crashes says nothing.
    other.relay.kill().unwrap();
    other.relay.wait().unwrap();
    assert_eq!(one.definition("main.c", 1, 18), [0]);
    one.leave();
    place.wait_for_the_end();
}

/// Several ones start at the same time: there is still one server.
#[test]
fn all_at_once() {
    let place = Place::new(&[("main.c", MAIN), ("queue.c", QUEUE)]);
    thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                let mut editor = Editor::start(&place);
                editor.open("main.c");
                assert_eq!(editor.definition("main.c", 1, 18), [1, 3]);
                assert_eq!(place.sockets(), 1);
                // The others are not here yet, or not any more.
                thread::sleep(Duration::from_millis(300));
                editor.leave();
            });
        }
    });
    place.wait_for_the_end();
}
