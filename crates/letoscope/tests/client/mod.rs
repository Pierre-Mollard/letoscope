//! A small editor in front of a real server, that is another program: ours or clangd.

// Each program uses only a part of it.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::fs;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use lsp_server::{Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

/// Nothing takes as long: a huge project is read in less than a minute.
const MOST: Duration = Duration::from_secs(300);

pub struct Client {
    pub folder: PathBuf,
    raw: Raw,
    next: i32,
    /// What was shown to the user since the last question.
    pub said: Vec<String>,
}

/// Only the messages.
pub struct Raw {
    process: Child,
    input: BufWriter<ChildStdin>,
    messages: Receiver<Message>,
    /// How many times a long work has ended, and how many of them were waited for.
    ended: usize,
    waited: usize,
    /// What came while something else was waited for.
    kept: VecDeque<Message>,
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Raw {
    /// Its input and its output have to be pipes.
    pub fn new(mut process: Child) -> Self {
        let input = BufWriter::new(process.stdin.take().expect("it is a pipe"));
        let output = process.stdout.take().expect("it is a pipe");
        let (sender, messages) = mpsc::channel();
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            while let Ok(Some(message)) = Message::read(&mut output) {
                if sender.send(message).is_err() {
                    return;
                }
            }
        });
        Self {
            process,
            input,
            messages,
            ended: 0,
            waited: 0,
            kept: VecDeque::new(),
        }
    }

    pub fn send(&mut self, message: Message) {
        use std::io::Write as _;
        message.write(&mut self.input).expect("the server listens");
        self.input.flush().expect("the server listens");
    }

    /// The next message. `None` when the server has stopped.
    pub fn receive(&mut self) -> Option<Message> {
        self.kept.pop_front().or_else(|| self.receive_new())
    }

    fn receive_new(&mut self) -> Option<Message> {
        let message = match self.messages.recv_timeout(MOST) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => panic!("the server says nothing any more"),
            Err(RecvTimeoutError::Disconnected) => return None,
        };
        match &message {
            // The editor accepts everything.
            Message::Request(request) => {
                self.send(Response::new_ok(request.id.clone(), Value::Null).into());
            }
            Message::Notification(one) if one.method == "$/progress" => {
                self.ended += usize::from(one.params["value"]["kind"] == "end");
            }
            _ => {}
        }
        Some(message)
    }

    /// Waits until one more long work has ended, such as the reading of the project.
    pub fn wait_for_an_end(&mut self) {
        self.waited += 1;
        while self.ended < self.waited {
            let message = self.receive_new().expect("the server has stopped");
            self.kept.push_back(message);
        }
    }
}

/// `src/a.c`, then the line and the column, from 0 and in UTF-16.
pub type Place = (String, u64, u64);

impl Client {
    /// `letoscope` of this repository, without what an earlier one has left on the disk.
    pub fn ours(program: &Path, folder: &Path) -> Self {
        let mut command = Command::new(program);
        Self::start(
            command.args(["lsp", "--alone"]),
            folder,
            &json!({ "index": "none" }),
        )
    }

    pub fn start(command: &mut Command, folder: &Path, options: &Value) -> Self {
        let command = command.current_dir(folder);
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let process = command
            .stderr(Stdio::null())
            .spawn()
            .expect("the server starts");
        let mut client = Self {
            folder: folder.to_owned(),
            raw: Raw::new(process),
            next: 0,
            said: Vec::new(),
        };
        let uri = client.uri("");
        let params = json!({
            "processId": std::process::id(),
            "rootUri": uri,
            "workspaceFolders": [{ "uri": uri, "name": "project" }],
            "initializationOptions": options,
            "capabilities": {
                "general": { "positionEncodings": ["utf-16"] },
                "window": { "workDoneProgress": true },
            },
        });
        client
            .ask("initialize", params)
            .expect("the server accepts the project");
        client.tell("initialized", json!({}));
        client
    }

    pub fn uri(&self, path: &str) -> String {
        let path = self.folder.join(path);
        let path = path.to_str().expect("the path of a test is a text");
        // Only what the folders of a test can have.
        format!(
            "file://{}",
            path.trim_end_matches('/')
                .replace('%', "%25")
                .replace(' ', "%20")
        )
    }

    /// From the folder of the project, or the whole path outside of it.
    pub fn path_of(&self, uri: &str) -> String {
        let start = format!("{}/", self.uri(""));
        let path = uri
            .strip_prefix(&start)
            .unwrap_or(uri.trim_start_matches("file://"));
        path.replace("%20", " ").replace("%25", "%")
    }

    pub fn tell(&mut self, method: &str, params: Value) {
        self.raw
            .send(Notification::new(method.into(), params).into());
    }

    /// Asks something, and waits for the answer.
    pub fn ask(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        self.said.clear();
        let id = RequestId::from(self.next);
        self.raw
            .send(Request::new(id.clone(), method.into(), params).into());
        loop {
            match self.raw.receive().expect("the server has stopped") {
                Message::Response(response) if response.id == id => {
                    return response.response_result.map_err(|error| error.message);
                }
                Message::Notification(one) if one.method == "window/showMessage" => {
                    let text = one.params["message"].as_str().unwrap_or_default();
                    self.said.push(text.to_owned());
                }
                _ => {}
            }
        }
    }

    /// Waits until the project is read.
    pub fn wait_for_the_project(&mut self) {
        self.raw.wait_for_an_end();
    }

    pub fn open(&mut self, path: &str, text: &str) {
        let file = json!({ "uri": self.uri(path), "languageId": "c", "version": 1, "text": text });
        self.tell("textDocument/didOpen", json!({ "textDocument": file }));
    }

    pub fn close(&mut self, path: &str) {
        let file = json!({ "textDocument": { "uri": self.uri(path) } });
        self.tell("textDocument/didClose", file);
    }

    /// Asks for places. The same one is only given once.
    pub fn places(&mut self, method: &str, path: &str, text: &str, offset: usize) -> Vec<Place> {
        let mut params = json!({
            "textDocument": { "uri": self.uri(path) },
            "position": position(text, offset),
        });
        if method == "textDocument/references" {
            params["context"] = json!({ "includeDeclaration": true });
        }
        let found = self.ask(method, params).unwrap_or_default();
        let found = match found {
            Value::Array(list) => list,
            Value::Null => Vec::new(),
            one => vec![one],
        };
        let places = found.iter().map(|one| {
            let start = &one["range"]["start"];
            let number = |name: &str| start[name].as_u64().unwrap_or_default();
            let uri = one["uri"].as_str().unwrap_or_default();
            (self.path_of(uri), number("line"), number("character"))
        });
        let mut places: Vec<Place> = places.collect();
        places.sort();
        places.dedup();
        places
    }

    /// The memory of the server now, and the most that it has taken, in megabytes. Only on Linux.
    pub fn memory(&self) -> Option<(u64, u64)> {
        let path = format!("/proc/{}/status", self.raw.process.id());
        let status = fs::read_to_string(path).ok()?;
        let value = |name: &str| {
            let line = status.lines().find_map(|line| line.strip_prefix(name))?;
            line.split_whitespace().next()?.parse::<u64>().ok()
        };
        Some((value("VmRSS:")? / 1024, value("VmHWM:")? / 1024))
    }

    /// Stops it as an editor does.
    pub fn stop(mut self) {
        self.ask("shutdown", Value::Null)
            .expect("it accepts to stop");
        self.tell("exit", Value::Null);
        let status = self.raw.process.wait().expect("it is our child");
        assert!(status.success(), "the server stopped with {status}");
    }
}

/// The line and the column of an offset, in UTF-16.
pub fn position(text: &str, offset: usize) -> Value {
    let before = &text[..offset];
    let line = before.bytes().filter(|byte| *byte == b'\n').count();
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    let column = before[start..].encode_utf16().count();
    json!({ "line": line, "character": column })
}

/// Numbers that look random, and are the same for the same seed.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    /// Less than this number.
    pub fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % most.max(1)
    }

    pub fn pick<'t, T>(&mut self, list: &'t [T]) -> &'t T {
        &list[self.below(list.len())]
    }
}

/// The C files of a project, in order.
pub fn c_files(folder: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut left = vec![folder.to_owned()];
    while let Some(inside) = left.pop() {
        for entry in fs::read_dir(&inside).into_iter().flatten().flatten() {
            let (path, kind) = (entry.path(), entry.file_type());
            if kind.as_ref().is_ok_and(fs::FileType::is_dir) {
                if entry.file_name() != ".git" {
                    left.push(path);
                }
            } else if kind.is_ok_and(|kind| kind.is_file())
                && let Ok(path) = path.strip_prefix(folder)
                && let Some(path) = path
                    .to_str()
                    .filter(|path| path.ends_with(".c") || path.ends_with(".h"))
            {
                files.push(path.to_owned());
            }
        }
    }
    files.sort();
    files
}

/// Where the comments and the texts between quotes end, for one that starts at the beginning. `None` for anything else.
fn end_of_text(rest: &str) -> Option<usize> {
    let after = |start: usize, mark: &str| {
        let end = rest[start..].find(mark).map(|end| start + end + mark.len());
        Some(end.unwrap_or(rest.len()))
    };
    if rest.starts_with("/*") {
        return after(2, "*/");
    }
    if rest.starts_with("//") {
        return after(2, "\n");
    }
    let quote = rest
        .bytes()
        .next()
        .filter(|byte| matches!(byte, b'"' | b'\''))?;
    let mut bytes = rest.bytes().enumerate().skip(1);
    while let Some((at, byte)) = bytes.next() {
        match byte {
            b'\\' => _ = bytes.next(),
            b'\n' => return Some(at),
            _ if byte == quote => return Some(at + 1),
            _ => {}
        }
    }
    Some(rest.len())
}

/// The names of the code, and where they start.
pub fn names(text: &str) -> Vec<(usize, &str)> {
    let is_letter = |one: char| one.is_ascii_alphanumeric() || one == '_';
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(one) = text[at..].chars().next() {
        if let Some(end) = end_of_text(&text[at..]) {
            at += end;
            continue;
        }
        if !is_letter(one) {
            at += one.len_utf8();
            continue;
        }
        let length = text[at..].find(|one| !is_letter(one));
        let end = length.map_or(text.len(), |length| at + length);
        if end - at > 1 && !one.is_ascii_digit() {
            found.push((at, &text[at..end]));
        }
        at = end;
    }
    found
}

/// Copies a project somewhere else, to change it without any danger.
pub fn copy(from: &Path, name: &str) -> PathBuf {
    let to = std::env::temp_dir().join(format!("letoscope-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&to);
    let mut left = vec![PathBuf::new()];
    while let Some(inside) = left.pop() {
        fs::create_dir_all(to.join(&inside)).expect("there is room for the copy");
        for entry in fs::read_dir(from.join(&inside))
            .expect("the project is there")
            .flatten()
        {
            let path = inside.join(entry.file_name());
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                left.push(path);
            } else if kind.is_file() {
                fs::copy(from.join(&path), to.join(&path)).expect("there is room for the copy");
            }
        }
    }
    to
}
