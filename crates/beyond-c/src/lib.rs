#![doc = include_str!("../README.md")]

mod assembly;
mod device_tree;
mod linker_script;

use std::borrow::Cow;
use std::ops::Range;

/// What a name is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// The text of a `compatible` property. The C code has it in a field with this name.
    Device,
    /// A function, or some data, that the linker of the program sees.
    Symbol,
}

/// The property of a device tree, and the field of the drivers.
pub const COMPATIBLE: &str = "compatible";

/// A kind of file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    DeviceTree,
    Assembly,
    LinkerScript,
}

/// A name in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub kind: Kind,
    pub text: Box<str>,
    /// Its offsets in the file, in bytes.
    pub word: Range<usize>,
    pub is_definition: bool,
}

impl Language {
    /// From the name of a file. `None` for C, and for what is not read.
    pub fn of(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let ends = |all: &[&str]| all.iter().any(|end| name.ends_with(end));
        if ends(&[
            ".ld", ".lds", ".lds.S", ".lds.h", ".ld.in", ".ld.S", ".ld.h",
        ]) {
            return Some(Self::LinkerScript);
        }
        if ends(&[".dts", ".dtsi", ".dtso"]) {
            return Some(Self::DeviceTree);
        }
        ends(&[".S", ".s"]).then_some(Self::Assembly)
    }

    /// The names of a file, in order.
    pub fn names(self, text: &str) -> Vec<Name> {
        let mut found = match self {
            Self::DeviceTree => device_tree::names(text),
            Self::Assembly => assembly::names(text),
            Self::LinkerScript => linker_script::names(text),
        };
        found.sort_by_key(|one| (one.word.start, !one.is_definition));
        found.dedup_by_key(|one| one.word.start);
        found
    }
}

/// The text of a file, with the same offsets: a byte that isn't UTF-8 becomes `?`.
pub fn text_of(bytes: &[u8]) -> Cow<'_, str> {
    let mut rest = bytes;
    let mut found = String::new();
    loop {
        let error = match std::str::from_utf8(rest) {
            Ok(text) if found.is_empty() => return text.into(),
            Ok(text) => return (found + text).into(),
            Err(error) => error,
        };
        let (good, bad) = rest.split_at(error.valid_up_to());
        found.push_str(std::str::from_utf8(good).unwrap_or_default());
        let count = error.error_len().unwrap_or(bad.len());
        found.extend(std::iter::repeat_n('?', count));
        rest = &bad[count..];
    }
}

/// The words of a line that can be a name, with their offsets from the start of the text.
fn words(line: &str, start: usize) -> impl Iterator<Item = (Range<usize>, &str)> {
    let is_letter = |one: char| one.is_ascii_alphanumeric() || one == '_';
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = &line[at..];
        let first = at + rest.find(is_letter)?;
        let end = line[first..]
            .find(|one| !is_letter(one))
            .map_or(line.len(), |end| first + end);
        at = end;
        Some((start + first..start + end, &line[first..end]))
    })
}

/// The lines of a text, with their offsets.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    text.split_inclusive('\n').map(move |line| {
        let own = start;
        start += line.len();
        (own, line.trim_end_matches(['\n', '\r']))
    })
}

/// The same text, where the comments are spaces: the offsets stay the same. `line` starts a comment at the end of a line.
fn without_comments(text: &str, line: &[&str]) -> String {
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let mut at = 0;
    let mut quote = None;
    while at < bytes.len() {
        let rest = &bytes[at..];
        match quote {
            Some(_) if rest[0] == b'\\' => at += 1,
            Some(open) => {
                if rest[0] == open || rest[0] == b'\n' {
                    quote = None;
                }
            }
            None if rest[0] == b'"' => quote = Some(b'"'),
            None if rest.starts_with(b"/*") => {
                let length = rest
                    .windows(2)
                    .skip(2)
                    .position(|two| two == b"*/")
                    .map_or(rest.len(), |end| end + 4);
                clear(&mut out[at..at + length]);
                at += length;
                continue;
            }
            None if line.iter().any(|start| rest.starts_with(start.as_bytes())) => {
                let length = rest
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .unwrap_or(rest.len());
                clear(&mut out[at..at + length]);
                at += length;
                continue;
            }
            None => {}
        }
        at += 1;
    }
    // Only whole characters are replaced.
    String::from_utf8(out).unwrap_or_default()
}

fn clear(bytes: &mut [u8]) {
    for byte in bytes.iter_mut().filter(|byte| **byte != b'\n') {
        *byte = b' ';
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `+name` for a definition, `-name` for a use.
    pub fn shown(language: Language, text: &str) -> String {
        let names = language.names(text).into_iter().map(|one| {
            assert!(text[one.word.clone()].contains(&*one.text), "{one:?}");
            format!("{}{}", if one.is_definition { '+' } else { '-' }, one.text)
        });
        names.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn files() {
        let of = Language::of;
        assert_eq!(
            of("arch/x86/kernel/vmlinux.lds.S"),
            Some(Language::LinkerScript)
        );
        assert_eq!(of("arch/x86/lib/copy.S"), Some(Language::Assembly));
        assert_eq!(of("a.dtsi"), Some(Language::DeviceTree));
        assert_eq!(of("a.c"), None);
    }

    #[test]
    fn old_texts() {
        assert_eq!(text_of(b"a\xe9b \xc3\xa9 \xff"), "a?b é ?");
        assert_eq!(text_of("é".as_bytes()), "é");
        assert_eq!(text_of(b"\xe9"), "?");
    }

    #[test]
    fn comments() {
        let text = "a /* é\n */ b // c \"\n\"/* d\" e";
        let clean = without_comments(text, &["//"]);
        assert_eq!(clean.len(), text.len());
        assert_eq!(
            clean.split_whitespace().collect::<Vec<_>>(),
            ["a", "b", "\"/*", "d\"", "e"]
        );
    }
}
