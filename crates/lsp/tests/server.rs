//! The server, with a small editor in front of it, on projects that are written on the disk.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

/// Nothing takes as long, even on a slow computer.
const MOST: Duration = Duration::from_secs(20);

struct Editor {
    folder: PathBuf,
    connection: Connection,
    server: Option<JoinHandle<Result<(), String>>>,
    next: i32,
    /// The messages for the user.
    said: Vec<String>,
    /// What the user can pick, and the number of what they pick.
    offered: Vec<String>,
    /// The last change that the server asked for.
    applied: Value,
    picks: Option<usize>,
    /// What is shown as wrong in each file: the line, then the message.
    wrong: BTreeMap<String, Vec<String>>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// `src/a.c 2:4`, from 0 as in LSP, for each place.
type Places = Vec<String>;

impl Editor {
    /// Starts a server that didn't get its first message.
    fn new(files: &[(&str, &str)]) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lsp-{}-{number} é", std::process::id());
        let folder = std::env::temp_dir().join(name);
        for (path, text) in files {
            let path = folder.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let (connection, other) = Connection::memory();
        Self {
            folder,
            connection,
            server: Some(thread::spawn(|| lsp::serve(other))),
            next: 0,
            said: Vec::new(),
            offered: Vec::new(),
            applied: Value::Null,
            picks: None,
            wrong: BTreeMap::new(),
        }
    }

    /// Stops the server, and starts another one for the same project.
    fn restart(&mut self) {
        assert!(self.ask("shutdown", Value::Null).response_result.is_ok());
        self.tell("exit", Value::Null);
        assert_eq!(self.end(), Ok(()));
        let (connection, other) = Connection::memory();
        self.connection = connection;
        self.server = Some(thread::spawn(|| lsp::serve(other)));
    }

    /// Starts a server, and waits until the project is read.
    fn ready(files: &[(&str, &str)], encodings: &[&str]) -> Self {
        Self::new(files).ready_with(encodings)
    }

    /// The same, for a project in git.
    fn ready_in_git(files: &[(&str, &str)]) -> Self {
        let editor = Self::new(files);
        editor.git(&["init", "--quiet"]);
        editor.git(&["add", "."]);
        editor.git(&["commit", "--quiet", "--message", "first"]);
        editor.ready_with(&["utf-8"])
    }

    fn ready_with(self, encodings: &[&str]) -> Self {
        let mut editor = self;
        let folder = editor.uri("");
        let result = editor.start(json!([{ "uri": folder, "name": "a" }]), encodings);
        let capabilities = &result["capabilities"];
        assert_eq!(capabilities["definitionProvider"], true);
        assert_eq!(capabilities["referencesProvider"], true);
        let first = encodings.first().unwrap_or(&"utf-16");
        assert_eq!(capabilities["positionEncoding"], *first);
        editor.wait_for_the_project();
        editor
    }

    fn start(&mut self, folders: Value, encodings: &[&str]) -> Value {
        // Nothing is left in the folder of the user.
        self.start_with(folders, encodings, json!({ "index": "none" }))
    }

    fn start_with(&mut self, folders: Value, encodings: &[&str], options: Value) -> Value {
        let mut general = json!({});
        if !encodings.is_empty() {
            general["positionEncodings"] = json!(encodings);
        }
        let params = json!({
            "processId": null,
            "rootUri": null,
            "workspaceFolders": folders,
            "initializationOptions": options,
            "capabilities": { "general": general, "window": { "workDoneProgress": true } },
        });
        let result = self.ask("initialize", params).response_result.unwrap();
        self.tell("initialized", json!({}));
        result
    }

    fn git(&self, arguments: &[&str]) {
        let mut git = Command::new("git");
        git.current_dir(&self.folder)
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(arguments)
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        assert!(git.status().unwrap().success(), "git {arguments:?}");
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.folder.join(path), text).unwrap();
    }

    fn remove(&self, path: &str) {
        fs::remove_file(self.folder.join(path)).unwrap();
    }

    fn save(&self, path: &str) {
        let file = json!({ "uri": self.uri(path) });
        self.tell("textDocument/didSave", json!({ "textDocument": file }));
    }

    /// Asks where a name is defined until this is the answer: the server follows the disk with a small delay.
    fn wait_for_definition(&mut self, (path, line, column): (&str, u32, u32), expected: &[&str]) {
        let start = Instant::now();
        loop {
            let found = self.definition(path, line, column);
            if found == expected {
                return;
            }
            assert!(start.elapsed() < MOST, "{found:?} instead of {expected:?}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn uri(&self, path: &str) -> String {
        let folder = self.folder.to_str().unwrap();
        let path = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("{folder}/{path}")
        };
        let path = path.trim_end_matches('/');
        format!("file://{}", path.replace(' ', "%20").replace('é', "%C3%A9"))
    }

    /// The path that such an address gives, from the folder of the project.
    fn path_of(&self, uri: &str) -> String {
        let path = uri.strip_prefix(&self.uri("")).unwrap();
        let path = path.trim_start_matches('/');
        path.replace("%20", " ").replace("%C3%A9", "é")
    }

    fn tell(&self, method: &str, params: Value) {
        let message = Notification::new(method.into(), params);
        self.connection.sender.send(message.into()).unwrap();
    }

    fn send(&mut self, method: &str, params: Value) -> RequestId {
        self.next += 1;
        let request = Request::new(self.next.into(), method.into(), params);
        self.connection.sender.send(request.into()).unwrap();
        self.next.into()
    }

    /// The next message, that is not a request.
    fn receive(&mut self) -> Message {
        loop {
            let message = self.connection.receiver.recv_timeout(MOST);
            match message.expect("the server answers") {
                Message::Request(request) => {
                    let mut answer = Value::Null;
                    if request.method == "workspace/applyEdit" {
                        self.applied = request.params["edit"].clone();
                    }
                    if request.method == "window/showMessageRequest" {
                        let actions = request.params["actions"].as_array().unwrap();
                        let title = |one: &Value| one["title"].as_str().unwrap().to_owned();
                        self.offered = actions.iter().map(title).collect();
                        answer = self.picks.map_or(Value::Null, |pick| actions[pick].clone());
                    }
                    let answer = Response::new_ok(request.id, answer);
                    self.connection.sender.send(answer.into()).unwrap();
                }
                Message::Notification(message) if message.method == "window/showMessage" => {
                    let text = message.params["message"].as_str().unwrap();
                    self.said.push(text.to_owned());
                    return message.into();
                }
                Message::Notification(message)
                    if message.method == "textDocument/publishDiagnostics" =>
                {
                    let path = self.path_of(message.params["uri"].as_str().unwrap());
                    let list = message.params["diagnostics"].as_array().unwrap().iter();
                    let list = list.map(|one| {
                        let text = one["message"].as_str().unwrap();
                        format!("{}: {text}", one["range"]["start"]["line"])
                    });
                    self.wrong.insert(path, list.collect());
                }
                message => return message,
            }
        }
    }

    fn ask(&mut self, method: &str, params: Value) -> Response {
        let asked = self.send(method, params);
        loop {
            if let Message::Response(response) = self.receive() {
                assert_eq!(response.id, asked, "one answer for each question, in order");
                return response;
            }
        }
    }

    fn wait_for_the_project(&mut self) {
        loop {
            if let Message::Notification(message) = self.receive()
                && message.method == "$/progress"
                && message.params["value"]["kind"] == "end"
            {
                // The answers can come just after this message.
                thread::sleep(Duration::from_millis(50));
                return;
            }
        }
    }

    fn open(&self, path: &str, text: &str) {
        let file = json!({ "uri": self.uri(path), "languageId": "c", "version": 1, "text": text });
        self.tell("textDocument/didOpen", json!({ "textDocument": file }));
    }

    /// Replaces a part of a line, from a column to another one.
    fn change(&self, path: &str, line: u32, (from, to): (u32, u32), text: &str) {
        let place = |column| json!({ "line": line, "character": column });
        let range = json!({ "start": place(from), "end": place(to) });
        self.tell(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": self.uri(path), "version": 2 },
                "contentChanges": [{ "range": range, "text": text }],
            }),
        );
    }

    fn close(&self, path: &str) {
        let file = json!({ "uri": self.uri(path) });
        self.tell("textDocument/didClose", json!({ "textDocument": file }));
    }

    fn at(&self, path: &str, line: u32, column: u32) -> Value {
        json!({
            "textDocument": { "uri": self.uri(path) },
            "position": { "line": line, "character": column },
        })
    }

    fn definition(&mut self, path: &str, line: u32, column: u32) -> Places {
        let params = self.at(path, line, column);
        self.places("textDocument/definition", params)
    }

    fn uses(&mut self, (path, line, column): (&str, u32, u32), with_declarations: bool) -> Places {
        let mut params = self.at(path, line, column);
        params["context"] = json!({ "includeDeclaration": with_declarations });
        self.places("textDocument/references", params)
    }

    fn places(&mut self, method: &str, params: Value) -> Places {
        let result = self.ask(method, params);
        let folder = self.uri("") + "/";
        let list = result.response_result.unwrap();
        let places = list.as_array().into_iter().flatten().map(|place| {
            let uri = place["uri"].as_str().unwrap();
            let start = &place["range"]["start"];
            let inside = uri.strip_prefix(&folder);
            // A header of the system.
            let path = inside.unwrap_or_else(|| uri.strip_prefix("file://").unwrap());
            format!("{path} {}:{}", start["line"], start["character"])
        });
        places.collect()
    }

    /// The message for the user that comes after an answer.
    fn message(&mut self) -> String {
        while self.said.is_empty() {
            self.receive();
        }
        self.said.remove(0)
    }

    fn end(&mut self) -> Result<(), String> {
        self.server.take().unwrap().join().unwrap()
    }
}

const FILES: [(&str, &str); 3] = [
    ("queue.h", "void push(int a);\n"),
    (
        "src/queue.c",
        "#include \"../queue.h\"\nvoid push(int a) { }\n",
    ),
    (
        "main.c",
        "#include \"queue.h\"\nint main(void) { push(1); }\n",
    ),
];

#[test]
fn a_whole_session() {
    let mut editor = Editor::ready(&FILES, &["utf-8", "utf-16"]);
    editor.open("main.c", FILES[2].1);
    assert_eq!(editor.definition("main.c", 1, 18), ["src/queue.c 1:5"]);
    assert_eq!(editor.definition("main.c", 0, 12), ["queue.h 0:0"]);
    // Nothing there.
    assert!(editor.definition("main.c", 1, 24).is_empty());
    assert!(editor.said.is_empty(), "{:?}", editor.said);
    assert!(editor.ask("shutdown", Value::Null).response_result.is_ok());
    let late = editor.at("main.c", 1, 18);
    let late = editor.ask("textDocument/definition", late);
    assert!(late.response_result.is_err());
    editor.tell("exit", Value::Null);
    assert_eq!(editor.end(), Ok(()));
}

#[test]
fn editor_that_stops_suddenly() {
    let mut editor = Editor::ready(&FILES, &[]);
    editor.tell("exit", Value::Null);
    assert!(editor.end().is_err());
    let mut editor = Editor::ready(&FILES, &[]);
    // Its end of the pipe is closed.
    editor.connection = Connection::memory().0;
    assert!(editor.end().is_err());
}

#[test]
fn text_that_is_not_saved() {
    let mut editor = Editor::ready(&FILES, &["utf-8"]);
    editor.open("main.c", FILES[2].1);
    editor.open("src/queue.c", FILES[1].1);
    editor.change("src/queue.c", 1, (0, 0), "int first;\n\n");
    assert_eq!(editor.definition("main.c", 1, 18), ["src/queue.c 3:5"]);
    // The name is another one, then a new function has it.
    editor.change("src/queue.c", 3, (5, 9), "pop");
    assert_eq!(editor.definition("main.c", 1, 18), ["queue.h 0:5"]);
    let message = "push: defined outside the project, only declared here";
    assert_eq!(editor.message(), message);
    editor.change("main.c", 1, (0, 0), "void push(int a) { }\n");
    assert_eq!(editor.definition("main.c", 2, 18), ["main.c 1:5"]);
    // Closed without being saved: the text of the disk is back.
    editor.close("src/queue.c");
    editor.change("main.c", 1, (0, 20), "");
    assert_eq!(editor.definition("main.c", 2, 18), ["src/queue.c 1:5"]);
}

#[test]
fn uses_in_the_project() {
    let mut files = FILES.to_vec();
    files.push(("b.c", "#include \"queue.h\"\nvoid b(void) { push(2); }\n"));
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("main.c", FILES[2].1);
    // What is not saved counts.
    editor.change("main.c", 1, (17, 17), "push(3); ");
    let place = ("main.c", 1, 18);
    let used = ["b.c 1:15", "main.c 1:17", "main.c 1:26"];
    let mut found = editor.uses(place, false);
    found.sort();
    assert_eq!(found, used);
    let mut found = editor.uses(place, true);
    found.sort();
    let declared = ["queue.h 0:5", "src/queue.c 1:5"];
    assert_eq!(found, [&used[..], &declared].concat());
    // What the file uses of the header.
    assert_eq!(
        editor.uses(("main.c", 0, 0), true),
        ["main.c 1:17", "main.c 1:26"]
    );
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

#[test]
fn local_names() {
    let code = "int f(int size) {\n    int é = size;\n    return size + é;\n}\n";
    let mut editor = Editor::ready(&[("a.c", code)], &["utf-16"]);
    editor.open("a.c", code);
    assert_eq!(editor.definition("a.c", 2, 12), ["a.c 0:10"]);
    let all = ["a.c 0:10", "a.c 1:12", "a.c 2:11"];
    assert_eq!(editor.uses(("a.c", 0, 10), true), all);
    assert_eq!(editor.uses(("a.c", 0, 10), false), all[1..]);
    // What is not saved counts.
    editor.change("a.c", 2, (0, 0), "    size++;\n");
    assert_eq!(editor.uses(("a.c", 2, 4), true).len(), 4);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

#[test]
fn hover() {
    let header = "/* Adds a number. */\nvoid push(int a);\n";
    let files = [("queue.h", header), FILES[1], FILES[2]];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("main.c", FILES[2].1);
    let at = editor.at("main.c", 1, 18);
    let result = editor
        .ask("textDocument/hover", at)
        .response_result
        .unwrap();
    let expected = "```c\nvoid push(int a)\n```\n\n```text\nAdds a number.\n```\n\n`src/queue.c:2`\n\n---\n\nGiven by `#include \"queue.h\"`";
    let contents = json!({ "kind": "markdown", "value": expected });
    let place = |column| json!({ "line": 1, "character": column });
    let range = json!({ "start": place(17), "end": place(21) });
    assert_eq!(result, json!({ "contents": contents, "range": range }));
    // Nothing there.
    let at = editor.at("main.c", 1, 24);
    let result = editor.ask("textDocument/hover", at).response_result;
    assert_eq!(result.unwrap(), Value::Null);
}

/// What a build left behind, for a tool that is not read.
#[test]
fn headers_of_a_build() {
    let code = "#include \"config.h\"\n#include <lib.h>\n#include NAME\nint a = MADE + of_lib;\n";
    let files = [
        ("meson.build", "project('a', 'c')\n"),
        ("src/a.c", code),
        ("src/names.h", "#define NAME \"near.h\"\n"),
        ("src/near.h", "int near;\n"),
    ];
    let files = [
        &files[..],
        &[
            ("build/config.h", ""),
            ("sdk/lib.h", ""),
            ("other/lib.h", ""),
            (".gitignore", "build\nsdk\nother\n"),
        ],
    ]
    .concat();
    let editor = Editor::new(&files);
    editor.write("build/config.h", "\n#define MADE 4\n");
    editor.write("sdk/lib.h", "int of_lib;\n");
    let text =
        r#"[{"directory": "ROOT/build", "file": "../src/a.c", "command": "cc -I. -c ../src/a.c"}]"#;
    let root = editor.folder.canonicalize().unwrap();
    let text = text.replace("ROOT", root.to_str().unwrap());
    editor.write("build/compile_commands.json", &text);
    editor.git(&["init", "--quiet"]);
    editor.git(&["add", "."]);
    editor.write("letoscope.toml", "[build]\ninclude = [\"sdk\"]\n");
    let mut editor = editor.ready_with(&["utf-8"]);
    editor.open("src/a.c", code);
    let found = editor.definition("src/a.c", 3, 9);
    assert!(found[0].ends_with("build/config.h 1:8"), "{found:?}");
    assert_eq!(
        editor.message(),
        "MADE: in build/config.h, made by the build"
    );
    let at = editor.at("src/a.c", 3, 9);
    let hover = editor
        .ask("textDocument/hover", at)
        .response_result
        .unwrap();
    let hover = hover["contents"]["value"].as_str().unwrap().to_owned();
    assert!(
        hover.contains("`build/config.h:2`, made by the build"),
        "{hover}"
    );
    let found = editor.definition("src/a.c", 3, 17);
    assert!(found[0].ends_with("sdk/lib.h 0:4"), "{found:?}");
    // The name of the macro is the link.
    let file = json!({ "textDocument": { "uri": editor.uri("src/a.c") } });
    let links = editor
        .ask("textDocument/documentLink", file)
        .response_result
        .unwrap();
    let links = links.as_array().unwrap();
    let near = links
        .iter()
        .find(|link| link["target"] == editor.uri("src/near.h"));
    let expected = json!({
        "start": { "line": 2, "character": 9 },
        "end": { "line": 2, "character": 13 },
    });
    assert_eq!(near.unwrap()["range"], expected);
    // The settings are followed.
    editor.write("other/lib.h", "\nint of_lib;\n");
    editor.write("letoscope.toml", "[build]\ninclude = [\"other\"]\n");
    let start = Instant::now();
    while !editor
        .definition("src/a.c", 3, 17)
        .concat()
        .ends_with("other/lib.h 1:4")
    {
        assert!(start.elapsed() < MOST, "the folder is not read");
        thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn fields() {
    let header = "struct one { int size; };\nstruct two { int size; };\n";
    let code =
        "#include \"a.h\"\nint f(struct one *a, struct two *b) { return a->size + b->size; }\n";
    let other = "#include \"a.h\"\nint g(struct two *a, foo_t *b) { return a->size + b->size; }\n";
    let files = [("a.h", header), ("a.c", code), ("b.c", other)];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("a.c", code);
    assert_eq!(editor.definition("a.c", 1, 48), ["a.h 0:17"]);
    assert_eq!(editor.definition("a.c", 1, 58), ["a.h 1:17"]);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
    let mut found = editor.uses(("a.c", 1, 58), true);
    found.sort();
    assert_eq!(found, ["a.c 1:58", "a.h 1:17", "b.c 1:43"]);
    let message = editor.message();
    assert!(
        message.starts_with("size: 1 other fields with this name"),
        "{message}"
    );
    // The header is not saved.
    editor.open("a.h", header);
    editor.change("a.h", 0, (0, 0), "\n");
    assert_eq!(editor.definition("a.c", 1, 48), ["a.h 1:17"]);
}

#[test]
fn uses_that_are_not_sure() {
    let files = [
        ("one/a.c", "void run(void) { }\nvoid f(void) { run(); }\n"),
        ("two/a.c", "void run(void) { }\n"),
        ("main.c", "void g(void) { run(); run(); }\n"),
    ];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("one/a.c", files[0].1);
    assert_eq!(editor.uses(("one/a.c", 0, 6), true).len(), 4);
    assert_eq!(editor.message(), "run: can't tell for 2 of 3 uses");
}

#[test]
fn header_that_is_not_saved() {
    let mut editor = Editor::ready(&FILES, &["utf-8"]);
    editor.open("main.c", FILES[2].1);
    editor.open("queue.h", FILES[0].1);
    editor.change("queue.h", 0, (0, 0), "#define push(a) put(a)\n");
    assert_eq!(editor.definition("main.c", 1, 18), ["queue.h 0:8"]);
}

#[test]
fn columns_of_the_editor() {
    let code = "/* é€😀 */ int a; int b(void) { return a; }\n";
    let column = |length: fn(char) -> usize, before: &str| {
        let end = code.rfind(before).unwrap();
        code[..end].chars().map(length).sum::<usize>() as u32
    };
    /// What the editor offers, and the length of a character in the one that is chosen.
    type Case = (&'static [&'static str], fn(char) -> usize);
    let all: [Case; 4] = [
        (&["utf-8"], char::len_utf8),
        (&["utf-16", "utf-8"], char::len_utf16),
        (&["utf-32"], |_| 1),
        // An old editor.
        (&[], char::len_utf16),
    ];
    for (encodings, length) in all {
        let mut editor = Editor::ready(&[("a.c", code)], encodings);
        editor.open("a.c", code);
        let expected = format!("a.c 0:{}", column(length, "a; int"));
        let found = editor.definition("a.c", 0, column(length, "a; }"));
        assert_eq!(found, [expected], "{encodings:?}");
    }
}

impl Editor {
    /// The names that are proposed, in the order of the list.
    fn complete(&mut self, path: &str, line: u32, column: u32) -> Vec<Value> {
        let params = self.at(path, line, column);
        let result = self.ask("textDocument/completion", params);
        let result = result.response_result.unwrap();
        let list = result["items"].as_array().cloned().unwrap_or_default();
        let order: Vec<&str> = list
            .iter()
            .map(|one| one["sortText"].as_str().unwrap())
            .collect();
        assert!(order.is_sorted(), "{order:?}");
        list
    }
}

fn labels(list: &[Value]) -> Vec<&str> {
    list.iter()
        .map(|one| one["label"].as_str().unwrap())
        .collect()
}

#[test]
fn completion() {
    let header =
        "struct queue {\n    int size; /* How many. */\n    int *list;\n};\nvoid push(int a);\n";
    let code = "#include \"queue.h\"\nint f(struct queue *all) {\n    \n}\n";
    let mut editor = Editor::ready(&[("queue.h", header), ("a.c", code)], &["utf-16"]);
    editor.open("a.c", code);
    editor.change("a.c", 2, (4, 4), "/* é😀 */ all->");
    // The project doesn't know this text yet.
    let list = editor.complete("a.c", 2, 19);
    assert_eq!(labels(&list), ["size", "list"]);
    assert_eq!(
        (&list[0]["detail"], &list[0]["kind"]),
        (&json!("int size"), &json!(5))
    );
    editor.change("a.c", 2, (19, 19), "li");
    let list = editor.complete("a.c", 2, 21);
    assert_eq!(labels(&list), ["list"]);
    let place = |column| json!({ "line": 2, "character": column });
    let range = json!({ "start": place(19), "end": place(21) });
    assert_eq!(
        list[0]["textEdit"],
        json!({ "range": range, "newText": "list" })
    );
    // Its details, when it is selected.
    let list = editor.complete("a.c", 2, 19);
    let item = editor
        .ask("completionItem/resolve", list[0].clone())
        .response_result
        .unwrap();
    let text = item["documentation"]["value"].as_str().unwrap();
    assert!(
        text.contains("How many.") && text.contains("`queue.h:2`, in `struct queue`"),
        "{text}"
    );
    // A local name and a function.
    editor.change("a.c", 2, (0, 21), "    al");
    let list = editor.complete("a.c", 2, 6);
    assert_eq!(labels(&list)[0], "all");
    let item = editor
        .ask("completionItem/resolve", list[0].clone())
        .response_result
        .unwrap();
    let text = item["documentation"]["value"].as_str().unwrap();
    assert!(text.contains("struct queue *all"), "{text}");
    editor.change("a.c", 2, (0, 6), "    pu");
    assert_eq!(labels(&editor.complete("a.c", 2, 6))[0], "push");
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

/// They come alone, a moment after a change.
#[test]
fn errors_while_typing() {
    let files = [
        ("queue.h", "void push(int a);\n"),
        ("b.c", "#include \"queue.h\"\nvoid b(void) { push(1); }\n"),
        ("empty.h", "#define EMPTY 1\n"),
        (
            "a.c",
            "#include \"queue.h\"\nvoid a(int é) {\n    push(é);\n}\n",
        ),
    ];
    let mut editor = Editor::ready(&files, &["utf-16"]);
    let wait = |editor: &mut Editor, path: &str, expected: &[&str]| {
        let start = Instant::now();
        while editor.wrong.get(path).is_none_or(|found| found != expected) {
            assert!(start.elapsed() < MOST, "{:?}", editor.wrong);
            // They come once nothing arrives for a moment, so before the answer to this.
            thread::sleep(Duration::from_millis(400));
            editor.ask("workspace/symbol", json!({ "query": "push" }));
        }
    };
    editor.open("a.c", files[3].1);
    wait(&mut editor, "a.c", &[]);
    editor.change("a.c", 2, (11, 12), "");
    wait(&mut editor, "a.c", &["2: a `;` is missing after this"]);
    editor.change("a.c", 2, (11, 11), ";");
    wait(&mut editor, "a.c", &[]);
    // A change in another file.
    editor.open("queue.h", files[0].1);
    editor.change("queue.h", 0, (15, 15), ", int b");
    wait(
        &mut editor,
        "a.c",
        &["2: `push` takes 2 arguments, and not 1"],
    );
    editor.change("queue.h", 0, (15, 22), "");
    wait(&mut editor, "a.c", &[]);
    // What repairs it.
    editor.change("a.c", 0, (10, 17), "quue.h");
    wait(
        &mut editor,
        "a.c",
        &["0: `quue.h` is not found: is it `queue.h`?"],
    );
    let place = |column| json!({ "line": 0, "character": column });
    let params = json!({
        "textDocument": { "uri": editor.uri("a.c") },
        "range": { "start": place(0), "end": place(0) },
        "context": { "diagnostics": [] },
    });
    let found = editor.ask("textDocument/codeAction", params);
    let found = found.response_result.unwrap();
    assert_eq!(found[0]["title"], "write `queue.h`");
    let edit = &found[0]["edit"]["changes"][editor.uri("a.c")][0];
    assert_eq!(
        (&edit["newText"], &edit["range"]["start"]),
        (&json!("queue.h"), &place(10))
    );
    // Nobody needs it, in a header.
    editor.change("queue.h", 0, (0, 0), "#include \"empty.h\"\n");
    let useless = "0: nothing needs `empty.h` here";
    wait(&mut editor, "queue.h", &[useless]);
    let params = json!({
        "textDocument": { "uri": editor.uri("queue.h") },
        "range": { "start": place(0), "end": place(0) },
        "context": { "diagnostics": [] },
    });
    let found = editor.ask("textDocument/codeAction", params);
    assert_eq!(
        found.response_result.unwrap()[0]["title"],
        "remove `empty.h`"
    );
    // Nothing is left when the file is closed.
    editor.tell(
        "textDocument/didClose",
        json!({ "textDocument": { "uri": editor.uri("a.c") } }),
    );
    wait(&mut editor, "a.c", &[]);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

/// The other side of an `#if` still has the code that was changed since the last commit.
#[test]
fn forgotten_version() {
    // Nothing declares `missing`: the commit has it, so nothing is said.
    let code = "#ifdef FAST\nint size(int a) { return compute(a); }\n#else\nint size(int a) { return compute(a); }\n#endif\nint more(void) { return missing(1); }\n";
    let editor = Editor::new(&[("a.c", code)]);
    let git = |arguments: &[&str]| {
        let mut git = Command::new("git");
        git.arg("-C")
            .arg(&editor.folder)
            .args(["-c", "user.name=a", "-c", "user.email=a"]);
        assert!(git.args(arguments).output().unwrap().status.success());
    };
    git(&["init", "--quiet"]);
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "a"]);
    let mut editor = editor.ready_with(&["utf-8"]);
    editor.open("a.c", code);
    let wait = |editor: &mut Editor, expected: &[&str]| {
        let start = Instant::now();
        while editor
            .wrong
            .get("a.c")
            .is_none_or(|found| found != expected)
        {
            assert!(start.elapsed() < MOST, "{:?}", editor.wrong);
            thread::sleep(Duration::from_millis(400));
            editor.ask("workspace/symbol", json!({ "query": "size" }));
        }
    };
    wait(&mut editor, &[]);
    editor.change("a.c", 1, (33, 34), "a + 1");
    let said = "1: another version of `size` still has the code that changed here: a.c:4";
    wait(&mut editor, &[said]);
    editor.change("a.c", 3, (33, 34), "a + 1");
    wait(&mut editor, &[]);
    editor.change("a.c", 5, (32, 33), "conter");
    wait(&mut editor, &["5: `conter` is not declared anywhere"]);
}

#[test]
fn everything_that_can_be_built() {
    let makefile = "prog: a.o\n\tcc -o $@ $^\nclean:\n\trm prog\n";
    let files = [("Makefile", makefile), ("a.c", "int main(void) { }\n")];
    let mut editor = Editor::new(&files).ready_with(&["utf-8"]);
    let params = json!({ "command": "letoscope.targets" });
    let answer = editor.ask("workspace/executeCommand", params);
    let text = answer.response_result.unwrap();
    let text = text.as_str().unwrap();
    assert!(
        text.starts_with("## Only names (1)\n\nclean   Makefile:3\n"),
        "{text}"
    );
    assert!(
        text.contains("## Programs (1)\n\nprog   Makefile:1\n    needs 1 object file\n"),
        "{text}"
    );
}

/// What is not the same as in the last commit, with its uses.
#[test]
fn changes_since_the_last_commit() {
    let files = [
        (
            "queue.h",
            "void push(int a);\nvoid pop(void);\n#define SIZE 1\n",
        ),
        (
            "queue.c",
            "#include \"queue.h\"\nstatic void help(void) { }\nvoid push(int a) { help(); }\nvoid pop(void) { }\n",
        ),
        (
            "main.c",
            "#include \"queue.h\"\nstruct ops { void (*run)(int a); };\nstruct ops ops = { push };\nvoid call(struct ops *a) { a->run(1); }\nint main(void) {\n    push(1);\n#ifdef FAST\n    push(SIZE);\n#endif\n    pop();\n}\n",
        ),
    ];
    let editor = Editor::new(&files);
    let git = |arguments: &[&str]| {
        let mut git = Command::new("git");
        git.arg("-C")
            .arg(&editor.folder)
            .args(["-c", "user.name=a", "-c", "user.email=a"]);
        git.args(arguments).output().unwrap().status.success()
    };
    git(&["init", "--quiet"]);
    let mut editor = editor.ready_with(&["utf-8"]);
    let params = json!({ "command": "letoscope.changes" });
    let refused = editor
        .ask("workspace/executeCommand", params.clone())
        .response_result;
    assert_eq!(
        refused.unwrap_err().message,
        "there is no commit of git to compare with"
    );
    let git = |arguments: &[&str]| {
        let mut git = Command::new("git");
        git.arg("-C")
            .arg(&editor.folder)
            .args(["-c", "user.name=a", "-c", "user.email=a"]);
        assert!(git.args(arguments).output().unwrap().status.success());
    };
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "a"]);
    let ask = |editor: &mut Editor| {
        let answer = editor
            .ask("workspace/executeCommand", params.clone())
            .response_result;
        answer.unwrap().as_str().unwrap().to_owned()
    };
    assert_eq!(
        ask(&mut editor),
        "Nothing has changed in the C code since the last commit."
    );
    // Not saved.
    editor.open("queue.c", files[1].1);
    editor.change("queue.c", 2, (19, 26), " a++; ");
    editor.open("queue.h", files[0].1);
    editor.change("queue.h", 1, (0, 15), "");
    editor.change("queue.c", 3, (0, 18), "");
    let expected = "\
Since the last commit: 2 functions, used at 3 places, in 1 file.

`queue.c`
- `push`, line 3, changed: 3 uses in `main.c`; 1 only when `defined(FAST)`; possibly called through `ops.run` (1 call)
- `pop` is gone: still used in `main.c:10`

Nothing uses these any more:
- `help`, `queue.c:2`
";
    let found = ask(&mut editor);
    assert_eq!(found, expected, "{found}");
}

/// Without our plugin, a question comes before the change.
#[test]
fn parameters_that_change() {
    let main = "#include \"queue.h\"\nint (*all[])(int a) = { push };\nint main(void) { return push(1) + push(push(2)); }\n";
    let files = [
        ("queue.h", "int push(int a);\n"),
        (
            "queue.c",
            "#include \"queue.h\"\nint push(int a)\n{\n    return a;\n}\n",
        ),
        ("main.c", main),
    ];
    let mut editor = Editor::ready_in_git(&files);
    let new = files[1].1.replace("(int a)", "(int a, char *name)");
    editor.open("queue.c", &new);
    let place = json!({ "line": 1, "character": 5 });
    let params = json!({
        "textDocument": { "uri": editor.uri("queue.c") },
        "range": { "start": place, "end": place },
        "context": { "diagnostics": [], "only": ["refactor.rewrite"] },
    });
    let found = editor
        .ask("textDocument/codeAction", params)
        .response_result
        .unwrap();
    assert_eq!(
        found[0]["title"],
        "change 3 calls and 1 declaration of `push`"
    );
    let command = &found[0]["command"];
    let added = &command["arguments"][0]["added"][0];
    assert_eq!(
        (&added["text"], &added["default"]),
        (&json!("char *name"), &json!("NULL"))
    );
    // The user picks the first answer.
    editor.picks = Some(0);
    let params = json!({ "command": command["command"], "arguments": command["arguments"] });
    let answer = editor.ask("workspace/executeCommand", params.clone());
    assert!(answer.response_result.unwrap().is_null());
    assert_eq!(editor.offered, ["Change them", "Change nothing"]);
    editor.ask("textDocument/hover", editor.at("main.c", 0, 0));
    let edits = editor.applied["changes"][editor.uri("main.c")]
        .as_array()
        .unwrap();
    let texts: Vec<_> = edits
        .iter()
        .map(|one| one["newText"].as_str().unwrap())
        .collect();
    assert_eq!(texts, [", NULL", ", NULL), NULL"]);
    let edits = &editor.applied["changes"][editor.uri("queue.h")];
    assert_eq!(edits[0]["newText"], ", char *name");
    // With our plugin, the lines are the answer. See `neovim/parameters.lua`.
}

/// The user picks the file, then sees the places. The project is as it was until the editor makes the change.
#[test]
fn function_that_moves() {
    let queue = "#include \"queue.h\"\nstatic int twice(int a) { return 2 * a; }\nint push(int a) { return twice(a); }\n";
    let files = [
        ("queue.h", "int push(int a);\n"),
        ("queue.c", queue),
        ("sum.h", "int sum(int a);\n"),
        (
            "sum.c",
            "#include \"sum.h\"\nint sum(int a) { return a; }\n",
        ),
    ];
    let mut editor = Editor::ready_in_git(&files);
    editor.open("queue.c", queue);
    let place = json!({ "line": 1, "character": 12 });
    let params = json!({
        "textDocument": { "uri": editor.uri("queue.c") },
        "range": { "start": place, "end": place },
        "context": { "diagnostics": [], "only": ["refactor.rewrite"] },
    });
    let found = editor
        .ask("textDocument/codeAction", params)
        .response_result
        .unwrap();
    let command = &found[0]["command"];
    assert_eq!(command["title"], "move `twice` to another file");
    assert_eq!(command["arguments"][0]["files"], json!(["sum.c"]));
    let mut asked = command["arguments"][0].clone();
    let params = json!({ "command": command["command"], "arguments": [asked] });
    editor.picks = Some(0);
    editor.ask("workspace/executeCommand", params);
    editor.ask("textDocument/hover", editor.at("queue.c", 0, 0));
    assert_eq!(editor.offered, ["Change them", "Change nothing"]);
    let new = |file: &str| {
        let edits = editor.applied["changes"][editor.uri(file)]
            .as_array()
            .unwrap();
        let texts = edits
            .iter()
            .map(|one| one["newText"].as_str().unwrap().to_owned());
        texts.collect::<Vec<_>>()
    };
    assert_eq!(new("sum.c"), ["\nint twice(int a) { return 2 * a; }\n"]);
    assert_eq!(new("sum.h"), ["int twice(int a);\n"]);
    assert_eq!(new("queue.c"), ["#include \"sum.h\"\n", ""]);
    assert_eq!(editor.definition("queue.c", 2, 26), ["queue.c 1:11"]);
    asked["to"] = json!("queue.h");
    let params = json!({ "command": "letoscope.move", "arguments": [asked] });
    let answer = editor
        .ask("workspace/executeCommand", params)
        .response_result
        .unwrap_err();
    assert_eq!(
        answer.message,
        "`twice` isn't `static inline`: it can't be in a header"
    );
}

/// It is written in the other file. An editor that asks for something else when it saves gets nothing.
#[test]
fn declaration_of_a_new_function() {
    let files = [
        ("queue.h", "void push(int a);\n"),
        (
            "queue.c",
            "#include \"queue.h\"\nvoid push(int a) { }\nint size(void) { return 1; }\n",
        ),
    ];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("queue.c", files[1].1);
    let ask = |editor: &mut Editor, only: Option<&str>| {
        let place = json!({ "line": 2, "character": 5 });
        let mut params = json!({
            "textDocument": { "uri": editor.uri("queue.c") },
            "range": { "start": place, "end": place },
            "context": { "diagnostics": [] },
        });
        if let Some(only) = only {
            params["context"]["only"] = json!([only]);
        }
        let found = editor
            .ask("textDocument/codeAction", params)
            .response_result;
        found.unwrap().as_array().cloned().unwrap()
    };
    let found = ask(&mut editor, None);
    assert_eq!(found[0]["title"], "declare `size` in `queue.h`");
    let edit = &found[0]["edit"]["changes"][editor.uri("queue.h")][0];
    assert_eq!(
        (&edit["newText"], &edit["range"]["start"]["line"]),
        (&json!("int size(void);\n"), &json!(1))
    );
    assert_eq!(ask(&mut editor, Some("refactor")).len(), 1);
    for other in [
        "quickfix",
        "source.organizeImports",
        "source.fixAll",
        "refactor.extract",
    ] {
        assert_eq!(ask(&mut editor, Some(other)).len(), 0, "{other}");
    }
}

/// The calls of a function for our plugin: each one with its condition, and those that go through a pointer. A definition has its name.
#[test]
fn calls_for_the_plugin() {
    let code = "struct ops { void (*run)(void); };\nstatic void step(void) { }\nstatic struct ops all = { .run = step };\nvoid go(void) { all.run(); }\n#ifdef FAST\nvoid fast(void) { step(); }\n#endif\n";
    let mut editor = Editor::ready(&[("a.c", code)], &["utf-8"]);
    editor.open("a.c", code);
    let ask = |editor: &mut Editor, line: u32, column: u32, what: &str| {
        let mut at = editor.at("a.c", line, column);
        at["what"] = json!(what);
        let found = editor.ask("letoscope/places", at).response_result.unwrap();
        let found = found.as_array().unwrap().iter().map(|one| {
            let text = |name: &str| one[name].as_str().unwrap_or("-").to_owned();
            let parts = ["kind", "when", "inside", "name", "doubt"].map(text);
            format!("{} {}", one["range"]["start"]["line"], parts.join(" | "))
        });
        found.collect::<Vec<_>>()
    };
    let calls = [
        "5 use | defined(FAST) | fast | - | -",
        "3 use | - | go | - | through ops.run, possible",
    ];
    assert_eq!(ask(&mut editor, 1, 13, "callers"), calls);
    assert_eq!(
        ask(&mut editor, 3, 20, "implementation"),
        ["1 definition | - | - | step | -"]
    );
}

/// What only our plugin asks: the places with their conditions, and a macro step by step.
#[test]
fn for_the_plugin() {
    let code = "#define ONE 1\n#define TWICE(a) ((a) * 2)\n#ifdef FAST\nvoid run(void) { }\n#else\nvoid run(void);\n#endif\nint main(void) {\n    run();\n    return TWICE(ONE);\n}\n";
    let mut editor = Editor::ready(&[("a.c", code)], &["utf-8"]);
    editor.open("a.c", code);
    let mut at = editor.at("a.c", 8, 5);
    at["what"] = json!("references");
    let found = editor.ask("letoscope/places", at).response_result.unwrap();
    let found = found.as_array().unwrap().iter().map(|one| {
        let text = |name: &str| one[name].as_str().unwrap_or("-").to_owned();
        let line = &one["range"]["start"]["line"];
        format!(
            "{line} {} {} {}: {}",
            text("kind"),
            text("when"),
            text("inside"),
            text("text")
        )
    });
    let found: Vec<_> = found.collect();
    let expected = [
        "3 definition defined(FAST) -: void run(void) { }",
        "5 declaration !defined(FAST) -: void run(void);",
        "8 use - main: run();",
    ];
    assert_eq!(found, expected);
    let at = editor.at("a.c", 9, 13);
    let found = editor.ask("letoscope/macro", at).response_result.unwrap();
    let expected = json!({ "name": "TWICE", "definitions": [{ "place": "a.c:2", "steps": [
        { "replaced": ["TWICE"], "text": "((ONE) * 2)" },
        { "replaced": ["ONE"], "text": "((1) * 2)" },
    ] }] });
    assert_eq!(found, expected);
    let at = editor.at("a.c", 8, 5);
    assert!(
        editor
            .ask("letoscope/macro", at)
            .response_result
            .unwrap()
            .is_null()
    );
    assert_eq!(
        editor.message(),
        "there is no macro here, or it becomes nothing"
    );
}

/// It never sees the messages: it waits for the project, and an answer that is missing says why.
#[test]
fn another_name() {
    let files = [
        (
            "queue.h",
            "void push(int a);\n#define TWICE(a) (push(a), push(a))\n",
        ),
        (
            "queue.c",
            "#include \"queue.h\"\n#ifdef FAST\nvoid push(int a) { }\n#else\nvoid push(int a) { a++; }\n#endif\n",
        ),
        (
            "main.c",
            "#include \"queue.h\"\nvoid f(int é) { push(é); }\n",
        ),
    ];
    let mut editor = Editor::ready(&files, &["utf-16"]);
    editor.open("main.c", files[2].1);
    // What is not saved counts.
    editor.change("main.c", 1, (0, 0), "/* é */ ");
    let mut at = editor.at("main.c", 1, 27);
    let answer = editor.ask("textDocument/prepareRename", at.clone());
    let range =
        json!({ "start": { "line": 1, "character": 24 }, "end": { "line": 1, "character": 28 } });
    assert_eq!(answer.response_result.unwrap(), range);
    at["newName"] = "add".into();
    let answer = editor.ask("textDocument/rename", at.clone());
    let changes = answer.response_result.unwrap()["changes"].clone();
    let mut found = Vec::new();
    for (uri, edits) in changes.as_object().unwrap() {
        let name = uri.rsplit('/').next().unwrap();
        for edit in edits.as_array().unwrap() {
            assert_eq!(edit["newText"], "add");
            let start = &edit["range"]["start"];
            found.push(format!("{name}:{}:{}", start["line"], start["character"]));
        }
    }
    found.sort();
    let expected = [
        "main.c:1:24",
        "queue.c:2:5",
        "queue.c:4:5",
        "queue.h:0:5",
        "queue.h:1:18",
        "queue.h:1:27",
    ];
    assert_eq!(found, expected);
    let mut refused = |new: &str| {
        at["newName"] = new.into();
        editor
            .ask("textDocument/rename", at.clone())
            .response_result
            .unwrap_err()
            .message
    };
    assert_eq!(refused("f"), "`f` already exists: main.c:2");
    assert_eq!(refused("while"), "`while` can't be a name in C");
}

#[test]
fn coding_agent() {
    let files = [
        ("a.c", "#include \"a.h\"\nint f(void) { return g(); }\n"),
        ("a.h", "int g(void);\n"),
        ("b.c", "#include \"a.h\"\nint g(void) { return 0; }\n"),
        ("Makefile", "all: a.o b.o\n"),
    ];
    let mut editor = Editor::new(&files);
    let folder = json!([{ "uri": editor.uri(""), "name": "a" }]);
    editor.start_with(folder, &["utf-16"], json!({ "agent": true }));
    // The project is not read yet.
    editor.open("a.c", files[0].1);
    assert_eq!(editor.definition("a.c", 1, 22), ["b.c 1:4"]);
    let found = editor.ask("workspace/symbol", json!({ "query": "g" }));
    let found = found.response_result.unwrap();
    assert_eq!(found[0]["name"], "g");
    // It has to be read again, because of a new file and of new folders in the build.
    editor.write("Makefile", "CFLAGS += -Iinclude\nall: a.o b.o c.o\n");
    editor.write("c.c", "#include \"a.h\"\nint h(void) { return g(); }\n");
    editor.open("c.c", "#include \"a.h\"\nint h(void) { return g(); }\n");
    editor.tell(
        "textDocument/didSave",
        json!({ "textDocument": { "uri": editor.uri("c.c") } }),
    );
    editor.open("b.c", files[2].1);
    let mut found = editor.uses(("b.c", 1, 4), true);
    found.sort();
    assert_eq!(found, ["a.c 1:21", "a.h 0:4", "b.c 1:4", "c.c 1:21"]);
    // Nothing is wrong, but there is no name there.
    assert!(editor.definition("b.c", 1, 12).is_empty());
    // It doesn't see the doubts of a list, but it reads this.
    let mut hover = |path: &str, line, column| {
        let at = editor.at(path, line, column);
        let answer = editor
            .ask("textDocument/hover", at)
            .response_result
            .unwrap();
        let text = answer["contents"]["value"].as_str().unwrap().to_owned();
        text.rsplit_once("\n---\n\n").unwrap().1.to_owned()
    };
    assert_eq!(hover("b.c", 1, 4), "2 uses in 2 files: `.` 2");
    assert_eq!(hover("c.c", 1, 4), "no use found");
    // A file that the project doesn't have.
    editor.open("/tmp/nowhere.c", "int a;\n");
    let place = json!({
        "textDocument": { "uri": editor.uri("/tmp/nowhere.c") },
        "position": { "line": 0, "character": 4 },
    });
    let error = editor.ask("textDocument/definition", place);
    let error = error.response_result.unwrap_err().message;
    assert_eq!(error, "this file is not on the disk");
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

#[test]
fn pointers_and_errors_of_a_coding_agent() {
    let run = "#include \"ops.h\"\nstatic void go(void) { }\nstatic void old(void) { }\nstruct ops table = { .run = go };\n";
    let files = [
        ("ops.h", "struct ops { void (*run)(void); };\n"),
        ("src/run.c", run),
        (
            "src/use.c",
            "#include \"../ops.h\"\nvoid f(struct ops *a) { a->run(); }\n",
        ),
    ];
    let mut editor = Editor::new(&files);
    let folder = json!([{ "uri": editor.uri(""), "name": "a" }]);
    editor.start_with(folder, &["utf-8"], json!({ "agent": true }));
    editor.open("src/run.c", run);
    let at = editor.at("src/run.c", 1, 12);
    let hover = editor
        .ask("textDocument/hover", at)
        .response_result
        .unwrap();
    let text = hover["contents"]["value"].as_str().unwrap();
    let summary = "1 use in 1 file: `src` 1\n\nit can also be called through a pointer: `ops.run`";
    assert_eq!(text.rsplit_once("\n---\n\n").unwrap().1, summary);
    // Only what doesn't compile: `old` is not used, and an agent would remove it.
    let wrong = |editor: &mut Editor| {
        thread::sleep(Duration::from_millis(700));
        editor.ask("workspace/symbol", json!({ "query": "go" }));
        editor.wrong.get("src/run.c").cloned().unwrap_or_default()
    };
    assert!(wrong(&mut editor).is_empty());
    editor.change("src/run.c", 1, (24, 24), "nothing(;");
    assert_eq!(wrong(&mut editor).len(), 1);
}

/// They only need the text: what is on the screen, and not what the project knows.
#[test]
fn hints_after_an_endif() {
    let lines = "int a;\n".repeat(30);
    let code = format!("#ifdef A\n{lines}/* é😀 */ int b;\n#else\n#endif\n");
    let mut editor = Editor::ready(&[("a.c", "int a;\n")], &["utf-16"]);
    let ask = |editor: &mut Editor, (first, last): (u32, u32)| {
        let place = |line| json!({ "line": line, "character": 0 });
        let params = json!({
            "textDocument": { "uri": editor.uri("a.c") },
            "range": { "start": place(first), "end": place(last) },
        });
        let answer = editor.ask("textDocument/inlayHint", params);
        let hints = answer.response_result.unwrap();
        let hints = hints.as_array().into_iter().flatten();
        let hints = hints.map(|one| format!("{} {}", one["position"], one["label"]));
        hints.collect::<Vec<_>>()
    };
    editor.open("a.c", &code);
    let after_else = r#"{"character":5,"line":32} "!A""#;
    let after_endif = r#"{"character":6,"line":33} "A""#;
    assert_eq!(ask(&mut editor, (0, 40)), [after_else, after_endif]);
    // What is on the screen.
    assert_eq!(ask(&mut editor, (0, 33)), [after_else]);
    editor.change("a.c", 0, (7, 8), "B");
    assert_eq!(ask(&mut editor, (33, 34)), [after_endif.replace('A', "B")]);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

/// The editor asks it by itself: nothing is said, and a line that is being written is left alone.
#[test]
fn highlights() {
    let code = "/* é😀 */ int f(int count) { return count; }\nint g(void) { return 1; }\n";
    let mut editor = Editor::ready(&[("a.c", code)], &["utf-16"]);
    editor.open("a.c", code);
    let ask = |editor: &mut Editor, line: u32, column: u32| {
        let params = json!({
            "textDocument": { "uri": editor.uri("a.c") },
            "position": { "line": line, "character": column },
        });
        let answer = editor.ask("textDocument/documentHighlight", params);
        let answer = answer.response_result.unwrap();
        let empty = Vec::new();
        let list = answer.as_array().unwrap_or(&empty).iter();
        let start = |one: &Value| one["range"]["start"]["character"].as_u64().unwrap();
        list.map(start).collect::<Vec<_>>()
    };
    assert_eq!(ask(&mut editor, 0, 22), [20, 36]);
    assert_eq!(ask(&mut editor, 0, 15), [14]);
    // Not on a name.
    assert_eq!(ask(&mut editor, 0, 10), [] as [u64; 0]);
    // It isn't saved yet.
    editor.change("a.c", 1, (21, 22), "f(2)");
    assert_eq!(ask(&mut editor, 0, 14), [14, 21]);
    assert_eq!(ask(&mut editor, 1, 21), [14, 21]);
    // `/*` would hide the end of the file.
    editor.change("a.c", 1, (14, 14), "/* return ");
    assert_eq!(ask(&mut editor, 1, 18), [] as [u64; 0]);
    assert_eq!(ask(&mut editor, 0, 36), [20, 36]);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

/// From a `.c` file to its header, and back.
#[test]
fn partner_of_a_file() {
    let header = "void start(void);\nvoid stop(void);\n";
    let code = "#include \"../clock.h\"\nvoid start(void) { }\nvoid stop(void) { }\n";
    let files = [
        ("a b/é.c", "#include \"é.h\"\nint f(void) { return 0; }\n"),
        ("a b/é.h", "int f(void);\n"),
        ("clock.h", header),
        ("arm/clock.c", code),
        ("x86/clock.c", code),
        ("alone.c", "int main(void) { return 0; }\n"),
    ];
    let mut editor = Editor::ready(&files, &["utf-16"]);
    let partner = |editor: &mut Editor, path: &str| {
        let text = files.iter().find(|(own, _)| *own == path).unwrap().1;
        editor.open(path, text);
        let params = json!({ "uri": editor.uri(path) });
        let answer = editor.ask("textDocument/switchSourceHeader", params);
        let answer = answer.response_result.unwrap();
        answer.as_str().map(|uri| editor.path_of(uri))
    };
    // Without any question when there is one answer.
    assert_eq!(partner(&mut editor, "a b/é.c").unwrap(), "a b/é.h");
    assert_eq!(partner(&mut editor, "a b/é.h").unwrap(), "a b/é.c");
    assert_eq!(partner(&mut editor, "x86/clock.c").unwrap(), "clock.h");
    assert!(editor.offered.is_empty());
    // The user leaves the list, then picks something.
    assert_eq!(partner(&mut editor, "clock.h"), None);
    assert_eq!(editor.offered, ["arm/clock.c", "x86/clock.c"]);
    editor.picks = Some(1);
    assert_eq!(partner(&mut editor, "clock.h").unwrap(), "x86/clock.c");
    assert!(editor.said.is_empty(), "{:?}", editor.said);
    assert_eq!(partner(&mut editor, "alone.c"), None);
    // The message comes after the answer.
    editor.receive();
    assert_eq!(editor.said, ["no other file goes with alone.c"]);
}

#[test]
fn formatting() {
    let code = "int f(int é)\n{\n  g( é );\n  h( );\n}\n";
    let files = [
        ("a.c", code),
        ("b/b.c", code),
        ("b/c.c", "int f(void)\n{\n    g(;\n"),
    ];
    let editor = Editor::new(&files);
    editor.write(
        "b/.clang-format",
        "IndentWidth: 8\nUseTab: Always\nBreakBeforeBraces: Linux\nInsertBraces: true\nAllowShortFunctionsOnASingleLine: None\n",
    );
    editor.write("letoscope.toml", "[format]\non_save = false\n");
    let mut editor = editor.ready_with(&["utf-16"]);
    for (path, text) in files {
        editor.open(path, text);
    }
    let ask = |editor: &mut Editor, path: &str, lines: Option<(u32, u32)>| {
        let mut params = json!({ "textDocument": { "uri": editor.uri(path) }, "options": { "tabSize": 4, "insertSpaces": true } });
        let method = match lines {
            Some((first, last)) => {
                params["range"] = json!({ "start": { "line": first, "character": 3 }, "end": { "line": last, "character": 3 } });
                "textDocument/rangeFormatting"
            }
            None => "textDocument/formatting",
        };
        let edits = editor.ask(method, params).response_result.unwrap();
        let edits = edits.as_array().cloned().unwrap_or_default().into_iter();
        let edits = edits.map(|one| {
            let (start, end) = (&one["range"]["start"], &one["range"]["end"]);
            format!(
                "{}:{}-{}:{} {}",
                start["line"], start["character"], end["line"], end["character"], one["newText"]
            )
        });
        edits.collect::<Vec<_>>()
    };
    // Nothing says how the project is written. It is only said once.
    assert_eq!(ask(&mut editor, "a.c", None), [""; 0]);
    assert_eq!(
        editor.message(),
        "not formatted: neither letoscope.toml nor a .clang-format gives a style"
    );
    assert_eq!(ask(&mut editor, "a.c", None), [""; 0]);
    let edits = [
        "1:1-2:2 \"\\n\\t\"",
        "2:4-2:5 \"\"",
        "2:6-2:7 \"\"",
        "2:9-3:2 \"\\n\\t\"",
        "3:4-3:5 \"\"",
    ];
    assert_eq!(ask(&mut editor, "b/b.c", None), edits);
    assert!(editor.message().ends_with("not followed: InsertBraces"));
    assert_eq!(ask(&mut editor, "b/b.c", Some((3, 3))), edits[3..]);
    assert_eq!(ask(&mut editor, "b/c.c", None), [""; 0]);
    let said = editor.message();
    assert!(said.starts_with("not formatted, line 2: "), "{said}");
}

/// What a key, a save and the question of LSP do, for each `letoscope.toml`.
#[test]
fn settings_of_the_formatting() {
    let code = "int f(int a)\n{\n   if (a)\n      g( a );\n}\n";
    let mut editor = Editor::ready(&[("a.c", code), ("b/b.c", code)], &["utf-8"]);
    editor.write("b/.clang-format", "IndentWidth: 5\n");
    editor.open("a.c", code);
    editor.open("b/b.c", code);
    let formatted = |editor: &mut Editor, path: &str, cause: &str| {
        let file = json!({ "uri": editor.uri(path) });
        let (method, params) = match cause {
            "lsp" => (
                "textDocument/formatting",
                json!({ "textDocument": file, "options": { "tabSize": 4, "insertSpaces": true } }),
            ),
            _ => (
                "letoscope/format",
                json!({ "textDocument": file, "isSave": cause == "save" }),
            ),
        };
        let edits = editor.ask(method, params).response_result.unwrap();
        let edits = edits.as_array()?.iter().rev();
        let mut text: Vec<String> = code.split('\n').map(str::to_owned).collect();
        for one in edits {
            let at = |end: &str, what: &str| one["range"][end][what].as_u64().unwrap() as usize;
            let after = text[at("end", "line")][at("end", "character")..].to_owned();
            let before = text[at("start", "line")][..at("start", "character")].to_owned();
            let new = before + one["newText"].as_str().unwrap() + &after;
            text.splice(at("start", "line")..=at("end", "line"), [new]);
        }
        Some(text.join("\n"))
    };
    let own = "int f(int a) {\n   if (a)\n      g(a);\n}\n";
    let clang = "int f(int a) {\n     if (a)\n          g(a);\n}\n";
    // A project that was just cloned: only the key changes something.
    for path in ["a.c", "b/b.c"] {
        for cause in ["save", "lsp"] {
            assert_eq!(formatted(&mut editor, path, cause), None, "{path} {cause}");
        }
    }
    assert_eq!(formatted(&mut editor, "a.c", "key").as_deref(), Some(own));
    assert_eq!(
        formatted(&mut editor, "b/b.c", "key").as_deref(),
        Some(clang)
    );
    let toml = "int f(int a)\n{\n    if (a)\n        g(a);\n}\n";
    let style = "indent = 4\nbraces = \"next-line\"\n";
    for (settings, path, causes, expected) in [
        // It says nothing of the style.
        (
            "[format]\non_save = true\n".to_owned(),
            "b/b.c",
            &["key", "save", "lsp"][..],
            clang,
        ),
        // The `.clang-format` isn't read any more.
        (format!("[format]\n{style}"), "b/b.c", &["key", "lsp"], toml),
        (
            format!("[format]\non_save = true\n{style}"),
            "a.c",
            &["key", "save", "lsp"],
            toml,
        ),
        // What is wrong changes nothing.
        (
            "[format]\nindent = 0\n".to_owned(),
            "a.c",
            &["key", "save", "lsp"],
            toml,
        ),
    ] {
        editor.write("letoscope.toml", &settings);
        for cause in ["key", "save", "lsp"] {
            let expected = causes.contains(&cause).then_some(expected);
            let found = formatted(&mut editor, path, cause);
            assert_eq!(found.as_deref(), expected, "{settings} {cause}");
        }
    }
}

/// Nothing is known of what the user wants: the key doesn't guess it.
#[test]
fn wrong_settings_at_the_start() {
    let code = "int  a;\n";
    let editor = Editor::new(&[("a.c", code), ("letoscope.toml", "[format]\nindent = 0\n")]);
    let mut editor = editor.ready_with(&["utf-8"]);
    let wrong = "letoscope.toml, line 2: a number from 1 to 32 is expected";
    assert_eq!(editor.message(), wrong);
    editor.open("a.c", code);
    let file = json!({ "textDocument": { "uri": editor.uri("a.c") } });
    let answer = editor.ask("letoscope/format", file.clone());
    assert_eq!(answer.response_result.unwrap(), Value::Null);
    assert_eq!(editor.message(), format!("not formatted: {wrong}"));
    editor.write("letoscope.toml", "[format]\nindent = 4\n");
    let answer = editor.ask("letoscope/format", file);
    assert_eq!(answer.response_result.unwrap()[0]["newText"], " ");
}

/// The messages go through, and each one has its line.
#[test]
fn recorded_session() {
    let path = std::env::temp_dir().join(format!("lsp-record-{}", std::process::id()));
    let (editor, inside) = Connection::memory();
    let server = lsp::record(inside, &path).unwrap();
    let question = Request::new(1.into(), "a/b".into(), json!({ "é": "\n" }));
    editor.sender.send(question.clone().into()).unwrap();
    let through = server.receiver.recv().unwrap();
    assert_eq!(json!(through), json!(Message::from(question)));
    let answer = Response::new_ok(1.into(), json!([2]));
    server.sender.send(answer.clone().into()).unwrap();
    let through = editor.receiver.recv().unwrap();
    assert_eq!(json!(through), json!(Message::from(answer)));
    let text = fs::read_to_string(&path).unwrap();
    let lines = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap());
    let lines: Vec<Value> = lines.collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        (&lines[0]["from"], &lines[1]["from"]),
        (&json!("editor"), &json!("server"))
    );
    assert_eq!(lines[0]["message"]["params"]["é"], "\n");
    assert_eq!(lines[1]["message"]["result"], json!([2]));
    fs::remove_file(&path).unwrap();
}

/// With clangd on the same files, the server only gives what clangd doesn't.
#[test]
fn beside_clangd() {
    let main = "\
#ifdef FAST
void run(void) { }
#else
void run(void) { }
#endif
void stop(void) { }
int é(void) { run(); stop(); return unknown(; }
#ifndef __GNUC__
#ifdef __GNUC__
int never;
#endif
#endif
";
    let mut editor = Editor::new(&[("main.c", main)]);
    let folders = json!([{ "uri": editor.uri(""), "name": "a" }]);
    let options = json!({ "beside": "clangd" });
    let result = editor.start_with(folders, &["utf-8", "utf-16"], options);
    let capabilities = &result["capabilities"];
    assert_eq!(capabilities["positionEncoding"], "utf-16");
    for name in [
        "definition",
        "references",
        "rename",
        "hover",
        "workspaceSymbol",
    ] {
        assert!(!capabilities[format!("{name}Provider")].is_null(), "{name}");
    }
    for name in [
        "completion",
        "signatureHelp",
        "documentFormatting",
        "inlayHint",
        "foldingRange",
    ] {
        assert!(capabilities[format!("{name}Provider")].is_null(), "{name}");
    }
    editor.wait_for_the_project();
    editor.open("main.c", main);
    let hover = |editor: &mut Editor, column| {
        let at = editor.at("main.c", 6, column);
        editor
            .ask("textDocument/hover", at)
            .response_result
            .unwrap()
    };
    let shown = "Depends on the build: 2 definitions\n\n`main.c:2`, when `defined(FAST)`\n\n`main.c:4`, when `!defined(FAST)`";
    assert_eq!(hover(&mut editor, 15)["contents"]["value"], shown);
    assert!(hover(&mut editor, 22).is_null());
    let start = Instant::now();
    while editor.wrong.is_empty() {
        assert!(start.elapsed() < MOST);
        // It comes once nothing arrives for a moment, so before the answer to this.
        thread::sleep(Duration::from_millis(400));
        hover(&mut editor, 22);
    }
    // The error of syntax is left to the other one.
    let never = "8: this is never compiled: it is inside `!defined(__GNUC__)`";
    assert_eq!(editor.wrong["main.c"], [never]);
}

/// A project with enough files to have an index, that is made with Kbuild.
#[test]
fn second_start() {
    let main = "#include \"api.h\"\nvoid f(void) { move(); }\n";
    let mut files = vec![
        ("Makefile".to_owned(), "obj-y += lib/ net/\n".to_owned()),
        (
            "Kconfig".into(),
            "config FAST\n\tbool\nconfig NET\n\tbool\n".into(),
        ),
        ("scripts/Makefile.build".into(), "\n".into()),
        (
            "lib/Makefile".into(),
            "obj-$(CONFIG_FAST) += fast.o\n".into(),
        ),
        (
            "net/Makefile".into(),
            "obj-$(CONFIG_NET) += main.o\n".into(),
        ),
        ("lib/fast.c".into(), "void move(void) {}\n".into()),
        ("net/main.c".into(), main.into()),
        ("net/api.h".into(), "void move(void);\n".into()),
    ];
    let others = (0..600).map(|number| (format!("lib/{number}.c"), format!("int a{number};\n")));
    files.extend(others);
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (&**path, &**text))
        .collect();
    let mut editor = Editor::new(&files);
    let place = editor.folder.with_extension("index");
    let options = json!({ "index": place });
    let folders = json!([{ "uri": editor.uri(""), "name": "a" }]);
    let index = || {
        let found = fs::read_dir(&place).into_iter().flatten().flatten();
        found
            .map(|one| one.path())
            .find(|path| path.extension().is_some_and(|end| end == "index"))
    };
    let mut written = None;
    // The third time, some files are not the same any more.
    for line in [0, 0, 1] {
        if line == 1 {
            editor.write("lib/fast.c", "\nvoid move(void) {}\n");
            editor.write("net/api.h", "int move(void);\n");
        }
        editor.start_with(folders.clone(), &["utf-8"], options.clone());
        editor.wait_for_the_project();
        editor.open("net/main.c", main);
        let mut at = editor.at("net/main.c", 1, 15);
        let expected = [format!("lib/fast.c {line}:5")];
        assert_eq!(
            editor.places("textDocument/definition", at.clone()),
            expected
        );
        at["context"] = json!({ "includeDeclaration": false });
        assert_eq!(
            editor.places("textDocument/references", at.clone()),
            ["net/main.c 1:15"]
        );
        // It needs what Kbuild says.
        at.as_object_mut().unwrap().remove("context");
        let params = json!({ "command": "letoscope.needs", "arguments": [at] });
        assert!(
            editor
                .ask("workspace/executeCommand", params)
                .response_result
                .is_ok()
        );
        let said =
            "this line is there each time its file is compiled. the file needs CONFIG_NET = y";
        assert_eq!(editor.message(), said);
        let start = Instant::now();
        while index().is_none() {
            assert!(start.elapsed() < MOST);
            thread::sleep(Duration::from_millis(10));
        }
        // A few files are not worth writing everything again.
        let now = fs::read(index().unwrap()).unwrap();
        assert!(*written.get_or_insert_with(|| now.clone()) == now);
        editor.restart();
    }
    fs::remove_dir_all(&place).unwrap();
}

/// The names that go from C to the other files, and back.
#[test]
fn hardware_files() {
    let kconfig = "config FAST\n\tbool \"Faster é\"\n\tdepends on NET\n\thelp\n\t  It is fast.\nconfig NET\n\tbool\n";
    let main = "\
#ifdef CONFIG_FAST
void copy(int *a);
#endif
extern char _end[];
struct id { const char *compatible; };
struct id ids[] = { { .compatible = \"a,chip\" } };
void start(void) { copy(0); (void)_end; }
";
    let files = [
        ("Kconfig", kconfig),
        ("Makefile", "obj-$(CONFIG_FAST) += main.o\n"),
        ("copy.S", "SYM_FUNC_START(copy)\n\tcall start\n"),
        ("a.dts", "/ { compatible = \"a,board\", \"a,chip\"; };\n"),
        ("a.lds", "SECTIONS { _end = .; }\n"),
        ("main.c", main),
    ];
    let mut editor = Editor::ready(&files, &["utf-16"]);
    for (path, text) in files {
        editor.open(path, text);
    }
    // From C.
    assert_eq!(editor.definition("main.c", 0, 10), ["Kconfig 0:7"]);
    assert_eq!(editor.definition("main.c", 6, 20), ["copy.S 0:15"]);
    assert_eq!(editor.definition("main.c", 6, 35), ["a.lds 0:11"]);
    assert_eq!(editor.definition("main.c", 5, 40), ["a.dts 0:29"]);
    let uses = |editor: &mut Editor, path: &str, line, column| {
        let mut at = editor.at(path, line, column);
        at["context"] = json!({ "includeDeclaration": true });
        editor.places("textDocument/references", at)
    };
    let found = uses(&mut editor, "main.c", 0, 10);
    assert_eq!(found, ["main.c 0:7", "Kconfig 0:7", "Makefile 0:13"]);
    assert_eq!(
        uses(&mut editor, "main.c", 5, 40),
        ["main.c 5:37", "a.dts 0:29"]
    );
    let hover = |editor: &mut Editor, path: &str, line, column| {
        let at = editor.at(path, line, column);
        let answer = editor
            .ask("textDocument/hover", at)
            .response_result
            .unwrap();
        answer["contents"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let shown = "```kconfig\nconfig FAST\n\tbool \"Faster é\"\n\tdepends on NET\n```\n\n```text\nIt is fast.\n```\n\n`Kconfig:1`";
    assert_eq!(hover(&mut editor, "main.c", 0, 10), shown);
    // The signature comes from the header, and the line from the assembly.
    let copy = hover(&mut editor, "main.c", 6, 20);
    let both = "```c\nvoid copy(int *a)\n```\n\n`main.c:2`\n\n---\n\n```c\nSYM_FUNC_START(copy)\n```\n\n`copy.S:1`";
    assert_eq!(copy, both);
    // `copy`, in assembly, calls `start`.
    let at = editor.at("main.c", 6, 6);
    let items = editor.ask("textDocument/prepareCallHierarchy", at);
    let params = json!({ "item": items.response_result.unwrap()[0] });
    let calls = editor.ask("callHierarchy/incomingCalls", params);
    let calls = calls.response_result.unwrap();
    assert_eq!(calls[0]["from"]["name"], "copy");
    assert_eq!(calls[0]["fromRanges"][0]["start"]["line"], 1);
    let said = "start: can't tell for 1 of 1 call";
    assert_eq!(editor.message(), said);
    editor.said.clear();
    // From the other files.
    assert_eq!(hover(&mut editor, "Makefile", 0, 14), shown);
    assert_eq!(editor.definition("Kconfig", 2, 13), ["Kconfig 5:7"]);
    let found = uses(&mut editor, "Kconfig", 0, 8);
    assert_eq!(found, ["Kconfig 0:7", "Makefile 0:13", "main.c 0:7"]);
    assert_eq!(editor.definition("copy.S", 1, 7), ["main.c 6:5"]);
    assert_eq!(
        uses(&mut editor, "copy.S", 0, 16),
        ["main.c 1:5", "main.c 6:19", "copy.S 0:15"]
    );
    assert_eq!(editor.definition("a.dts", 0, 30), ["main.c 5:37"]);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
    assert!(editor.definition("a.dts", 0, 18).is_empty());
    assert_eq!(
        editor.message(),
        "a,board: nothing else has it in this project"
    );
    // What another program changes, or the editor.
    editor.write("Kconfig", &format!("\n{kconfig}"));
    editor.save("Kconfig");
    assert_eq!(editor.definition("main.c", 0, 10), ["Kconfig 1:7"]);
}

/// What is shown around the code.
#[test]
fn views() {
    let code = "#include \"a.h\"\nint f(int é)\n{\n    return push(é,\n        LAST);\n}\n";
    let files = [
        (
            "a.h",
            "int push(int value, int count);\nenum order { FIRST, LAST };\n",
        ),
        ("a.c", code),
    ];
    let mut editor = Editor::ready(&files, &["utf-16"]);
    editor.open("a.c", code);
    let file = json!({ "uri": editor.uri("a.c") });
    let ask = |editor: &mut Editor, method: &str, params: Value| {
        let mut params = params;
        params["textDocument"] = file.clone();
        editor.ask(method, params).response_result.unwrap()
    };
    let links = ask(&mut editor, "textDocument/documentLink", json!({}));
    assert_eq!(links[0]["target"], editor.uri("a.h"));
    assert_eq!(
        links[0]["range"]["start"],
        json!({ "line": 0, "character": 10 })
    );
    let folds = ask(&mut editor, "textDocument/foldingRange", json!({}));
    assert_eq!(folds, json!([{ "startLine": 2, "endLine": 4 }]));
    let position = json!({ "line": 3, "character": 16 });
    let steps = ask(
        &mut editor,
        "textDocument/selectionRange",
        json!({ "positions": [position] }),
    );
    let step = |step: &Value| {
        format!(
            "{} {}",
            step["range"]["start"]["character"], step["range"]["end"]["line"]
        )
    };
    assert_eq!(step(&steps[0]), "16 3");
    assert_eq!(step(&steps[0]["parent"]), "16 4");
    assert_eq!(step(&steps[0]["parent"]["parent"]), "15 4");
    let hints = |editor: &mut Editor| {
        let range =
            json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 6, "character": 0 } });
        let found = ask(editor, "textDocument/inlayHint", json!({ "range": range }));
        let found = found.as_array().unwrap().iter().map(|one| {
            let place = &one["position"];
            format!("{}:{} {}", place["line"], place["character"], one["label"])
        });
        found.collect::<Vec<_>>()
    };
    assert_eq!(hints(&mut editor), ["3:16 \"value:\"", "4:8 \"count:\""]);
    let colors = ask(&mut editor, "textDocument/semanticTokens/full", json!({}));
    // The functions, the parameter, twice, and the value of the enum.
    assert_eq!(
        colors["data"],
        json!([
            1, 4, 1, 5, 0, 0, 6, 1, 4, 0, 2, 11, 4, 5, 0, 0, 5, 1, 4, 0, 1, 8, 4, 2, 0
        ])
    );
    // They stay at the right place when the text isn't finished.
    editor.change("a.c", 2, (1, 1), "\n    if (é");
    assert_eq!(hints(&mut editor), ["4:16 \"value:\"", "5:8 \"count:\""]);
}

/// The functions behind a pointer.
#[test]
fn calls_through_a_pointer() {
    let files = [
        (
            "a.h",
            "struct io { int (*read)(int a); };\nstruct other { int (*read)(int a); };\n",
        ),
        (
            "b.c",
            "#include \"a.h\"\nstatic int one(int a) { return a; }\nstatic int two(int a) { return a; }\nstatic int three(int a) { return a; }\nstruct io x = { .read = one }, y = { .read = two };\nstruct other z = { .read = three };\n",
        ),
        (
            "main.c",
            "#include \"a.h\"\nint f(struct io *é) { return é->read(1); }\nint g(void) { return h->read(1); }\nint k(struct other *a) { return a->read(1); }\n",
        ),
    ];
    let mut editor = Editor::ready(&files, &["utf-16"]);
    editor.open("main.c", files[2].1);
    editor.open("b.c", files[1].1);
    let ask = |editor: &mut Editor, path, line, column| {
        let at = editor.at(path, line, column);
        editor.places("textDocument/implementation", at)
    };
    assert_eq!(ask(&mut editor, "main.c", 1, 33), ["b.c 1:11", "b.c 2:11"]);
    assert!(editor.said.is_empty());
    assert_eq!(ask(&mut editor, "main.c", 3, 36), ["b.c 3:11"]);
    assert_eq!(
        editor.message(),
        "read: the only function that is stored there"
    );
    // Nobody knows what `h` is.
    assert_eq!(ask(&mut editor, "main.c", 2, 25).len(), 3);
    assert!(
        editor
            .message()
            .starts_with("found by the name of the field only")
    );
    let at = editor.at("b.c", 1, 12);
    let items = editor
        .ask("textDocument/prepareCallHierarchy", at)
        .response_result
        .unwrap();
    let params = json!({ "item": items[0] });
    let calls = editor
        .ask("callHierarchy/incomingCalls", params)
        .response_result
        .unwrap();
    let calls = calls.as_array().unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["from"]["name"], "f");
    assert_eq!(calls[0]["from"]["detail"], "through io.read, possible");
    let said = "one: nothing calls it directly in the project, and given or stored at 1 place, so 1 call through a pointer can be for it";
    assert_eq!(editor.message(), said);
}

/// The user looks at one build.
#[test]
fn selected_build() {
    let run =
        "#ifdef CONFIG_FAST\nvoid run(int é) { }\n#else\n    void run(int a) { a++; }\n#endif\n";
    let main = "void run(int a);\nint main(void) { run(1); }\n";
    let files = [("run.c", run), ("main.c", main)];
    let mut editor = Editor::ready(&files, &["utf-16"]);
    editor.open("run.c", run);
    editor.open("main.c", main);
    let select = |editor: &mut Editor, name: Option<&str>| {
        let names: Vec<&str> = name.into_iter().collect();
        let params = json!({ "command": "letoscope.selectBuild", "arguments": names });
        assert_eq!(
            editor
                .ask("workspace/executeCommand", params)
                .response_result
                .unwrap(),
            Value::Null
        );
        editor.message()
    };
    let dimmed = |editor: &mut Editor| {
        let params = json!({ "textDocument": { "uri": editor.uri("run.c") } });
        let answer = editor.ask("textDocument/semanticTokens/full", params);
        let data = answer.response_result.unwrap()["data"].clone();
        // Only what is shown as a comment: the others are names.
        let data: Vec<u64> = data
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one.as_u64().unwrap())
            .collect();
        let mut line = 0;
        let lines = data.chunks(5).filter_map(|one| {
            line += one[0];
            (one[3] == 0).then_some(line)
        });
        lines.collect::<Vec<_>>()
    };
    assert!(select(&mut editor, None).starts_with("no build is found"));
    editor.write(".config", "CONFIG_FAST=y\n");
    assert_eq!(
        editor.definition("main.c", 1, 18),
        ["run.c 1:5", "run.c 3:9"]
    );
    assert_eq!(dimmed(&mut editor), [0; 0]);
    editor.picks = Some(0);
    let said = select(&mut editor, None);
    assert_eq!(said, "looking at the build of .config, just written");
    assert_eq!(editor.offered, [".config, just written", "all the builds"]);
    assert_eq!(editor.definition("main.c", 1, 18), ["run.c 1:5"]);
    assert_eq!(dimmed(&mut editor), [3]);
    let place = editor.at("run.c", 3, 0);
    let params = json!({ "command": "letoscope.needs", "arguments": [place] });
    editor.ask("workspace/executeCommand", params);
    let said = "this line needs !CONFIG_FAST. it is not in .config, without !CONFIG_FAST. nothing says how the file is compiled: \
        configure the project, or give a compile_commands.json";
    assert_eq!(editor.message(), said);
    // `make menuconfig`
    editor.write(".config", "CONFIG_SLOW=y\n");
    editor.wait_for_definition(("main.c", 1, 18), &["run.c 3:9"]);
    assert_eq!(select(&mut editor, Some("")), "looking at all the builds");
    assert_eq!(
        editor.definition("main.c", 1, 18),
        ["run.c 1:5", "run.c 3:9"]
    );
    assert_eq!(dimmed(&mut editor), [0; 0]);
    assert!(select(&mut editor, Some("nothing")).contains("nothing"));
}

/// What a renaming changes: `a.c 1:4 new` for each place.
fn renamed(editor: &mut Editor, (path, line, column): (&str, u32, u32), new: &str) -> Vec<String> {
    let mut at = editor.at(path, line, column);
    at["newName"] = json!(new);
    let edit = editor
        .ask("textDocument/rename", at)
        .response_result
        .unwrap();
    let files = edit["changes"].as_object().cloned().unwrap_or_default();
    let changes = files.iter().flat_map(|(uri, edits)| {
        let path = editor.path_of(uri);
        let edits = edits.as_array().unwrap().iter();
        let edits = edits.map(move |one| {
            let start = &one["range"]["start"];
            format!(
                "{path} {}:{} {}",
                start["line"],
                start["character"],
                one["newText"].as_str().unwrap()
            )
        });
        edits.collect::<Vec<_>>()
    });
    let mut changes: Vec<String> = changes.collect();
    changes.sort();
    changes
}

/// The places that are not sure are shown before anything changes, and the other languages change too.
#[test]
fn renaming_everywhere() {
    let main = "void copy(void);\n/* copy: a copy */\nint main(void) { copy(); }\n#ifdef CONFIG_FAST\n#endif /* CONFIG_FAST */\n";
    let kconfig = "config FAST\n\tbool\nconfig SLOW\n\tbool\n\tdepends on !FAST\n\thelp\n\t  See CONFIG_FAST.\n";
    let files = [
        ("main.c", main),
        ("copy.S", "ENTRY(copy)\n#ifdef CONFIG_FAST_MODULE\n"),
        ("Kconfig", kconfig),
        ("Makefile", "obj-$(CONFIG_FAST) += copy.o\n"),
        ("a_defconfig", "CONFIG_FAST=y\nCONFIG_FASTER=y\n"),
    ];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    for (path, text) in files {
        editor.open(path, text);
    }
    let sure = ["copy.S 0:6 move", "main.c 0:5 move", "main.c 2:17 move"];
    editor.picks = Some(0);
    assert_eq!(renamed(&mut editor, ("main.c", 0, 6), "move"), sure);
    assert_eq!(
        editor.offered,
        ["Change the 3 sure ones", "Change all of the 5"]
    );
    editor.picks = Some(1);
    let found = renamed(&mut editor, ("copy.S", 0, 7), "move");
    assert_eq!(
        found[1..],
        [
            "main.c 0:5 move",
            "main.c 1:11 move",
            "main.c 1:3 move",
            "main.c 2:17 move"
        ]
    );
    // Nothing is picked.
    editor.picks = None;
    assert!(renamed(&mut editor, ("main.c", 0, 6), "move").is_empty());
    // An option, from each language.
    let expected = [
        "Kconfig 0:7 QUICK",
        "Kconfig 4:13 QUICK",
        "Kconfig 6:7 CONFIG_QUICK",
        "Makefile 0:6 CONFIG_QUICK",
        "a_defconfig 0:0 CONFIG_QUICK",
        "copy.S 1:7 CONFIG_QUICK_MODULE",
        "main.c 3:7 CONFIG_QUICK",
        "main.c 4:10 CONFIG_QUICK",
    ];
    assert_eq!(
        renamed(&mut editor, ("main.c", 3, 9), "CONFIG_QUICK"),
        expected
    );
    assert_eq!(
        editor.message(),
        "8 places in 5 files: they are not saved yet"
    );
    assert_eq!(renamed(&mut editor, ("Kconfig", 0, 8), "QUICK"), expected);
    assert_eq!(renamed(&mut editor, ("Makefile", 0, 14), "QUICK"), expected);
    let mut at = editor.at("Kconfig", 0, 8);
    at["newName"] = json!("SLOW");
    let refused = editor
        .ask("textDocument/rename", at)
        .response_result
        .unwrap_err();
    assert_eq!(refused.message, "`SLOW` already exists");
}

/// How many times each function of a file is used, asked for one function after the other.
#[test]
fn uses_of_the_functions() {
    let queue = "#ifdef FAST\nvoid push(int é) { }\n#else\nvoid push(int a) { a++; }\n#endif\nstatic void own(void) { push(1); }\n";
    let main =
        "void push(int a);\nvoid (*stored)(int) = push;\nint main(void) { push(1); push(2); }\n";
    let mut editor = Editor::ready(&[("queue.c", queue), ("main.c", main)], &["utf-16"]);
    editor.open("queue.c", queue);
    let ask = |editor: &mut Editor| {
        let params = json!({ "textDocument": { "uri": editor.uri("queue.c") } });
        let found = editor.ask("textDocument/codeLens", params).response_result;
        let found = found.unwrap().as_array().cloned().unwrap();
        let lines = found.into_iter().map(|one| {
            assert!(one.get("command").is_none());
            let known = editor.ask("codeLens/resolve", one).response_result.unwrap();
            let title = known["command"]["title"].as_str().unwrap();
            format!("{}: {title}", known["range"]["start"]["line"])
        });
        lines.collect::<Vec<_>>()
    };
    assert_eq!(ask(&mut editor), ["1: 4 uses", "3: 4 uses", "5: 0 uses"]);
    // The function has moved since.
    editor.change("queue.c", 0, (0, 0), "\nstatic void f(void) { own(); }\n");
    assert_eq!(ask(&mut editor), ["3: 4 uses", "5: 4 uses", "7: 0 uses"]);
    // Once the user stops, the project knows the new one.
    editor.definition("queue.c", 1, 23);
    assert_eq!(
        ask(&mut editor),
        ["1: 0 uses", "3: 4 uses", "5: 4 uses", "7: 1 use"]
    );
}

/// Nothing was built: the project lists its configurations.
#[test]
fn listed_build() {
    let run = "#ifdef CONFIG_FAST\nvoid run(void) { }\n#else\nvoid run(void) { ; }\n#endif\n";
    let main = "void run(void);\nint main(void) { run(); }\n";
    let kconfig = "config FAST\n\tbool\n\tdefault y if BIG\nconfig BIG\n\tbool \"big\"\n";
    let files = [
        ("run.c", run),
        ("main.c", main),
        ("Kconfig", kconfig),
        ("configs/big_defconfig", "CONFIG_BIG=y\n"),
        ("configs/small_defconfig", ""),
    ];
    let mut editor = Editor::ready(&files, &["utf-16"]);
    editor.open("main.c", main);
    let select = |editor: &mut Editor, names: &[&str]| {
        let params = json!({ "command": "letoscope.selectBuild", "arguments": names });
        let answer = editor.ask("workspace/executeCommand", params);
        assert_eq!(answer.response_result.unwrap(), Value::Null);
        editor.message()
    };
    editor.write(".config", "CONFIG_FAST=y\n");
    editor.picks = Some(2);
    let said = select(&mut editor, &[]);
    assert_eq!(said, "looking at the build of configs/big_defconfig");
    let expected = [
        ".config, just written",
        "all the builds",
        "configs/big_defconfig",
        "configs/small_defconfig",
    ];
    assert_eq!(editor.offered, expected);
    assert_eq!(editor.definition("main.c", 1, 17), ["run.c 1:5"]);
    select(&mut editor, &["configs/small_defconfig"]);
    assert_eq!(editor.definition("main.c", 1, 17), ["run.c 3:5"]);
    // Its file is read again when it changes.
    editor.write("configs/small_defconfig", "CONFIG_BIG=y\n");
    editor.wait_for_definition(("main.c", 1, 17), &["run.c 1:5"]);
}

/// The commands of a build are only for it: with another one, the project is read again without them.
#[test]
fn build_that_was_left_behind() {
    let code = "#include \"size.h\"\nint a = SIZE;\n";
    let kconfig = "config A\n\tbool \"a\"\n";
    let files = [
        ("Kconfig", kconfig),
        ("configs/a_defconfig", "CONFIG_A=y\n"),
        ("src/a.c", code),
        ("near/size.h", "#define SIZE 1\n"),
        ("far/inc/size.h", "\n#define SIZE 2\n"),
        (".gitignore", "build\n"),
        ("build/compile_commands.json", ""),
    ];
    let editor = Editor::new(&files);
    let root = editor.folder.canonicalize().unwrap();
    let text = r#"[{"directory": "ROOT/build", "file": "../src/a.c", "command": "cc -I../far/inc -c ../src/a.c"}]"#;
    let text = text.replace("ROOT", root.to_str().unwrap());
    editor.write("build/compile_commands.json", &text);
    editor.git(&["init", "--quiet"]);
    editor.git(&["add", "."]);
    let mut editor = editor.ready_with(&["utf-8"]);
    editor.open("src/a.c", code);
    let needs = |editor: &mut Editor| {
        let place = editor.at("src/a.c", 1, 0);
        let params = json!({ "command": "letoscope.needs", "arguments": [place] });
        editor.ask("workspace/executeCommand", params);
        editor.message()
    };
    let select = |editor: &mut Editor, name: &str| {
        let params = json!({ "command": "letoscope.selectBuild", "arguments": [name] });
        editor.ask("workspace/executeCommand", params);
        editor.message();
    };
    let place = ("src/a.c", 1, 9);
    editor.wait_for_definition(place, &["far/inc/size.h 1:8"]);
    let said = needs(&mut editor);
    let by = "only build/compile_commands.json, just written, says how the file is compiled";
    assert!(said.contains(by), "{said}");
    select(&mut editor, "configs/a_defconfig");
    editor.wait_for_definition(place, &["near/size.h 0:8"]);
    let said = needs(&mut editor);
    assert!(
        said.contains("nothing says how the file is compiled"),
        "{said}"
    );
    select(&mut editor, "build/compile_commands.json");
    editor.wait_for_definition(place, &["far/inc/size.h 1:8"]);
    select(&mut editor, "configs/a_defconfig");
    editor.wait_for_definition(place, &["near/size.h 0:8"]);
    select(&mut editor, "");
    editor.wait_for_definition(place, &["far/inc/size.h 1:8"]);
    // Back at once: the first reading is not done yet.
    select(&mut editor, "configs/a_defconfig");
    select(&mut editor, "");
    thread::sleep(Duration::from_secs(1));
    assert_eq!(editor.definition("src/a.c", 1, 9), ["far/inc/size.h 1:8"]);
}

/// The next start looks at the same build.
#[test]
fn remembered_build() {
    let run = "#ifdef CONFIG_FAST\nvoid run(void) { }\n#else\nvoid run(void) { }\n#endif\n";
    let main = "void run(void);\nint main(void) { run(); }\n";
    let files = [
        ("run.c", run),
        ("main.c", main),
        (".config", "CONFIG_FAST=y\n"),
    ];
    let mut editor = Editor::new(&files);
    let place = editor.folder.with_extension("index");
    let folders = json!([{ "uri": editor.uri(""), "name": "a" }]);
    let start = |editor: &mut Editor, options: Value| {
        editor.start_with(folders.clone(), &["utf-8"], options);
        editor.wait_for_the_project();
        editor.open("main.c", main);
    };
    let select = |editor: &mut Editor, name: &str| {
        let params = json!({ "command": "letoscope.selectBuild", "arguments": [name] });
        editor.ask("workspace/executeCommand", params);
        editor.message()
    };
    let options = json!({ "index": place });
    let both = ["run.c 1:5", "run.c 3:5"];
    start(&mut editor, options.clone());
    assert_eq!(editor.definition("main.c", 1, 17), both);
    assert!(select(&mut editor, ".config").starts_with("looking at the build of .config"));
    editor.restart();
    start(&mut editor, options.clone());
    assert_eq!(
        editor.message(),
        "looking at the build of .config, as the last time"
    );
    assert_eq!(editor.definition("main.c", 1, 17), ["run.c 1:5"]);
    // An agent would not know it.
    editor.restart();
    start(&mut editor, json!({ "index": place, "agent": true }));
    assert_eq!(editor.definition("main.c", 1, 17), both);
    assert!(editor.said.is_empty());
    // The build is gone: it is said once.
    editor.restart();
    fs::remove_file(editor.folder.join(".config")).unwrap();
    start(&mut editor, options.clone());
    assert!(editor.message().starts_with("looking at all the builds: "));
    editor.restart();
    start(&mut editor, options);
    assert_eq!(editor.definition("main.c", 1, 17), both);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
    fs::remove_dir_all(&place).unwrap();
}

/// The values of an enum, before any letter.
#[test]
fn completion_of_the_right_type() {
    let header = "enum color { RED, GREEN };\nvoid paint(int size, enum color color);\n";
    let code = "#include \"paint.h\"\nvoid f(enum color own, int size) {\n    \n}\n";
    let mut editor = Editor::ready(&[("paint.h", header), ("a.c", code)], &["utf-16"]);
    editor.open("a.c", code);
    editor.change("a.c", 2, (4, 4), "switch (own) { case RED: case ");
    assert_eq!(labels(&editor.complete("a.c", 2, 34))[0], "GREEN");
    editor.change("a.c", 2, (4, 34), "paint(");
    assert_eq!(labels(&editor.complete("a.c", 2, 10))[0], "size");
    editor.change("a.c", 2, (10, 10), "size, ");
    let list = editor.complete("a.c", 2, 16);
    let first: Vec<_> = labels(&list).into_iter().take(3).collect();
    assert!(!first.contains(&"size"), "{first:?}");
    for name in ["own", "RED", "GREEN"] {
        assert!(first.contains(&name), "{first:?}");
    }
}

/// Its header comes with it.
#[test]
fn completion_of_a_name_that_is_not_included() {
    let files = [
        ("queue.h", "void push(int a);\n"),
        ("b.c", "#include \"queue.h\"\n"),
        ("one.h", "int size_of_it(void);\n"),
        ("c.c", "#include \"one.h\"\n"),
        ("two.h", "long size_of_it(void);\n"),
        ("d.c", "#include \"two.h\"\n"),
        (
            "a.c",
            "/* é */ #include \"some.h\"\nint f(void) {\n    pus\n}\n",
        ),
    ];
    let code = files[6].1;
    let mut editor = Editor::ready(&files, &["utf-16"]);
    editor.open("a.c", code);
    let list = editor.complete("a.c", 2, 7);
    assert_eq!(labels(&list), ["push"]);
    let start = json!({ "line": 1, "character": 0 });
    let range = json!({ "start": start, "end": start });
    let edit = json!({ "range": range, "newText": "#include \"queue.h\"\n" });
    assert_eq!(list[0]["additionalTextEdits"], json!([edit]));
    let description = |one: &Value| one["labelDetails"]["description"].clone();
    assert_eq!(description(&list[0]), "adds queue.h");
    // The editor asks for the details before it accepts the name: the line must still be there.
    let item = editor
        .ask("completionItem/resolve", list[0].clone())
        .response_result
        .unwrap();
    assert_eq!(item["additionalTextEdits"], json!([edit]));
    // Two headers have it: only the name is inserted.
    editor.change("a.c", 2, (4, 7), "size_of");
    let list = editor.complete("a.c", 2, 11);
    assert_eq!(labels(&list), ["size_of_it"]);
    assert_eq!(list[0]["additionalTextEdits"], Value::Null);
    assert_eq!(description(&list[0]), "one.h is not included");
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

/// What the user is writing hides nothing until it is finished, or saved.
#[test]
fn code_that_is_half_written() {
    let code = "#include \"queue.h\"\n\nint first(void) {\n    push(1);\n}\n\n\
                /* It is the second one. */\nint second(void) {\n    push(2);\n}\n";
    let files = [FILES[0], FILES[1], ("main.c", code)];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("main.c", code);
    editor.open("queue.h", FILES[0].1);
    let check = |editor: &mut Editor, lines: &[u32]| {
        let expected: Vec<_> = lines
            .iter()
            .map(|line| format!("main.c {line}:4"))
            .collect();
        assert_eq!(editor.uses(("queue.h", 0, 5), false), expected);
    };
    check(&mut editor, &[3, 8]);
    // Without its end, the comment goes up to the end of the next one.
    editor.change("main.c", 1, (0, 0), "/* Both of");
    check(&mut editor, &[3, 8]);
    assert_eq!(editor.definition("main.c", 3, 5), ["src/queue.c 1:5"]);
    editor.change("main.c", 1, (10, 10), "\n * them are used.");
    check(&mut editor, &[4, 9]);
    editor.change("main.c", 2, (17, 17), " */");
    check(&mut editor, &[4, 9]);
    // A function without its end: a question about it reads it.
    editor.change("main.c", 2, (20, 20), "\nint third(void) {\n    push(3);");
    check(&mut editor, &[6, 11]);
    assert_eq!(editor.definition("main.c", 4, 5), ["src/queue.c 1:5"]);
    editor.change("main.c", 4, (12, 12), "\n}");
    check(&mut editor, &[4, 7, 12]);
    // Once it is saved, this is what the user wants.
    editor.change("main.c", 6, (0, 0), "/* ");
    check(&mut editor, &[4, 7, 12]);
    editor.save("main.c");
    check(&mut editor, &[4, 12]);
}

/// `Struct node 1:7 { Field next 1:27 }`, with the kinds as numbers.
fn outline_shown(list: &Value) -> Vec<String> {
    let one = |one: &Value| {
        let start = &one["selectionRange"]["start"];
        let place = format!("{}:{}", start["line"], start["character"]);
        let mut shown = format!("{} {} {place}", one["kind"], one["name"].as_str().unwrap());
        if let Some(detail) = one["detail"].as_str() {
            shown += &format!(" ({detail})");
        }
        if one["children"].is_array() {
            shown += &format!(" {{ {} }}", outline_shown(&one["children"]).join(", "));
        }
        shown
    };
    list.as_array().into_iter().flatten().map(one).collect()
}

#[test]
fn outline_of_a_file() {
    let code = "struct node { struct node *next; };\nint é(void);\n#ifdef SMP\nint run(void) { }\n#endif\n";
    let mut editor = Editor::ready(&[("a.c", code)], &["utf-16"]);
    editor.open("a.c", code);
    let ask = |editor: &mut Editor, path: &str| {
        let params = json!({ "textDocument": { "uri": editor.uri(path) } });
        let answer = editor.ask("textDocument/documentSymbol", params);
        outline_shown(&answer.response_result.unwrap())
    };
    let (function, structure, field) = (12, 23, 8);
    let node = format!("{structure} node 0:7 {{ {field} next 0:27 (struct node *) }}");
    let declared = format!("{function} é 1:4 (int (void), declaration)");
    let run = format!("{function} run 3:4 (int (void), when defined(SMP))");
    assert_eq!(ask(&mut editor, "a.c"), [&*node, &declared, &run]);
    // What is not saved, and not finished: nothing disappears.
    editor.change("a.c", 1, (0, 0), "int first;\n");
    assert_eq!(ask(&mut editor, "a.c").len(), 4);
    editor.change("a.c", 2, (0, 0), "/* ");
    let expected = [
        node,
        "13 first 1:4 (int)".into(),
        format!("{function} run 4:4 (int (void), when defined(SMP))"),
    ];
    assert_eq!(ask(&mut editor, "a.c"), expected);
    // Editors ask it by themselves: nothing is said.
    editor.open("other.c", code);
    assert!(ask(&mut editor, "other.c").is_empty());
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

#[test]
fn search_in_the_project() {
    let code = "#ifdef SMP\nvoid push(int a) { }\n#else\nvoid push(int a) { }\n#endif\n";
    let files = [FILES[0], ("push.c", code), FILES[2]];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    let ask = |editor: &mut Editor, query: &str| -> Vec<String> {
        let answer = editor.ask("workspace/symbol", json!({ "query": query }));
        let folder = editor.uri("") + "/";
        let list = answer.response_result.unwrap();
        let found = list.as_array().unwrap().iter().map(|one| {
            let path = one["location"]["uri"]
                .as_str()
                .unwrap()
                .replace(&folder, "");
            let line = &one["location"]["range"]["start"]["line"];
            let container = one["containerName"].as_str().unwrap_or_default();
            format!(
                "{} {path}:{line} {container}",
                one["name"].as_str().unwrap()
            )
        });
        found.collect()
    };
    let both = [
        "push push.c:1 #if defined(SMP)",
        "push push.c:3 #if !defined(SMP)",
    ];
    assert_eq!(ask(&mut editor, "pu"), both);
    assert_eq!(ask(&mut editor, "main"), ["main main.c:1 "]);
    assert!(ask(&mut editor, "").is_empty());
    assert!(ask(&mut editor, "nothing").is_empty());
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

#[test]
fn type_of_a_variable() {
    let files = [
        ("queue.h", "struct queue { int count; };\n"),
        (
            "main.c",
            "#include \"queue.h\"\nint size(struct queue *q) { return q->count; }\n",
        ),
    ];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("main.c", files[1].1);
    let place = editor.at("main.c", 1, 35);
    let found = editor.places("textDocument/typeDefinition", place);
    assert_eq!(found, ["queue.h 0:7"]);
}

#[test]
fn declarations() {
    let mut editor = Editor::ready(&FILES, &["utf-8"]);
    editor.open("main.c", FILES[2].1);
    let place = editor.at("main.c", 1, 18);
    assert_eq!(
        editor.places("textDocument/declaration", place),
        ["queue.h 0:5"]
    );
    let place = editor.at("main.c", 1, 5);
    assert_eq!(
        editor.places("textDocument/declaration", place),
        ["main.c 1:4"]
    );
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

#[test]
fn calls_between_functions() {
    let code = "#include \"queue.h\"\nvoid twice(void) { push(1); push(2); }\n\
                void main_loop(void (*f)(int)) { twice(); f(1); printf(\"\"); }\n\
                void (*stored)(int) = push;\n";
    let files = [FILES[0], FILES[1], ("main.c", code)];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("main.c", code);
    let prepare = |editor: &mut Editor, (line, column)| -> Vec<Value> {
        let place = editor.at("main.c", line, column);
        let answer = editor.ask("textDocument/prepareCallHierarchy", place);
        let found = answer.response_result.unwrap();
        found.as_array().cloned().unwrap_or_default()
    };
    let ask = |editor: &mut Editor, side: &str, item: &Value| -> Vec<(String, Value)> {
        let method = format!("callHierarchy/{side}Calls");
        let answer = editor.ask(&method, json!({ "item": item }));
        let found = answer.response_result.unwrap();
        let other = if side == "incoming" { "from" } else { "to" };
        let calls = found.as_array().into_iter().flatten().map(|call| {
            let ranges = call["fromRanges"].as_array().unwrap().iter();
            let places: Vec<_> = ranges.map(|range| format!("{}", range["start"])).collect();
            let shown = format!(
                "{} at {}",
                call[other]["name"].as_str().unwrap(),
                places.len()
            );
            (shown, call[other].clone())
        });
        calls.collect()
    };
    let shown = |calls: &[(String, Value)]| -> Vec<String> {
        calls.iter().map(|(shown, _)| shown.clone()).collect()
    };
    // The definition is in a file that is not open.
    let push = prepare(&mut editor, (1, 20));
    assert_eq!(push.len(), 1);
    assert_eq!(
        push[0]["selectionRange"]["start"],
        json!({ "line": 1, "character": 5 })
    );
    let callers = ask(&mut editor, "incoming", &push[0]);
    assert_eq!(shown(&callers), ["twice at 2"]);
    let stored = "push: given or stored at 1 place, so it can be called through a pointer";
    assert_eq!(editor.message(), stored);
    // The callers of the callers.
    let callers = ask(&mut editor, "incoming", &callers[0].1);
    assert_eq!(shown(&callers), ["main_loop at 1"]);
    let calls = ask(&mut editor, "outgoing", &callers[0].1);
    assert_eq!(shown(&calls), ["twice at 1"]);
    let message = editor.message();
    assert!(
        message.ends_with("1 call through a pointer, and 1 function outside the project (printf)")
    );
    assert!(ask(&mut editor, "incoming", &callers[0].1).is_empty());
    assert_eq!(
        editor.message(),
        "main_loop: nothing calls it directly in the project"
    );
    // The function is not there anymore.
    editor.change("main.c", 0, (0, 0), "\n\n");
    assert!(ask(&mut editor, "incoming", &callers[0].1).is_empty());
    assert!(editor.message().starts_with("the code has changed"));
    // Nothing is there.
    assert!(prepare(&mut editor, (0, 0)).is_empty());
}

/// It is asked while the text changes: what is not saved, and even not known by the project, counts.
#[test]
fn parameters_of_a_call() {
    let mut editor = Editor::ready(&FILES, &["utf-8"]);
    editor.open("main.c", FILES[2].1);
    editor.change("main.c", 1, (17, 28), "void (*é)(char *text, int b); é(a, ");
    let ask = |editor: &mut Editor, column| {
        let place = editor.at("main.c", 1, column);
        let answer = editor.ask("textDocument/signatureHelp", place);
        answer.response_result.unwrap()
    };
    let help = ask(&mut editor, 54);
    assert_eq!(
        help["signatures"][0]["label"],
        "void (*é)(char *text, int b)"
    );
    assert_eq!(help["activeParameter"], 1);
    // This editor doesn't say that it takes their places.
    assert_eq!(help["signatures"][0]["parameters"][1]["label"], "int b");
    editor.change("main.c", 1, (17, 54), "push(");
    let help = ask(&mut editor, 22);
    assert_eq!(help["signatures"][0]["label"], "void push(int a)");
    assert!(ask(&mut editor, 17).is_null());
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

/// The files that use a macro are read again later, but no answer is wrong without saying it.
#[test]
fn macro_that_many_files_use() {
    let header = "#define DECLARE(name) int name##_push(int a)\nDECLARE(all);\n";
    let user = "#include \"a.h\"\nint run(void) { return n7_push(1) + n7_pop(1); }\n";
    let mut files = vec![("a.h".to_owned(), header.to_owned())];
    files.push(("user.c".into(), user.into()));
    files.extend((0..250).map(|number| {
        let code = format!("#include \"a.h\"\n\nDECLARE(n{number}) {{ return a; }}\n");
        (format!("n{number}.c"), code)
    }));
    let files = files.iter();
    let files: Vec<_> = files.map(|(path, code)| (&**path, &**code)).collect();
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("user.c", user);
    editor.open("a.h", header);
    assert_eq!(editor.definition("user.c", 1, 26), ["n7.c 2:8"]);
    assert!(editor.definition("user.c", 1, 39).is_empty());
    assert_eq!(editor.message(), "n7_pop: outside the project");
    editor.change("a.h", 0, (33, 37), "pop");
    // Nothing says that `n7` gives this name now, and there are too many files: the answer says it.
    assert!(editor.definition("user.c", 1, 39).is_empty());
    let is_said = |editor: &mut Editor, count: usize| {
        let (message, count) = (editor.message(), format!("{count} files are still being"));
        assert!(message.starts_with(&count), "{message}");
    };
    is_said(&mut editor, 250);
    // Some of them are read for the first question.
    assert_eq!(editor.uses(("a.h", 0, 10), false).len(), 251);
    is_said(&mut editor, 50);
    assert_eq!(editor.definition("user.c", 1, 39), ["n7.c 2:8"]);
    assert_eq!(editor.uses(("a.h", 0, 10), false).len(), 251);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
    // Without any question, they are read once the header is saved.
    editor.change("a.h", 0, (33, 36), "push");
    editor.save("a.h");
    let start = Instant::now();
    loop {
        // Longer than the pause that the server waits for.
        thread::sleep(Duration::from_secs(1));
        if editor.definition("user.c", 1, 26) == ["n7.c 2:8"] {
            break;
        }
        assert!(start.elapsed() < MOST, "{:?}", editor.said);
    }
}

/// The build files say which header is the right one.
#[test]
fn build_that_changes() {
    let makefile = "main: main.c\n\tcc -Ione -o main main.c\n";
    let code = "#include <size.h>\nint a = SIZE;\n";
    let files = [
        ("Makefile", makefile),
        ("one/size.h", "#define SIZE 1\n"),
        ("two/size.h", "\n#define SIZE 2\n"),
        ("main.c", code),
    ];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("main.c", code);
    assert_eq!(editor.definition("main.c", 1, 9), ["one/size.h 0:8"]);
    editor.write("Makefile", &makefile.replace("-Ione", "-Itwo"));
    editor.wait_for_definition(("main.c", 1, 9), &["two/size.h 1:8"]);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

/// The editor asks after some characters. Nothing must come after `a >`, and nothing is ever said.
#[test]
fn completion_that_is_not_wanted() {
    let code = "int f(int a) {\n    return a > \n}\n// a.\n";
    let mut editor = Editor::ready(&[("a.c", code)], &["utf-8"]);
    editor.open("a.c", code);
    editor.open("new.c", "int a;\n");
    let mut ask = |path: &str, line, column, character: Option<&str>| {
        let mut params = editor.at(path, line, column);
        params["context"] = match character {
            Some(one) => json!({ "triggerKind": 2, "triggerCharacter": one }),
            None => json!({ "triggerKind": 1 }),
        };
        let result = editor.ask("textDocument/completion", params);
        let result = result.response_result.unwrap();
        result["items"].as_array().map(Vec::len)
    };
    assert_eq!(ask("a.c", 1, 14, Some(">")), None);
    assert!(ask("a.c", 1, 14, None).is_some());
    assert_eq!(ask("a.c", 3, 5, Some(".")), None);
    // A file that the project doesn't have.
    assert_eq!(ask("new.c", 0, 1, None), None);
    // What the editor gives back can be anything.
    let item =
        json!({ "label": "a", "data": { "path": "../b.c", "start": 1000, "is_typed": true } });
    let result = editor
        .ask("completionItem/resolve", item)
        .response_result
        .unwrap();
    assert_eq!(result["label"], "a");
    let result = editor.ask("completionItem/resolve", json!({ "label": "a", "data": 1 }));
    assert!(result.response_result.is_ok());
    assert!(editor.said.is_empty(), "{:?}", editor.said);
}

#[test]
fn what_is_not_sure_is_said() {
    let code = "\
#ifdef FAST
void run(void) { }
#else
void run(void) { }
#endif
#ifdef SLOW
void walk(void) { }
#endif
void f(void) { run(); }
void g(void) { walk(); }
void h(void) { printf(\"\"); }
";
    let mut editor = Editor::ready(&[("a.c", code)], &["utf-8"]);
    editor.open("a.c", code);
    // The editor shows a list.
    assert_eq!(editor.definition("a.c", 8, 15), ["a.c 1:5", "a.c 3:5"]);
    assert!(editor.said.is_empty());
    // Only one is possible.
    assert_eq!(editor.definition("a.c", 9, 15), ["a.c 6:5"]);
    assert!(editor.said.is_empty());
    assert!(editor.definition("a.c", 10, 15).is_empty());
    assert_eq!(editor.message(), "printf: outside the project");
}

#[test]
fn wrong_messages() {
    let mut editor = Editor::ready(&FILES, &["utf-8"]);
    let code = |response: Response| response.response_result.unwrap_err().code;
    assert_eq!(code(editor.ask("textDocument/unknown", json!({}))), -32601);
    assert_eq!(
        code(editor.ask("textDocument/definition", json!({}))),
        -32602
    );
    editor.tell("textDocument/didOpen", json!({ "a": 1 }));
    editor.tell("$/unknown", json!([1, 2]));
    // It was never opened.
    editor.change("main.c", 0, (0, 0), "int a;");
    let closed = editor.at("main.c", 1, 18);
    assert_eq!(code(editor.ask("textDocument/definition", closed)), -32602);
    editor.open("main.c", FILES[2].1);
    // After the end of the file.
    assert!(editor.definition("main.c", 100, 100).is_empty());
    assert_eq!(editor.definition("main.c", 1, 18), ["src/queue.c 1:5"]);
}

#[test]
fn cancelled_question() {
    let mut editor = Editor::ready(&FILES, &["utf-8"]);
    editor.open("main.c", FILES[2].1);
    for _ in 0..50 {
        let params = editor.at("main.c", 1, 18);
        let id = editor.send("textDocument/definition", params);
        editor.tell("$/cancelRequest", json!({ "id": id }));
        // One answer, whoever is the first. The next question has its own one.
        assert_eq!(editor.definition_after(&id), ["src/queue.c 1:5"]);
    }
}

/// The editor asks for the hints of the whole file at each letter, and cancels those of the letter before.
#[test]
fn cancelled_hints_take_no_time() {
    let calls = "    f(1, 2);\n".repeat(500);
    let code = format!("void f(int first, int second);\nvoid g(void)\n{{\n{calls}}}\n");
    let mut editor = Editor::ready(&[("a.c", &code)], &["utf-8"]);
    editor.open("a.c", &code);
    let params = json!({
        "textDocument": { "uri": editor.uri("a.c") },
        "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 4000, "character": 0 } },
    });
    let start = Instant::now();
    let hints = editor.ask("textDocument/inlayHint", params.clone());
    assert_eq!(
        hints.response_result.unwrap().as_array().unwrap().len(),
        1000
    );
    let one = start.elapsed();
    let start = Instant::now();
    for _ in 0..100 {
        let id = editor.send("textDocument/inlayHint", params.clone());
        editor.tell("$/cancelRequest", json!({ "id": id }));
    }
    let place = editor.at("a.c", 3, 4);
    let last = editor.send("textDocument/definition", place);
    // The cancelled ones are answered too.
    while !matches!(editor.receive(), Message::Response(one) if one.id == last) {}
    let all = start.elapsed();
    assert!(all < one * 30, "{all:?}, and {one:?} for one");
}

impl Editor {
    fn definition_after(&mut self, id: &RequestId) -> Places {
        let first = loop {
            if let Message::Response(response) = self.receive() {
                break response;
            }
        };
        assert_eq!(first.id, *id);
        if let Err(error) = first.response_result {
            assert_eq!(error.code, -32800);
        }
        self.definition("main.c", 1, 18)
    }
}

#[test]
fn files_that_are_not_in_the_project() {
    let mut editor = Editor::ready(&FILES, &["utf-8"]);
    editor.open("new.c", "int a;\nint b(void) { return a; }\n");
    assert!(editor.definition("new.c", 1, 21).is_empty());
    assert!(
        editor
            .message()
            .starts_with("new.c is not a file of the project")
    );
    for path in ["../other.c", "a/../../other.c"] {
        editor.open(path, "int a;\n");
        assert!(editor.definition(path, 0, 4).is_empty());
        assert_eq!(editor.message(), "this file is not on the disk");
    }
    let other = Editor::new(&FILES);
    let path = other.folder.join("main.c");
    let path = path.to_str().unwrap();
    editor.open(path, FILES[2].1);
    assert!(editor.definition(path, 1, 18).is_empty());
    let message = editor.message();
    assert!(message.contains("main.c is not a file of the project"));
    assert!(message.ends_with("from the system"));
}

/// Only where there is a compiler.
#[test]
fn names_of_the_system() {
    const STDIO: &str = "/usr/include/stdio.h";
    let Ok(header) = fs::read_to_string(STDIO) else {
        return;
    };
    let code = "#include <stdio.h>\nint f(void) { printf(\"\"); return isdigit(1); }\n";
    let mut editor = Editor::ready(&[("a.c", code)], &["utf-8"]);
    editor.open("a.c", code);
    let found = editor.definition("a.c", 1, 15);
    let line = found[0].strip_prefix(STDIO).unwrap().trim();
    let (line, column) = line.split_once(':').unwrap();
    let (line, column): (u32, u32) = (line.parse().unwrap(), column.parse().unwrap());
    let text = header.lines().nth(line as usize).unwrap();
    assert!(text[column as usize..].starts_with("printf"), "{text}");
    assert_eq!(editor.definition("a.c", 0, 12), [format!("{STDIO} 0:0")]);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
    // From there, the uses in the project.
    editor.open(STDIO, &header);
    assert_eq!(editor.uses((STDIO, line, column), true), ["a.c 1:14"]);
    editor.change(STDIO, 0, (0, 0), "int a;");
    assert!(editor.uses((STDIO, line, column), true).is_empty());
    let message = "the changes in a header of the system are not followed";
    assert_eq!(editor.message(), message);
    // A header that nothing needed before.
    assert!(editor.definition("a.c", 1, 35).is_empty());
    assert_eq!(editor.message(), "isdigit: outside the project");
    editor.change("a.c", 0, (0, 0), "#include <ctype.h>\n");
    let found = editor.definition("a.c", 2, 35);
    assert!(found[0].starts_with("/usr/include/ctype.h"), "{found:?}");
}

#[test]
fn change_that_needs_the_whole_project() {
    let mut files = FILES.to_vec();
    files.push(("part.c", "static int part(void) { return 1; }\n"));
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("main.c", FILES[2].1);
    // A `.c` file becomes a header.
    let new = "#include \"part.c\"\nint b(void) { return part(); }\n";
    editor.change("main.c", 0, (0, 0), new);
    assert!(editor.definition("main.c", 1, 21).is_empty());
    assert!(editor.message().contains("is read again"));
    editor.wait_for_the_project();
    // With the text that is not saved.
    assert_eq!(editor.definition("main.c", 1, 21), ["part.c 0:11"]);
    assert_eq!(editor.definition("main.c", 3, 18), ["src/queue.c 1:5"]);
}

#[test]
fn files_that_git_brings() {
    let mut editor = Editor::ready_in_git(&FILES);
    let code = "#include \"queue.h\"\nint more(void);\nint a(void) { push(1); return more(); }\n";
    editor.git(&["checkout", "--quiet", "-b", "other"]);
    editor.write("more.c", "int more(void) { return 2; }\n");
    editor.write("main.c", code);
    fs::rename(
        editor.folder.join("src/queue.c"),
        editor.folder.join("queue.c"),
    )
    .unwrap();
    editor.write("queue.c", "#include \"queue.h\"\n\nvoid push(int a) { }\n");
    editor.open("main.c", code);
    editor.git(&["add", "--all"]);
    editor.git(&["commit", "--quiet", "--message", "second"]);
    editor.wait_for_definition(("main.c", 2, 31), &["more.c 0:4"]);
    assert_eq!(editor.definition("main.c", 2, 14), ["queue.c 2:5"]);
    // Back to the first version, with this text still in the editor.
    editor.git(&["checkout", "--quiet", "-"]);
    editor.wait_for_definition(("main.c", 2, 14), &["src/queue.c 1:5"]);
    assert_eq!(editor.definition("main.c", 2, 31), ["main.c 1:4"]);
    // Then the editor reads it again.
    editor.close("main.c");
    editor.open("main.c", FILES[2].1);
    assert_eq!(editor.definition("main.c", 1, 18), ["src/queue.c 1:5"]);
    let uses = editor.uses(("main.c", 1, 18), true);
    assert_eq!(uses, ["main.c 1:17", "queue.h 0:5", "src/queue.c 1:5"]);
}

#[test]
fn file_that_is_not_in_git_yet() {
    let mut files = FILES.to_vec();
    files.push((".gitignore", "made.c\n"));
    let mut editor = Editor::ready_in_git(&files);
    editor.open("main.c", FILES[2].1);
    let code = "#include \"queue.h\"\nint a(void) { push(1); return 0; }\n";
    editor.open("new.c", code);
    assert!(editor.definition("new.c", 1, 14).is_empty());
    assert!(editor.message().contains("it has to be saved"));
    editor.write("new.c", code);
    editor.save("new.c");
    editor.wait_for_definition(("new.c", 1, 14), &["src/queue.c 1:5"]);
    let uses = editor.uses(("main.c", 1, 18), false);
    assert_eq!(uses, ["main.c 1:17", "new.c 1:14"]);
    // The changes of the build are not the ones of the user.
    editor.said.clear();
    editor.write("made.c", code);
    editor.open("made.c", code);
    editor.save("made.c");
    assert!(editor.definition("made.c", 1, 14).is_empty());
    assert!(editor.message().contains("not ignored by git"));
    // Nothing changes when git knows it.
    editor.git(&["add", "new.c"]);
    thread::sleep(Duration::from_secs(2));
    let uses = editor.uses(("main.c", 1, 18), false);
    assert_eq!(uses, ["main.c 1:17", "new.c 1:14"]);
    editor.remove("new.c");
    editor.close("new.c");
    let start = Instant::now();
    while editor.uses(("main.c", 1, 18), false) != ["main.c 1:17"] {
        assert!(start.elapsed() < MOST);
        thread::sleep(Duration::from_millis(50));
    }
}

/// Without git, nothing says that another program has changed a file: an answer sees it when it reads the file.
#[test]
fn file_changed_by_another_program() {
    let mut editor = Editor::ready(&FILES, &["utf-8"]);
    editor.open("main.c", FILES[2].1);
    assert_eq!(editor.definition("main.c", 1, 18), ["src/queue.c 1:5"]);
    let code = "#include \"../queue.h\"\n\n\nvoid push(int a) { }\n";
    editor.write("src/queue.c", code);
    assert_eq!(editor.definition("main.c", 1, 18), ["src/queue.c 3:5"]);
    let code = "#include \"../queue.h\"\nvoid run(void) { push(2); }\nvoid push(int a) { }\n";
    editor.write("src/queue.c", code);
    let uses = editor.uses(("main.c", 1, 18), false);
    assert_eq!(uses, ["main.c 1:17", "src/queue.c 1:17"]);
    editor.write("queue.h", "\n\nvoid push(int a);\n");
    editor.write("src/queue.c", "int other;\n");
    assert_eq!(editor.definition("main.c", 1, 18), ["queue.h 2:5"]);
    assert!(editor.said.is_empty(), "{:?}", editor.said);
    editor.remove("queue.h");
    editor.wait_for_definition(("main.c", 1, 18), &[]);
}

#[test]
fn no_folder() {
    let mut editor = Editor::new(&FILES);
    editor.start(Value::Null, &["utf-8"]);
    assert!(editor.message().contains("which folder is the project"));
    editor.open("main.c", FILES[2].1);
    assert!(editor.definition("main.c", 1, 18).is_empty());
}

#[test]
fn questions_during_a_long_one() {
    // Long enough for the other answers to come first.
    let call = "    push(1, 2);\n".repeat(300);
    let files: Vec<(String, String)> = (0..60)
        .map(|number| {
            let text = format!("#include \"queue.h\"\nvoid user{number}(void)\n{{\n{call}}}\n");
            (format!("user{number}.c"), text)
        })
        .collect();
    let mut all = vec![
        ("queue.h", "/* Adds one. */\nvoid push(int a, int b);\n"),
        (
            "queue.c",
            "#include \"queue.h\"\nvoid push(int a, int b) { }\nvoid other(void) { push(1, 2); }\n",
        ),
    ];
    all.extend(files.iter().map(|(path, text)| (&**path, &**text)));
    let mut editor = Editor::ready(&all, &["utf-8"]);
    editor.open("queue.c", all[1].1);
    let mut place = editor.at("queue.c", 1, 6);
    place["context"] = json!({ "includeDeclaration": false });
    let alone = editor.ask("textDocument/references", place.clone());
    let alone = alone.response_result.unwrap();
    assert_eq!(alone.as_array().unwrap().len(), 60 * 300 + 1);

    let long = editor.send("textDocument/references", place);
    let params = editor.at("queue.c", 2, 21);
    let shown = editor.send("textDocument/hover", params);
    // The text changes in the meantime.
    editor.change("queue.c", 2, (19, 19), "pu; ");
    let params = editor.at("queue.c", 2, 21);
    let proposed = editor.send("textDocument/completion", params);
    let mut answers = Vec::new();
    while answers.len() < 3 {
        if let Message::Response(response) = editor.receive() {
            answers.push((response.id, response.response_result.unwrap()));
        }
    }
    let order: Vec<RequestId> = answers.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(order, [shown, proposed, long]);
    let text = answers[0].1["contents"]["value"].as_str().unwrap();
    assert!(text.contains("Adds one."), "{text}");
    assert_eq!(answers[1].1["items"][0]["filterText"], "push");
    assert_eq!(answers[2].1, alone);
}

#[test]
fn types_in_the_editor() {
    let text =
        "int f(char *a, unsigned b)\n{\n    auto c = a;\n    int d = c;\n    return d < b;\n}\n";
    let mut editor = Editor::ready(&[("a.c", text)], &["utf-8"]);
    editor.open("a.c", text);
    let params = json!({
        "textDocument": { "uri": editor.uri("a.c") },
        "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 9, "character": 0 } },
    });
    let hints = editor.ask("textDocument/inlayHint", params);
    let hints = hints.response_result.unwrap();
    assert_eq!(hints.as_array().unwrap().len(), 1);
    assert_eq!(hints[0]["label"], ": char *");
    assert_eq!(hints[0]["position"], json!({ "line": 2, "character": 10 }));
    let expected = ["3: this is a `char *`, and `d` is an `int`"];
    let start = Instant::now();
    // The comparison is only shown when the project asks for it.
    while editor
        .wrong
        .get("a.c")
        .is_none_or(|found| found != &expected)
    {
        assert!(start.elapsed() < MOST, "{:?}", editor.wrong);
        thread::sleep(Duration::from_millis(400));
        editor.ask("workspace/symbol", json!({ "query": "f" }));
    }
}

#[test]
fn settings_of_the_project() {
    let text = "int f(int a)\n{\n    int b;\n    if (a)\n        return 1;\n}\n";
    let files = [("a.c", text), ("vendor/b.c", text)];
    let editor = Editor::new(&files);
    editor.write(
        "letoscope.toml",
        "[[folder]]\npath = \"vendor\"\nwarnings = false\n",
    );
    let mut editor = editor.ready_with(&["utf-8"]);
    editor.open("a.c", text);
    editor.open("vendor/b.c", text);
    let wait = |editor: &mut Editor, path: &str, expected: &[&str]| {
        let start = Instant::now();
        while editor.wrong.get(path).is_none_or(|found| found != expected) {
            assert!(start.elapsed() < MOST, "{:?}", editor.wrong);
            // As above.
            thread::sleep(Duration::from_millis(400));
            editor.ask("workspace/symbol", json!({ "query": "f" }));
        }
    };
    let (unused, missing) = (
        "2: nothing uses `b`",
        "5: the end is reached without a `return`",
    );
    wait(&mut editor, "a.c", &[unused, missing]);
    wait(&mut editor, "vendor/b.c", &[]);
    // The file is followed.
    editor.write("letoscope.toml", "[warnings]\nunused = false\n");
    wait(&mut editor, "a.c", &[missing]);
    // A comment is for one line.
    editor.change("a.c", 5, (1, 1), " // letoscope: ignore missing-return");
    wait(&mut editor, "a.c", &[]);
    editor.write("letoscope.toml", "[warnings]\nunusde = false\n");
    let message = editor.message();
    assert!(
        message.starts_with("letoscope.toml, line 2: there is no warning `unusde`"),
        "{message}"
    );
}
