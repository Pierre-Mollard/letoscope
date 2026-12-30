//! The server on a real project. They are only run when they are asked, and `PROJECT` is the folder of the project:
//!
//! ```text
//! PROJECT=~/redis cargo test --release -p letoscope --test project -- --ignored --nocapture
//! ```
//!
//! The project is copied first, so nothing changes in it. `SEED` gives another run, and `COUNT` a longer one.

mod client;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use serde_json::json;

use client::{Client, Place, Random, c_files, copy, names, position};

const PROGRAM: &str = env!("CARGO_BIN_EXE_letoscope");

fn project() -> PathBuf {
    let path = env::var_os("PROJECT").expect("PROJECT gives the folder of a project");
    let path = PathBuf::from(path).canonicalize();
    path.expect("PROJECT is a folder that is there")
}

fn number(name: &str, usual: usize) -> usize {
    let given = env::var(name).ok();
    given.map_or(usual, |text| text.parse().expect("it is a number"))
}

/// Removes a copy at the end, even when the test fails.
struct Copy(PathBuf);

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The text of a file, when it is in UTF-8.
fn read(folder: &Path, path: &str) -> Option<String> {
    fs::read_to_string(folder.join(path)).ok()
}

/// What is written in the middle of the code: some of it changes the meaning of the other files.
const WORDS: [&str; 24] = [
    "#define DECLARE(a) int made_##a(void)\n",
    "DECLARE(",
    "made_",
    "#ifdef A\n",
    "#else\n",
    "#endif\n",
    "#include \"",
    "/*",
    "*/",
    "\"",
    "{",
    "}",
    "(",
    ")",
    ";",
    ",",
    "int",
    "static",
    "struct ",
    "->",
    "\\\n",
    "\r\n",
    "é",
    "😀",
];

/// After any edits, the answers are those of a server that has just started.
#[test]
#[ignore = "needs PROJECT"]
fn random_edits() {
    let seed = number("SEED", 1) as u64;
    let edits = number("COUNT", 400);
    let mut random = Random::new(seed);
    let folder = Copy(copy(&project(), &format!("edits-{seed}")));
    let files = c_files(&folder.0);
    // Several files, that are open at the same time.
    let mut texts: BTreeMap<String, String> = BTreeMap::new();
    while texts.len() < 9.min(files.len()) {
        let path = random.pick(&files);
        if let Some(text) = read(&folder.0, path) {
            texts.insert(path.clone(), text);
        }
    }
    let paths: Vec<String> = texts.keys().cloned().collect();
    let mut server = Client::ours(Path::new(PROGRAM), &folder.0);
    server.wait_for_the_project();
    for (path, text) in &texts {
        server.open(path, text);
    }
    let known: Vec<String> = texts
        .values()
        .flat_map(|text| names(text))
        .map(|(_, name)| name.to_owned())
        .collect();
    for version in 0..edits {
        let path = random.pick(&paths);
        let text = texts.get_mut(path).expect("it is open");
        let floor = |text: &str, mut at: usize| {
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let mut start = floor(text, random.below(text.len() + 1));
        if random.below(2) == 0 {
            start = text[..start].rfind('\n').map_or(0, |at| at + 1);
        }
        let removed = *random.pick(&[0, 0, 0, 1, 5, 40]);
        let end = floor(text, (start + removed).min(text.len())).max(start);
        let mut new = String::new();
        for _ in 0..random.below(3) {
            match random.below(3) {
                0 => new += random.pick(&known).as_str(),
                _ => new += *random.pick(&WORDS),
            }
            new += *random.pick(&["", " "]);
        }
        let range = json!({ "start": position(text, start), "end": position(text, end) });
        let file = json!({ "uri": server.uri(path), "version": version + 2 });
        let change = json!([{ "range": range, "text": new }]);
        server.tell(
            "textDocument/didChange",
            json!({ "textDocument": file, "contentChanges": change }),
        );
        text.replace_range(start..end, &new);
        // An editor asks something all the time.
        let places = names(text);
        if !places.is_empty() && random.below(5) == 0 {
            let (offset, _) = *random.pick(&places);
            let methods = [
                "definition",
                "hover",
                "completion",
                "documentHighlight",
                "signatureHelp",
            ];
            let method = format!("textDocument/{}", random.pick(&methods));
            let at = json!({ "textDocument": { "uri": server.uri(path) }, "position": position(text, offset) });
            let _ = server.ask(&method, at);
        }
    }
    // Everything is saved, so that both see the same thing.
    for (path, text) in &texts {
        fs::write(folder.0.join(path), text).unwrap();
        let file = json!({ "textDocument": { "uri": server.uri(path) } });
        server.tell("textDocument/didSave", file);
    }
    let mut other = Client::ours(Path::new(PROGRAM), &folder.0);
    other.wait_for_the_project();
    for (path, text) in &texts {
        other.open(path, text);
    }
    let (mut wrong, mut found) = (Vec::new(), 0);
    for _ in 0..150 {
        let path = random.pick(&paths);
        let text = &texts[path];
        let places = names(text);
        if places.is_empty() {
            continue;
        }
        let (offset, name) = *random.pick(&places);
        for method in ["textDocument/definition", "textDocument/references"] {
            let one = places_after_reading(&mut server, method, path, text, offset);
            let two = places_after_reading(&mut other, method, path, text, offset);
            found += usize::from(!two.is_empty());
            if one != two {
                let line = &position(text, offset)["line"];
                wrong.push(format!(
                    "{method} of {name}, {path}:{line}: {} places, and {}",
                    one.len(),
                    two.len()
                ));
            }
        }
    }
    println!(
        "{edits} edits with the seed {seed}, then 300 questions: {found} have an answer, {} are different",
        wrong.len()
    );
    server.stop();
    other.stop();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The answer is empty while the project is being read again: the message says it.
fn places_after_reading(
    server: &mut Client,
    method: &str,
    path: &str,
    text: &str,
    offset: usize,
) -> Vec<Place> {
    loop {
        let found = server.places(method, path, text, offset);
        let is_busy = server
            .said
            .iter()
            .any(|said| said.contains("still being read") || said.contains("ask again"));
        if !found.is_empty() || !is_busy {
            return found;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Those that clangd answers for.
const KEYWORDS: [&str; 12] = [
    "static", "extern", "const", "struct", "union", "enum", "goto", "return", "break", "continue",
    "sizeof", "typedef",
];

/// What clangd finds in its build has to be in our answer. It needs a `compile_commands.json` in the project. `CLANGD` gives
/// another program than `clangd`.
#[test]
#[ignore = "needs PROJECT and clangd"]
fn compared_with_clangd() {
    let from = project();
    let mut random = Random::new(number("SEED", 1) as u64);
    let questions = number("COUNT", 200);
    let folder = Copy(copy(&from, "clangd"));
    let list = folder.0.join("compile_commands.json");
    let commands = fs::read_to_string(&list).expect("the project has a compile_commands.json");
    let commands = commands.replace(from.to_str().unwrap(), folder.0.to_str().unwrap());
    fs::write(&list, &commands).unwrap();
    // Only the files that this build compiles.
    let commands: serde_json::Value = serde_json::from_str(&commands).expect("it is JSON");
    let compiled = commands.as_array().into_iter().flatten().filter_map(|one| {
        let path = Path::new(one["directory"].as_str()?).join(one["file"].as_str()?);
        let path = path.canonicalize().ok()?;
        let inside = path.strip_prefix(folder.0.canonicalize().ok()?).ok()?;
        Some(inside.to_str()?.to_owned())
    });
    let compiled: BTreeSet<String> = compiled.collect();
    let compiled: Vec<String> = compiled.into_iter().collect();
    assert!(
        !compiled.is_empty(),
        "no file of the list is in the project"
    );
    let program = env::var_os("CLANGD").unwrap_or_else(|| "clangd".into());
    let mut command = Command::new(program);
    let command = command.args([
        "--background-index=false",
        "--clang-tidy=false",
        "--limit-references=0",
    ]);
    let mut clangd = Client::start(command, &folder.0, &json!(null));
    let mut ours = Client::ours(Path::new(PROGRAM), &folder.0);
    ours.wait_for_the_project();
    let (mut same, mut more, mut nothing, mut missing) = (0, 0, 0, Vec::new());
    // Clangd takes time to read a file: many questions in a few of them.
    let each = 20;
    for _ in 0..questions.div_ceil(each) {
        let path = random.pick(&compiled).clone();
        let Some(text) = read(&folder.0, &path) else {
            continue;
        };
        clangd.open(&path, &text);
        ours.open(&path, &text);
        // From a keyword, clangd goes to its label, its function or its type.
        let mut places = names(&text);
        places.retain(|(_, name)| !KEYWORDS.contains(name));
        if places.is_empty() {
            continue;
        }
        for _ in 0..each {
            let (offset, name) = *random.pick(&places);
            // In code that this build doesn't compile, it guesses from the name alone.
            let place = json!({ "textDocument": { "uri": clangd.uri(&path) }, "position": position(&text, offset) });
            let known = clangd.ask("textDocument/hover", place);
            if known.is_ok_and(|known| known.is_null()) {
                nothing += 1;
                continue;
            }
            let mut ask = |method: &str| {
                let theirs = clangd.places(method, &path, &text, offset);
                let mine = ours.places(method, &path, &text, offset);
                (theirs, mine)
            };
            let (theirs, mut mine) = ask("textDocument/definition");
            if theirs.is_empty() {
                nothing += 1;
                continue;
            }
            // Without its index, clangd gives the declaration when the definition is in another file.
            let count = mine.len();
            if theirs.iter().any(|one| !mine.contains(one)) {
                mine.extend(ask("textDocument/declaration").1);
            }
            let is_there = |one: &Place| mine.contains(one) || one.0.starts_with('/');
            match theirs.iter().all(is_there) {
                true if count > 1 => more += 1,
                true => same += 1,
                false => {
                    let line = text[..offset].matches('\n').count() + 1;
                    missing.push(format!(
                        "{name}, {path}:{line}: {theirs:?}, and ours {mine:?}"
                    ));
                }
            }
        }
        clangd.close(&path);
        ours.close(&path);
    }
    println!(
        "clangd finds {}: ours is the same for {same}, has other builds for {more}, and misses {}. {nothing} without an answer of clangd",
        same + more + missing.len(),
        missing.len()
    );
    for one in &missing {
        println!("    {one}");
    }
    ours.stop();
    // Some differences are only another choice, such as the place of an `extern` in a function.
    let most = (same + more).div_ceil(50);
    assert!(
        missing.len() <= most,
        "{} places are missing",
        missing.len()
    );
}
