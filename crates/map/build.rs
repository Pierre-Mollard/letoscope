//! Puts the files of the page in the program. Without them, all the rest still works.

use std::fmt::Write;
use std::path::Path;
use std::{env, fs};

fn main() {
    let folder = Path::new(&env::var("CARGO_MANIFEST_DIR").expect("cargo gives it"))
        .join("../map-page/dist");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={}", folder.display());
    let mut files: Vec<_> = fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    let mut code = String::from("const FILES: &[PageFile] = &[\n");
    for path in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let kind = match path.extension().and_then(|one| one.to_str()) {
            Some("html") => "text/html; charset=utf-8",
            Some("js") => "text/javascript",
            Some("css") => "text/css",
            Some("wasm") => "application/wasm",
            _ => "application/octet-stream",
        };
        let path = path.canonicalize().expect("it was just listed");
        writeln!(
            code,
            "PageFile {{ name: {name:?}, kind: {kind:?}, bytes: include_bytes!({path:?}) }},"
        )
        .expect("a text has room");
    }
    code.push_str("];\n");
    let to = Path::new(&env::var("OUT_DIR").expect("cargo gives it")).join("page.rs");
    fs::write(to, code).expect("cargo gives a folder where it can write");
}
