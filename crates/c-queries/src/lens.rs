//! What is shown above the functions.

use std::ops::Range;

use c_linker::Kind;

use crate::Code;

/// A function that a file defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Defined {
    pub name: String,
    pub word: Range<usize>,
}

/// The functions that a file defines, one for each `#if` side. Not those that a macro writes.
pub fn functions(code: &Code, path: &str, text: &[u8]) -> Vec<Defined> {
    let project = code.project;
    let Some(file) = project.find_file(path) else {
        return Vec::new();
    };
    let all = project.places(file).map(|place| project.declared(place));
    let own = all.filter(|one| one.kind == Kind::Function && one.is_defined());
    let found = own.filter_map(|one| {
        let (name, word) = (project.name(one.name()), one.word());
        let is_written = text.get(word.clone()) == Some(name.as_bytes());
        is_written.then(|| Defined {
            name: name.to_owned(),
            word,
        })
    });
    let mut found: Vec<Defined> = found.collect();
    found.sort_by_key(|one| one.word.start);
    found
}
