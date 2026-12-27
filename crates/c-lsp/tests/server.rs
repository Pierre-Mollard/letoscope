//! The server, with a small editor in front of it, on projects that are written on the disk.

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
    picks: Option<usize>,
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
        let name = format!("c-lsp-{}-{number} é", std::process::id());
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
            server: Some(thread::spawn(|| c_lsp::serve(other))),
            next: 0,
            said: Vec::new(),
            offered: Vec::new(),
            picks: None,
        }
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
        self.start_with(folders, encodings, Value::Null)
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
    assert!(editor.uses(("main.c", 0, 0), true).is_empty());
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
    let expected = "```c\nvoid push(int a)\n```\n\n```text\nAdds a number.\n```\n\n`src/queue.c:2`";
    let contents = json!({ "kind": "markdown", "value": expected });
    let place = |column| json!({ "line": 1, "character": column });
    let range = json!({ "start": place(17), "end": place(21) });
    assert_eq!(result, json!({ "contents": contents, "range": range }));
    // Nothing there.
    let at = editor.at("main.c", 1, 24);
    let result = editor.ask("textDocument/hover", at).response_result;
    assert_eq!(result.unwrap(), Value::Null);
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

/// It never sees the messages: it waits for the project, and an answer that is missing says why.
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
    assert!(ask(&mut editor, (0, 9)).is_empty());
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

/// An application, with a small ESP-IDF somewhere else. The last build says where it is.
#[test]
fn names_of_a_framework() {
    let idf = [
        ("tools/cmake/project.cmake", ""),
        ("tools/cmake/idf.cmake", ""),
        ("Kconfig", ""),
        (
            "components/driver/CMakeLists.txt",
            "idf_component_register(INCLUDE_DIRS include)",
        ),
        (
            "components/driver/include/driver/gpio.h",
            "/* Turns a pin on. */\nint gpio_set_level(int pin, int level);\n",
        ),
        (
            "examples/a/main.c",
            "#include \"driver/gpio.h\"\nvoid f(void) { gpio_set_level(1, 1); }\n",
        ),
    ];
    // The files of a project are in a folder of their own.
    let other = Editor::new(&idf);
    let place = other.folder.to_str().unwrap();
    let about = format!("{{ \"version\": \"1.4\", \"idf_path\": \"{place}\" }}");
    let list = "include($ENV{IDF_PATH}/tools/cmake/project.cmake)\nproject(app)\n";
    let code = "/* Mine. */\n\nvoid app_main(void) {\n    gpio_set\n}\n";
    let files = [
        ("CMakeLists.txt", list),
        ("main/CMakeLists.txt", "idf_component_register(SRCS main.c)"),
        ("main/main.c", code),
        ("build/project_description.json", &about),
    ];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("main/main.c", code);
    let list = editor.complete("main/main.c", 3, 12);
    assert_eq!(labels(&list), ["gpio_set_level"]);
    let edit = &list[0]["additionalTextEdits"][0]["newText"];
    assert_eq!(edit, "\n#include \"driver/gpio.h\"\n");
    let accepted = "#include \"driver/gpio.h\"\nvoid app_main(void) { gpio_set_level(1, 1); }\n";
    editor.open("main/main.c", accepted);
    let found = editor.definition("main/main.c", 1, 25);
    assert_eq!(found.len(), 1);
    let end = "/components/driver/include/driver/gpio.h 1:4";
    assert!(found[0].ends_with(end), "{found:?}");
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
    let node = format!("{structure} node 0:7 {{ {field} next 0:27 }}");
    let declared = format!("{function} é 1:4 (declaration)");
    let run = format!("{function} run 3:4 (when defined(SMP))");
    assert_eq!(ask(&mut editor, "a.c"), [&*node, &declared, &run]);
    // What is not saved, and not finished: nothing disappears.
    editor.change("a.c", 1, (0, 0), "int first;\n");
    assert_eq!(ask(&mut editor, "a.c").len(), 4);
    editor.change("a.c", 2, (0, 0), "/* ");
    let expected = [
        node,
        "13 first 1:4".into(),
        format!("{function} run 4:4 (when defined(SMP))"),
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
    // Not a function.
    assert!(prepare(&mut editor, (5, 8)).is_empty());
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
    thread::sleep(Duration::from_secs(1));
    assert_eq!(editor.definition("user.c", 1, 26), ["n7.c 2:8"]);
}

/// The build files say which header is the right one, and `idf.py menuconfig` changes the chip.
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

    let list = "idf_build_get_property(target IDF_TARGET)\n\
                idf_component_register(INCLUDE_DIRS ${target}/include)\n";
    let idf = [
        ("tools/cmake/project.cmake", ""),
        ("Kconfig", ""),
        ("components/soc/CMakeLists.txt", list),
        ("components/soc/esp32/include/soc/reg.h", "#define REG 1\n"),
        (
            "components/soc/esp32s3/include/soc/reg.h",
            "#define REG 2\n",
        ),
    ];
    let other = Editor::new(&idf);
    let folder = other.folder.to_str().unwrap();
    let about = format!("{{ \"idf_path\": \"{folder}\" }}");
    let list = "include($ENV{IDF_PATH}/tools/cmake/project.cmake)\nproject(app)\n";
    let code = "#include \"soc/reg.h\"\nint a = REG;\n";
    let files = [
        ("CMakeLists.txt", list),
        ("main/CMakeLists.txt", "idf_component_register(SRCS main.c)"),
        ("main/main.c", code),
        ("build/project_description.json", &about),
    ];
    let mut editor = Editor::ready(&files, &["utf-8"]);
    editor.open("main/main.c", code);
    let shown = other.uri("components/soc").replace("file://", "");
    let place = |chip: &str| format!("{shown}/{chip}/include/soc/reg.h 0:8");
    assert_eq!(editor.definition("main/main.c", 1, 8), [place("esp32")]);
    editor.write("sdkconfig", "CONFIG_IDF_TARGET=\"esp32s3\"\n");
    editor.wait_for_definition(("main/main.c", 1, 8), &[&place("esp32s3")]);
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
