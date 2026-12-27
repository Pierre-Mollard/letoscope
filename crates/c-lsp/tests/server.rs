//! The server, with a small editor in front of it, on projects that are written on the disk.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
        }
    }

    /// Starts a server, and waits until the project is read.
    fn ready(files: &[(&str, &str)], encodings: &[&str]) -> Self {
        let mut editor = Self::new(files);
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
        let mut general = json!({});
        if !encodings.is_empty() {
            general["positionEncodings"] = json!(encodings);
        }
        let params = json!({
            "processId": null,
            "rootUri": null,
            "workspaceFolders": folders,
            "capabilities": { "general": general, "window": { "workDoneProgress": true } },
        });
        let result = self.ask("initialize", params).response_result.unwrap();
        self.tell("initialized", json!({}));
        result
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
                    let answer = Response::new_ok(request.id, Value::Null);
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
fn no_folder() {
    let mut editor = Editor::new(&FILES);
    editor.start(Value::Null, &["utf-8"]);
    assert!(editor.message().contains("which folder is the project"));
    editor.open("main.c", FILES[2].1);
    assert!(editor.definition("main.c", 1, 18).is_empty());
}
