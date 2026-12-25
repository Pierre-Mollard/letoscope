//! What the tests share.

use c_linker::{FileContent, FileId, Project};
use c_parser::{Macros, Source};

/// Each file is a path and its code. Those that are included must not be `.c` files.
pub fn project(files: &[(&str, &str)]) -> Project {
    let mut macros = Macros::default();
    for (path, code) in files {
        if !path.ends_with(".c") {
            macros.add(path, &Source::of_file(path, code.as_bytes()));
        }
    }
    let contents = files.iter().map(|(path, code)| {
        let source = Source::of_file(path, code.as_bytes());
        FileContent::read(path, &source, &macros)
    });
    let contents = contents.collect();
    Project::new(macros, contents)
}

#[allow(dead_code)]
pub fn path(project: &Project, file: FileId) -> &str {
    project.file(file).path()
}
