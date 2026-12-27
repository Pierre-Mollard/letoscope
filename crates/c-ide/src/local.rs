//! The names that only exist in a part of a file: variables, parameters, labels...

use std::ops::Range;

use c_linker::{FileId, Project};
use c_parser::{Locals, Source};

/// A local name, at all its places. The offsets are in bytes.
#[derive(Debug)]
pub struct Local {
    pub name: String,
    /// The place that was asked.
    pub word: Range<usize>,
    /// Where this one is declared. Several when each side of an `#if` does it.
    pub declared: Vec<Range<usize>>,
    /// All the places of the same thing, and whether it is declared there.
    pub places: Vec<(Range<usize>, bool)>,
}

pub fn is_letter(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// The word that starts at an offset.
pub fn word_at(code: &[u8], start: usize) -> Range<usize> {
    let rest = code.get(start..).unwrap_or_default();
    let length = rest.iter().take_while(|&&byte| is_letter(byte)).count();
    start..start + length
}

impl Local {
    /// Reads the local names of the file, which the project doesn't know: this takes some milliseconds.
    pub fn find(project: &Project, file: FileId, code: &[u8], offset: usize) -> Option<Self> {
        // There is nothing to read for a space or a bracket.
        let before = offset.checked_sub(1);
        let is_word = |at: usize| code.get(at).is_some_and(|&byte| is_letter(byte));
        let offset = [Some(offset), before].into_iter().flatten();
        let offset = offset.into_iter().find(|&at| is_word(at))?;
        let path = project.file(file).path();
        let source = Source::of_file(path, code);
        let locals = Locals::read(&source, path, project.macros());
        let found = locals.at(offset)?;
        let same = locals.same_as(found).into_iter();
        let places = same.map(|one| {
            let start = one.name.start();
            (start..one.name.end(), one.declared.contains(&start))
        });
        Some(Self {
            name: String::from_utf8_lossy(&source.text(&found.name)).into_owned(),
            word: found.name.start()..found.name.end(),
            declared: found.declared.iter().map(|&at| word_at(code, at)).collect(),
            places: places.collect(),
        })
    }
}
