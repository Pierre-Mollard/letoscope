//! The map, with the real program.

#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use model::{Drawing, Sureness};

/// The program, and its folder. Both are gone at the end, even when the test fails.
struct Map {
    program: Child,
    folder: PathBuf,
}

impl Drop for Map {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// The number and the body of an answer.
fn get(port: &str, path: &str) -> (u16, Vec<u8>) {
    let mut server = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    write!(
        server,
        "GET /{path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = Vec::new();
    server.read_to_end(&mut answer).unwrap();
    let end = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap();
    let head = String::from_utf8_lossy(&answer[..end]).into_owned();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, answer[end + 4..].to_vec())
}

#[test]
fn map() {
    let folder = std::env::temp_dir().join(format!("letoscope-map-{}", std::process::id()));
    let project = folder.join("small");
    fs::create_dir_all(project.join("src")).unwrap();
    for (path, text) in [
        ("src/queue.h", "void push(int a);\n"),
        (
            "src/queue.c",
            "#include \"queue.h\"\nvoid push(int a) { }\n",
        ),
        (
            "main.c",
            "#include \"src/queue.h\"\nint main(void) { push(1); push(2); }\n",
        ),
    ] {
        fs::write(project.join(path), text).unwrap();
    }
    let mut program = Command::new(env!("CARGO_BIN_EXE_letoscope"));
    program.args(["map", "--stay", "0"]).arg(&project);
    program.env("XDG_CACHE_HOME", folder.join("cache"));
    program.env("XDG_RUNTIME_DIR", folder.join("run"));
    program.stdout(Stdio::piped()).stderr(Stdio::piped());
    fs::create_dir_all(folder.join("run")).unwrap();
    let mut map = Map {
        program: program.spawn().unwrap(),
        folder,
    };
    let mut line = String::new();
    let output = map.program.stdout.take().unwrap();
    BufReader::new(output).read_line(&mut line).unwrap();
    if line.is_empty() {
        // `trunk` has not built the page: it is not needed to work on the rest.
        let mut error = String::new();
        let mut from = map.program.stderr.take().unwrap();
        from.read_to_string(&mut error).unwrap();
        assert!(error.contains("trunk build"), "{error}");
        return;
    }
    let (_, address) = line.split_once("http://localhost:").unwrap();
    let (port, key) = address.trim_end().split_once('/').unwrap();

    let (status, page) = get(port, key);
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&page).contains("<canvas"));
    // Without the key, or with another one.
    for path in ["", "drawing", "0123456789abcdef0123456789abcdef/drawing"] {
        assert_eq!(get(port, path).0, 404, "{path}");
    }
    let drawing = loop {
        match get(port, &format!("{key}drawing")) {
            (202, _) => thread::sleep(Duration::from_millis(20)),
            (200, bytes) => break Drawing::from_bytes(&bytes).unwrap(),
            (status, text) => panic!("{status}: {}", String::from_utf8_lossy(&text)),
        }
    };
    assert_eq!(&*drawing.name, "small");
    let outline = &drawing.outline;
    let paths: Vec<&str> = outline.paths.iter().map(|path| &**path).collect();
    assert_eq!(paths, ["main.c", "src/queue.c", "src/queue.h"]);
    let links = |links: &[model::OutlineLink]| -> Vec<_> {
        let links = links.iter();
        links
            .map(|one| (one.from, one.to, one.sureness, one.count))
            .collect()
    };
    let sure = Sureness::Certain;
    assert_eq!(links(&outline.links), [(0, 1, sure, 2), (0, 2, sure, 2)]);
    assert_eq!(links(&outline.includes), [(0, 2, sure, 1), (1, 2, sure, 1)]);
    // What the server wrote for the map isn't left there.
    let cache = fs::read_dir(map.folder.join("cache/letoscope")).unwrap();
    let mut left = cache.map(|entry| entry.unwrap().path());
    assert!(!left.any(|path| path.extension().is_some_and(|end| end == "outline")));
}
