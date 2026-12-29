//! The tools of a coding agent, with MCP: one message of JSON for each line. This program only passes the questions to the server of the
//! project, that the editors also use.

use std::collections::HashMap;
use std::env;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use lsp_server::{Connection, Message, Notification, Request, RequestId};
use serde_json::{Value, json};

use crate::{own, uri};

/// The versions of the protocol that are the same for what is used here. The last one is the best.
const VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

const NO_CRASH: &str = "no thread stops here";

const ABOUT: &str = "letoscope knows the C code of this project: every definition, use and call, on all the #if sides at once, without a build. \
Prefer it to grep for C names: it follows macros, #define aliases and function pointers, says under which condition each place is compiled, \
and says what it can't know. The files must be saved, and it sees the changes at once.";

/// A tool: its name for the agent, the one for the server, what it does, and its arguments.
struct Tool {
    name: &'static str,
    own: &'static str,
    about: &'static str,
    arguments: &'static [&'static str],
    required: &'static [&'static str],
}

const TOOLS: [Tool; 6] = [
    Tool {
        name: "find_name",
        own: "find",
        about: "Where a C name is defined and declared (function, macro, type, enum value, global variable, field, or a CONFIG_ option), with its \
signature or its whole #define, the condition of each definition, and how many times it is used in which folders. For a field, the functions that a call through it can reach. When nothing has this \
name, gives the close ones.",
        arguments: &["name", "path"],
        required: &["name"],
    },
    Tool {
        name: "call_tree",
        own: "call_tree",
        about: "Who calls a C function or macro (direction callers, the default), or what it calls (callees), up to a depth of 5. Each \
call has its line of code and its #if condition. For the callers, also the calls through function pointers that can reach it, such as \
file_operations.read.",
        arguments: &["name", "path", "direction", "depth", "folder"],
        required: &["name"],
    },
    Tool {
        name: "paths_to",
        own: "paths",
        about: "How the program arrives at a C function: the shortest chains of calls from main, a system call, an interrupt or a callback \
down to it, each through another caller, with the line of each call. Goes through function pointers, and says which calls are only possible. \
Instead of asking call_tree again and again.",
        arguments: &["name", "path"],
        required: &["name"],
    },
    Tool {
        name: "read_code",
        own: "read",
        about: "The whole code of a C function, type or macro from its name, for each of its definitions, with what it needs: the place and \
the signature of each function, macro, type and variable that it uses. Instead of searching the file, then reading it.",
        arguments: &["name", "path"],
        required: &["name"],
    },
    Tool {
        name: "file_links",
        own: "file_links",
        about: "What a C file really uses in the other files, and which files use it, with the names, whatever the #include lines say.",
        arguments: &["path"],
        required: &["path"],
    },
    Tool {
        name: "change_impact",
        own: "impact",
        about: "With a name: what a change of it can break. Its uses by folder and by #if condition, the calls through pointers, and its \
other definitions. For a field, with the path of its structure: the files that use it. Without a name: everything that changed in the C code since the last commit of git, what uses it, and what is not \
used any more.",
        arguments: &["name", "path"],
        required: &[],
    },
];

fn about_argument(name: &str) -> Value {
    match name {
        "name" => {
            json!({ "type": "string", "description": "The exact C name, such as mutex_lock or CONFIG_SMP" })
        }
        "path" => {
            json!({ "type": "string", "description": "A file from the root of the project, or the end of its path. Optional with a name: to choose between several definitions" })
        }
        "folder" => {
            json!({ "type": "string", "description": "Only the callers of this folder, such as drivers/char: a long list is cut without it" })
        }
        "direction" => json!({ "type": "string", "enum": ["callers", "callees"] }),
        _ => {
            json!({ "type": "integer", "minimum": 1, "maximum": 5, "description": "How many levels. 1 by default" })
        }
    }
}

fn tools() -> Value {
    let tools = TOOLS.iter().map(|tool| {
        let arguments = tool
            .arguments
            .iter()
            .map(|name| ((*name).to_owned(), about_argument(name)));
        json!({
            "name": tool.name,
            "description": tool.about,
            "inputSchema": {
                "type": "object",
                "properties": arguments.collect::<serde_json::Map<_, _>>(),
                "required": tool.required,
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        })
    });
    json!({ "tools": tools.collect::<Vec<_>>() })
}

/// The root of the project around a folder. A submodule only has a file `.git`: it is read with the project around it.
fn project_around(folder: &Path) -> PathBuf {
    let find =
        |is_right: fn(&Path) -> bool| folder.ancestors().find(|one| is_right(&one.join(".git")));
    let found = find(Path::is_dir).or_else(|| find(Path::exists));
    found.unwrap_or(folder).to_owned()
}

/// Writes the answers, from any thread.
#[derive(Clone)]
struct Agent(Arc<Mutex<Box<dyn Write + Send>>>);

impl Agent {
    fn send(&self, message: &Value) {
        let mut output = self.0.lock().expect(NO_CRASH);
        // When the agent is gone, the input ends too.
        let _ = writeln!(output, "{message}").and_then(|()| output.flush());
    }

    fn answer(&self, id: &Value, result: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn fail(&self, id: &Value, code: i32, message: &str) {
        self.send(
            &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        );
    }

    /// The agent reads why a tool has no answer.
    fn tell(&self, id: &Value, text: &str, is_error: bool) {
        let content = json!([{ "type": "text", "text": text }]);
        self.answer(id, json!({ "content": content, "isError": is_error }));
    }
}

/// The questions that wait for the server: the number of each one for the agent.
type Waiting = Arc<Mutex<HashMap<RequestId, Value>>>;

/// Talks with an agent until it leaves. `connect` gives the server of a project.
pub fn talk(
    input: impl BufRead,
    output: impl Write + Send + 'static,
    connect: impl FnOnce(&Path) -> Connection,
) -> Result<(), String> {
    let agent = Agent(Arc::new(Mutex::new(Box::new(output))));
    let folder = env::var_os("CLAUDE_PROJECT_DIR").map(PathBuf::from);
    let folder = folder
        .map_or_else(env::current_dir, Ok)
        .map_err(|error| error.to_string())?;
    let folder = project_around(&folder);
    // The project starts to be read before the first question.
    let server = connect(&folder);
    let first = json!({
        "processId": null,
        "rootUri": uri::from_path(&folder),
        "capabilities": {},
        "initializationOptions": { "agent": true },
    });
    let send = |message: Message| {
        server
            .sender
            .send(message)
            .map_err(|_| "the server has stopped".to_owned())
    };
    send(Request::new(0.into(), "initialize".into(), first).into())?;
    send(Notification::new("initialized".into(), json!({})).into())?;
    let waiting = Waiting::default();
    let (answers, asked, to) = (server.receiver.clone(), waiting.clone(), agent.clone());
    thread::spawn(move || {
        for message in answers {
            let Message::Response(answer) = message else {
                continue;
            };
            let Some(id) = asked.lock().expect(NO_CRASH).remove(&answer.id) else {
                continue;
            };
            match answer.response_result {
                Ok(Value::String(text)) => to.tell(&id, &text, false),
                Ok(other) => to.tell(&id, &other.to_string(), false),
                Err(error) => to.tell(&id, &error.message, true),
            }
        }
        // The server is gone: nobody waits forever.
        for (_, id) in asked.lock().expect(NO_CRASH).drain() {
            to.tell(&id, "the server of letoscope has stopped", true);
        }
    });
    let mut last = 0;
    for line in input.lines() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            agent.fail(&Value::Null, -32700, "this is not JSON");
            continue;
        };
        let method = message["method"].as_str().unwrap_or_default();
        let (id, params) = (&message["id"], &message["params"]);
        if id.is_null() {
            if method == "notifications/cancelled" {
                let asked = waiting.lock().expect(NO_CRASH);
                let own = asked.iter().find(|(_, one)| **one == params["requestId"]);
                if let Some((own, _)) = own {
                    let params = json!({ "id": own });
                    send(Notification::new("$/cancelRequest".into(), params).into())?;
                }
            }
            continue;
        }
        match method {
            "initialize" => {
                let wanted = params["protocolVersion"].as_str().unwrap_or_default();
                let version = VERSIONS.iter().find(|one| **one == wanted);
                let version = version.unwrap_or(&VERSIONS[VERSIONS.len() - 1]);
                agent.answer(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "letoscope", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": ABOUT,
                    }),
                );
            }
            "ping" => agent.answer(id, json!({})),
            "tools/list" => agent.answer(id, tools()),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                let Some(tool) = TOOLS.iter().find(|tool| tool.name == name) else {
                    agent.fail(id, -32602, &format!("{name} is not a tool"));
                    continue;
                };
                let mut call = params["arguments"].as_object().cloned().unwrap_or_default();
                let missing = tool.required.iter().find(|one| !call.contains_key(**one));
                if let Some(missing) = missing {
                    agent.tell(id, &format!("the argument {missing} is needed"), true);
                    continue;
                }
                call.insert("tool".into(), tool.own.into());
                last += 1;
                let own = RequestId::from(last);
                waiting
                    .lock()
                    .expect(NO_CRASH)
                    .insert(own.clone(), id.clone());
                let request = Request::new(own.clone(), own::TOOL.into(), Value::Object(call));
                if send(request.into()).is_err() {
                    waiting.lock().expect(NO_CRASH).remove(&own);
                    agent.tell(id, "the server of letoscope has stopped", true);
                }
            }
            _ => agent.fail(id, -32601, &format!("{method} is not known")),
        }
    }
    // The server knows that nobody is there any more.
    send(Request::new((last + 1).into(), "shutdown".into(), Value::Null).into())?;
    send(Notification::new("exit".into(), Value::Null).into())?;
    Ok(())
}

/// The server is in this program.
fn alone() -> Connection {
    let (inside, server) = Connection::memory();
    thread::spawn(move || crate::serve(server));
    inside
}

/// Talks with an agent with stdin and stdout. Without `stay`, the server is only for it.
pub fn mcp(stay: Option<Duration>) -> Result<(), String> {
    talk(io::stdin().lock(), io::stdout(), |folder| {
        #[cfg(unix)]
        if let Some(stay) = stay {
            match crate::share::join(folder, stay) {
                Ok(server) => return server,
                Err(error) => eprintln!("letoscope: this agent has its own server: {error}"),
            }
        }
        let _ = (folder, stay);
        alone()
    })
}
