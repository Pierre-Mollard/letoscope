//! The name that the user probably wanted to write: `counter` for `conter`.

use std::collections::HashMap;

use c_linker::Kind;
use c_parser::{Cursor, UseKind};

use super::names::{Names, distance};
use crate::names::Names as Known;

/// The words that start a statement or a type. A mistake in one of them looks like the name of a function or of a type.
const WORDS: [&str; 23] = [
    "break", "char", "const", "continue", "default", "double", "else", "enum", "extern", "float",
    "return", "short", "signed", "sizeof", "long", "void", "size_t", "static", "struct", "switch",
    "unsigned", "volatile", "while",
];

/// How many letters can be wrong. A name with two letters is too short to say.
fn most_wrong(name: &str) -> usize {
    match name.len() {
        0..=2 => 0,
        3..=6 => 1,
        _ => 2,
    }
}

/// How far a name is from what is written, when it can be the one. The letters can only be swapped or changed for a short one.
fn mistakes(written: &str, name: &str) -> Option<usize> {
    let most = most_wrong(written);
    if written == name || written.len().abs_diff(name.len()) > most {
        return None;
    }
    // Most names are far from it: they don't have the same letters, and this is much faster to see.
    let mut counts = [0i32; 256];
    for (letters, step) in [(written, 1), (name, -1)] {
        for letter in letters.bytes() {
            counts[usize::from(letter.to_ascii_lowercase())] += step;
        }
    }
    let others: i32 = counts.iter().map(|count| count.abs()).sum();
    if others > 2 * most as i32 {
        return None;
    }
    // `uart1` and `uart2` are two different things.
    let letters = |name: &str| name.replace(|one: char| one.is_ascii_digit(), "");
    if letters(written) == letters(name) {
        return None;
    }
    if written.eq_ignore_ascii_case(name) {
        return Some(1);
    }
    Some(distance(written.as_bytes(), name.as_bytes())).filter(|found| *found <= most)
}

/// The best one of some names, with what each one is worth: the smallest first. `None` when two of them are as good.
#[derive(Default)]
pub struct Best {
    found: HashMap<String, (usize, usize)>,
}

impl Best {
    pub fn add(&mut self, written: &str, name: &str, rank: usize) {
        let Some(count) = mistakes(written, name) else {
            return;
        };
        let known = self.found.entry(name.to_owned()).or_insert((count, rank));
        *known = (*known).min((count, rank));
    }

    pub fn find(self) -> Option<(String, usize)> {
        let mut all: Vec<_> = self
            .found
            .into_iter()
            .map(|(name, worth)| (worth, name))
            .collect();
        all.sort();
        match &all[..] {
            [(one, _), (other, _), ..] if one == other => None,
            [((_, rank), name), ..] => Some((name.clone(), *rank)),
            [] => None,
        }
    }
}

fn is_right(used: UseKind, kind: Kind) -> bool {
    use UseKind::*;
    match used {
        Call => matches!(kind, Kind::Function | Kind::Macro | Kind::Variable),
        Type => matches!(kind, Kind::Typedef | Kind::Macro),
        Struct => kind == Kind::Struct,
        Union => kind == Kind::Union,
        Enum => kind == Kind::Enum,
        _ => !matches!(kind, Kind::Struct | Kind::Union | Kind::Enum),
    }
}

impl Names<'_, '_, '_> {
    /// The name that the file can use at this offset, and that differs by a typing mistake.
    /// And whether it is a local one.
    pub fn similar_name(
        &self,
        written: &str,
        kind: UseKind,
        offset: usize,
    ) -> Option<(String, bool)> {
        const LOCAL: usize = 0;
        const OWN: usize = 1;
        const OTHER: usize = 2;
        let code = &self.known.code;
        let project = code.project;
        let mut best = Best::default();
        let is_tag = matches!(kind, UseKind::Struct | UseKind::Union | UseKind::Enum);
        if !is_tag {
            let path = project.file(self.file).path();
            let cursor = Cursor::read(self.text, offset, path, project.macros());
            for local in cursor.into_iter().flat_map(|cursor| cursor.locals) {
                if local.is_type == (kind == UseKind::Type) || kind == UseKind::ValueOrType {
                    best.add(written, &local.name, LOCAL);
                }
            }
            for word in WORDS {
                // `whlie (a)`: nobody gives such a name to a function, but `gchar` is a type.
                let is_called = ["while", "switch", "return", "sizeof"].contains(&word);
                let is_there = kind == UseKind::Call && is_called;
                best.add(written, word, if is_there { LOCAL } else { OWN });
            }
        }
        let mut add = |names: &Known, rank: usize| {
            for (name, entry) in names.all() {
                if is_right(kind, entry.kind) {
                    best.add(written, name, rank);
                }
            }
        };
        add(
            &Known::declared_in(project, std::iter::once(self.file), |_| true),
            OWN,
        );
        add(
            &self.known.cache().names_of_headers(project, self.file),
            OTHER,
        );
        if let Some(system) = code.system {
            let seen = self.known.seen_of_system(&system.linked(), self.file);
            add(&self.known.cache().names_of_system(&system, seen), OTHER);
        }
        let (name, rank) = best.find()?;
        Some((name, rank == LOCAL))
    }
}
