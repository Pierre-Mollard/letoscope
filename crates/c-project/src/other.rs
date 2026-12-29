//! The files in other languages: assembly, linker scripts and device trees.

use c_linker::{OtherFile, OtherKind, OtherName};
use hardware_files::{COMPATIBLE, Kind, Language, text_of};

/// Whether the names of a file in another language are read. A header can also be a part of a linker script.
pub fn has_other_names(path: &str) -> bool {
    Language::of(path).is_some()
}

/// The names that a file shares with the C code. `None` when it isn't read.
pub fn other_file(path: &str, bytes: &[u8]) -> Option<OtherFile> {
    let names = Language::of(path)?.names(&text_of(bytes)).into_iter();
    let names = names.map(|one| OtherName {
        kind: match one.kind {
            Kind::Symbol => OtherKind::Symbol,
            Kind::Device => OtherKind::Text(COMPATIBLE),
        },
        start: one.word.start as u32,
        length: one.word.len() as u32,
        name: one.text,
        is_definition: one.is_definition,
    });
    Some(OtherFile {
        path: path.into(),
        names: names.collect(),
    })
}
