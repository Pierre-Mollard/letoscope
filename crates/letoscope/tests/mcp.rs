//! The tools of a coding agent, with the real program.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Agent {
    program: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    folder: PathBuf,
    last: i32,
}

impl Agent {
    fn start(name: &str, files: &[(&str, &str)]) -> Self {
        let folder =
            std::env::temp_dir().join(format!("letoscope-mcp-{name}-{}", std::process::id()));
        for (path, text) in files {
            let path = folder.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fs::create_dir_all(folder.join(".git")).unwrap();
        fs::create_dir_all(folder.join("deep/er")).unwrap();
        // The root has a `.git`.
        let mut program = Command::new(env!("CARGO_BIN_EXE_letoscope"))
            .args(["mcp", "--alone"])
            .current_dir(folder.join("deep/er"))
            .env("XDG_CACHE_HOME", folder.join(".cache"))
            .env_remove("CLAUDE_PROJECT_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: program.stdin.take().unwrap(),
            output: BufReader::new(program.stdout.take().unwrap()),
            program,
            folder,
            last: 0,
        }
    }

    fn send(&mut self, message: &str) -> Value {
        writeln!(self.input, "{message}").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.last += 1;
        let message =
            json!({ "jsonrpc": "2.0", "id": self.last, "method": method, "params": params });
        let answer = self.send(&message.to_string());
        assert_eq!(answer["id"], self.last);
        answer
    }

    /// The text of a tool, and whether it is an error.
    fn call(&mut self, name: &str, arguments: Value) -> (String, bool) {
        let answer = self.ask(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        let result = &answer["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        (text.to_owned(), result["isError"].as_bool().unwrap())
    }

    fn leave(mut self) {
        drop(self.input);
        assert!(self.program.wait().unwrap().success());
        fs::remove_dir_all(&self.folder).unwrap();
    }
}

#[test]
fn tools() {
    let files = [
        (
            "queue.h",
            "struct ops { void (*run)(int a); };\n#define LIMIT (1 + 2)\nvoid push(int a);\n",
        ),
        (
            "queue.c",
            "#include \"queue.h\"\n#ifdef FAST\nvoid push(int a) { }\n#else\nvoid push(int a) { printf(LIMIT); }\n#endif\n",
        ),
        (
            "src/main.c",
            "#include \"../queue.h\"\nstruct ops ops = { push };\nstatic void start(struct ops *a) { a->run(1); }\nstatic void go(void) {\n    push(2);\n#ifdef FAST\n    push(LIMIT);\n#endif\n}\nint main(void) { go(); start(&ops); }\n",
        ),
    ];
    let mut agent = Agent::start("tools", &files);
    let first = agent.ask(
        "initialize",
        json!({ "protocolVersion": "2025-03-26", "capabilities": {} }),
    );
    assert_eq!(first["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(first["result"]["capabilities"], json!({ "tools": {} }));
    writeln!(
        agent.input,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )
    .unwrap();
    let tools = agent.ask("tools/list", json!({}));
    let tools = tools["result"]["tools"].as_array().unwrap().iter();
    let names: Vec<_> = tools.map(|tool| tool["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "find_name",
            "call_tree",
            "paths_to",
            "read_code",
            "file_links",
            "change_impact"
        ]
    );
    let (found, is_error) = agent.call("find_name", json!({ "name": "push" }));
    let expected = "\
function, queue.c:3, when `defined(FAST)`
    void push(int a)
function, queue.c:5, when `!defined(FAST)`
    void push(int a)
declaration of the function, queue.h:3
    void push(int a);

3 uses in 1 file: `src` 3

it can also be called through a pointer: `ops.run`";
    assert_eq!((&*found, is_error), (expected, false), "{found}");
    let (found, _) = agent.call(
        "call_tree",
        json!({ "name": "push()", "path": "queue.c", "depth": 2 }),
    );
    let expected = "\
what calls `push`, queue.c:3, when `defined(FAST)`; `push`, queue.c:5, when `!defined(FAST)`:
- `go`, src/main.c:5: push(2); (and 1 call more in it)
  - `main`, src/main.c:10: int main(void) { go(); start(&ops); }
it can also be called through a pointer: `ops.run`
- `start`, src/main.c:3, through `ops.run`: static void start(struct ops *a) { a->run(1); }
";
    assert!(found.starts_with(expected), "{found}");
    let (found, _) = agent.call(
        "call_tree",
        json!({ "name": "main", "direction": "callees" }),
    );
    assert!(
        found.contains("- `go`, src/main.c:4, called at line 10\n"),
        "{found}"
    );
    let (found, _) = agent.call("paths_to", json!({ "name": "push" }));
    let expected = "\
How the program arrives at `push`

From `main`, in 2 calls:
- `main`, src/main.c:10: int main(void) { go(); start(&ops); }
- `go`, src/main.c:5: push(2);

From `main`, in 2 calls, 1 of them possible:
- `main`, src/main.c:10: int main(void) { go(); start(&ops); }
- `start`, src/main.c:3: static void start(struct ops *a) { a->run(1); } (possible, through `ops.run`)
";
    assert_eq!(found, expected, "{found}");
    let (found, _) = agent.call("read_code", json!({ "name": "go" }));
    assert!(
        found.starts_with("src/main.c, lines 4 to 9\n```c\nstatic void go(void) {\n    push(2);\n"),
        "{found}"
    );
    assert!(
        found.contains("- macro, queue.h:2: #define LIMIT (1 + 2)\n"),
        "{found}"
    );
    let (found, _) = agent.call("file_links", json!({ "path": "queue.c" }));
    assert!(
        found.contains("queue.c is used by 1 file:\n- src/main.c, 1 name: `push`\n"),
        "{found}"
    );
    let (found, _) = agent.call("change_impact", json!({ "name": "struct ops" }));
    assert!(found.starts_with("struct `ops`, queue.h:1\n"), "{found}");
    let (found, _) = agent.call("change_impact", json!({ "name": "run", "path": "queue.h" }));
    let expected = "field of `struct ops`, queue.h:1\n1 use in 1 file:\n- src/main.c 1\n";
    assert_eq!(found, expected);
    // A field, and only one folder.
    let (found, _) = agent.call("find_name", json!({ "name": "run" }));
    let expected = "field of `struct ops`, queue.h:1: struct ops { void (*run)(int a); };\n    it can have 1 function: `push`\n";
    assert_eq!(found, expected, "{found}");
    let (found, _) = agent.call("call_tree", json!({ "name": "push", "folder": "src/" }));
    assert!(
        found.contains("1 of 1 function are in src:\n- `go`"),
        "{found}"
    );
    let (found, _) = agent.call("call_tree", json!({ "name": "push", "folder": "sr" }));
    assert!(found.contains("0 of 1 function are in sr:\n"), "{found}");
    // It says what to ask instead.
    let (said, is_error) = agent.call("find_name", json!({ "name": "pusj" }));
    assert!(
        is_error && said.starts_with("nothing is named `pusj`"),
        "{said}"
    );
    let (said, is_error) = agent.call("read_code", json!({}));
    assert_eq!((&*said, is_error), ("the argument name is needed", true));
    let (said, is_error) = agent.call("change_impact", json!({}));
    assert_eq!((&*said, is_error), ("the argument name is needed", true));
    // What isn't right doesn't stop it.
    assert_eq!(agent.send("{")["error"]["code"], -32700);
    assert_eq!(
        agent.ask("resources/list", json!({}))["error"]["code"],
        -32601
    );
    assert_eq!(
        agent.ask("tools/call", json!({ "name": "other" }))["error"]["code"],
        -32602
    );
    // A change of a file is seen at once.
    fs::write(
        agent.folder.join("src/main.c"),
        "void push(int a);\nint main(void) { push(1); }\n",
    )
    .unwrap();
    let (found, _) = agent.call("call_tree", json!({ "name": "push" }));
    assert!(found.contains("- `main`, src/main.c:2"), "{found}");
    fs::remove_file(agent.folder.join("src/main.c")).unwrap();
    let (found, _) = agent.call("call_tree", json!({ "name": "push" }));
    assert!(found.contains("no call is found"), "{found}");
    agent.leave();
}
