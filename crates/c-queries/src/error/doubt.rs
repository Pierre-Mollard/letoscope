//! What can declare a name that nothing seems to declare: a macro that makes it, or a header that isn't there. The text
//! that the file had when it was opened tells them from a mistake: what it already had is often something that isn't understood.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use c_linker::types::Spot;
use c_linker::{FileId, Kind};
use c_parser::{CFile, DirectiveKind, Includes, Macros, Source, Token, TokenKind};

use super::names::is_name;
use crate::known::Known;
use crate::late::is_late;

/// The file before the user changed it.
#[derive(Clone, Copy)]
pub struct Before<'c> {
    pub text: &'c [u8],
    /// Whether a name was in another file that the user has changed, and isn't there any more.
    pub is_gone: &'c (dyn Fn(&str) -> bool + Sync),
}

/// What is needed of this text.
pub struct Old {
    /// The names that it takes from somewhere else.
    used: HashSet<Box<str>>,
    /// Some `#include`s are gone since: what they gave is missing now.
    has_lost_includes: bool,
}

impl Old {
    /// `text` is the one of now.
    pub fn read(path: &str, old: &[u8], text: &[u8], macros: &Macros) -> Self {
        let source = Source::of_file(path, old);
        let file = CFile::read_with(&source, path, macros);
        let name = |token: &Token| String::from_utf8_lossy(&source.text(token)).into();
        let declared = file.declarations.list.iter();
        let declared = declared.filter_map(|one| one.name.as_ref());
        let defined = file
            .directives
            .list
            .iter()
            .filter_map(|line| match &line.kind {
                DirectiveKind::Define(defined) => Some(&defined.name),
                _ => None,
            });
        let declared: HashSet<Box<str>> = declared.chain(defined).map(name).collect();
        let mut lines = file.directives.list.iter().peekable();
        let used = file.uses.list.iter().filter(|one| {
            // What is in a macro says nothing of the code.
            let at = one.name.start();
            while lines.next_if(|line| line.end <= at).is_some() {}
            let is_code = lines.peek().is_none_or(|line| at < line.start);
            is_code && !one.is_local && is_name(one.kind)
        });
        let used = used.map(|one| one.full_name.clone().unwrap_or_else(|| name(&one.name)));
        let mut used: HashSet<Box<str>> = used.collect();
        used.retain(|name| !declared.contains(name));
        let includes = |text: &[u8]| -> HashSet<Box<str>> {
            let list = Includes::find(path, text).list;
            list.into_iter().map(|one| one.path).collect()
        };
        Self {
            used,
            has_lost_includes: !includes(old).is_subset(&includes(text)),
        }
    }

    /// Whether it already had this name without any declaration.
    pub fn has(&self, name: &str) -> bool {
        !self.has_lost_includes && self.used.contains(name)
    }
}

/// `tsd_##name##_get`: what is before and after the parameters.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Joined {
    start: String,
    end: String,
}

/// The names that the macros of a file, and of its headers, can make.
pub struct Made {
    all: HashSet<Joined>,
    /// `ITEM(name)`, where `ITEM` is a parameter: the list of an `enum`, or of some functions.
    listed: HashSet<String>,
    /// The files that the code sees, its own one first.
    files: Vec<FileId>,
    /// Whether each word that was asked is written in one of them.
    written: RefCell<HashMap<Box<[u8]>, bool>>,
}

impl Made {
    pub fn read(known: &Known, file: FileId, text: &[u8]) -> Self {
        let project = known.code.project;
        let (mut all, mut listed) = (HashSet::new(), HashSet::new());
        let files: Vec<FileId> = [file].into_iter().chain(project.headers_of(file)).collect();
        for &other in &files {
            let read = (other != file).then(|| known.text(Spot::own(other)));
            let text = match &read {
                None => text,
                Some(Some(read)) => read,
                Some(None) => continue,
            };
            for place in project.places(other) {
                let declared = project.declared(place);
                if declared.kind == Kind::Macro
                    && let Some(body) = text.get(declared.word().end..declared.range().end)
                {
                    add_made(body, &mut all, &mut listed);
                }
            }
        }
        Self {
            all,
            listed,
            files,
            written: RefCell::default(),
        }
    }

    /// What a macro has to receive to make a name: `size` for `get_size`, from `get_##a`.
    fn middles<'n>(&self, name: &'n str) -> impl Iterator<Item = &'n str> {
        self.all.iter().filter_map(|one| {
            let middle = name.strip_prefix(&*one.start)?;
            middle.strip_suffix(&*one.end)
        })
    }

    /// `text` is the one of the file.
    pub fn has(&self, known: &Known, text: &[u8], name: &str) -> bool {
        // What the macro receives is written somewhere.
        let is_there = |middle: &str| {
            let is_number = middle.bytes().all(|byte| byte.is_ascii_digit());
            is_number || self.is_written(known, text, middle)
        };
        self.listed.contains(name) || self.middles(name).any(is_there)
    }

    /// Looks for what makes all these names at once: reading all the headers for each one takes seconds.
    pub fn look_for<'n>(&self, known: &Known, text: &[u8], names: impl Iterator<Item = &'n str>) {
        let words: HashSet<&[u8]> = names
            .flat_map(|name| self.middles(name))
            .map(str::as_bytes)
            .collect();
        self.search(known, text, words);
    }

    fn is_written(&self, known: &Known, text: &[u8], word: &str) -> bool {
        let answer = |word: &str| self.written.borrow().get(word.as_bytes()).copied();
        if let Some(known) = answer(word) {
            return known;
        }
        self.search(known, text, HashSet::from([word.as_bytes()]));
        answer(word) == Some(true)
    }

    /// Whether each of these words is in one of the files.
    fn search(&self, known: &Known, text: &[u8], mut words: HashSet<&[u8]>) {
        let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
        let mut answers = self.written.borrow_mut();
        words.retain(|word| !word.is_empty() && !answers.contains_key(*word));
        if words.is_empty() {
            return;
        }
        let mut look_in = |text: &[u8]| {
            for word in text.split(|byte| !is_letter(byte)) {
                if !words.is_empty() && words.remove(word) {
                    answers.insert(word.into(), true);
                }
            }
            words.is_empty()
        };
        let mut is_done = look_in(text);
        for &file in self.files.iter().skip(1) {
            if is_done || is_late() {
                break;
            }
            is_done = known
                .text(Spot::own(file))
                .is_some_and(|text| look_in(&text));
        }
        answers.extend(words.into_iter().map(|word| (word.into(), false)));
    }
}

/// `body` starts after the name of the macro.
fn add_made(body: &[u8], all: &mut HashSet<Joined>, listed: &mut HashSet<String>) {
    // Nearly all of them make nothing, and a header can have thousands.
    let is_joining = body.windows(2).any(|two| two == b"##");
    if !is_joining && !body.starts_with(b"(") {
        return;
    }
    let source = Source::new(body);
    let tokens = source.tokens().into_iter();
    let tokens: Vec<Token> = tokens.filter(|one| one.kind.is_significant()).collect();
    let text = |at: usize| tokens.get(at).map_or(&b""[..], |one| source.raw_text(one));
    let mut first = 0;
    if body.starts_with(b"(") {
        let end = (0..tokens.len()).find(|&at| text(at) == b")");
        first = end.map_or(tokens.len(), |end| end + 1);
    }
    let parameters: HashSet<&[u8]> = (0..first).map(text).collect();
    let written = |at: usize| match parameters.contains(text(at)) || text(at) == b"__VA_ARGS__" {
        true => String::new(),
        false => String::from_utf8_lossy(text(at)).into_owned(),
    };
    let is_part = |at: usize| {
        let kind = tokens.get(at).map(|one| one.kind);
        matches!(kind, Some(TokenKind::Word | TokenKind::Number))
    };
    for at in first..tokens.len() {
        if parameters.contains(text(at)) && text(at + 1) == b"(" {
            let inside = (at + 2..tokens.len()).take_while(|&at| text(at) != b")");
            let names = inside.filter(|&at| is_part(at) && !parameters.contains(text(at)));
            listed.extend(names.map(|at| String::from_utf8_lossy(text(at)).into_owned()));
        }
    }
    let mut at = first;
    while at < tokens.len() {
        let start = at;
        while is_part(at) && text(at + 1) == b"##" && is_part(at + 2) {
            at += 2;
        }
        if at > start {
            let joined = Joined {
                start: written(start),
                end: written(at),
            };
            // `a##b` can be anything.
            if !joined.start.is_empty() || !joined.end.is_empty() {
                all.insert(joined);
            }
        }
        at += 1;
    }
}

/// Without any small letter: often a macro.
pub fn is_loud(name: &str) -> bool {
    !name.contains(|one: char| one.is_ascii_lowercase())
}

/// Whether two names can be of the same library: `curl_easy_init` and `curl_free`, or `CreateFile` and `GetFileSize`.
pub fn are_alike(one: &str, other: &str) -> bool {
    let start = |name: &str| name.find('_').map(|end| name[..end].to_owned());
    let has_upper = |name: &str| name.contains(|one: char| one.is_ascii_uppercase());
    // Nobody can tell those of Windows from each other.
    let is_same_style = has_upper(one) && has_upper(other) && is_loud(one) == is_loud(other);
    is_same_style || start(one).is_some_and(|own| start(other) == Some(own))
}

/// Whether a macro that isn't known receives the declaration of a name: `IF_BIG(char *a;)`.
pub fn is_declared_in_macro(text: &[u8], name: &str) -> bool {
    /// A declaration is short.
    const FAR: usize = 200;
    let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    let mut start = 0;
    for part in text.split(|byte| !is_letter(byte)) {
        let word = start..start + part.len();
        start = word.end + 1;
        if part != name.as_bytes() || !is_declaring(text, &word) {
            continue;
        }
        let before = &text[word.start.saturating_sub(FAR)..word.start];
        let mut depth = 0;
        let open = before.iter().rposition(|byte| {
            match byte {
                b')' => depth += 1,
                b'(' => depth -= 1,
                _ => {}
            }
            depth < 0
        });
        let Some(open) = open else {
            continue;
        };
        let letters = before[..open]
            .iter()
            .rev()
            .take_while(|byte| is_letter(byte));
        let called = String::from_utf8_lossy(&before[open - letters.count()..open]);
        if called.len() > 1 && is_loud(&called) {
            return true;
        }
    }
    false
}

/// Whether the word at a place is being declared, by something that isn't understood: `IF_BIG(long) int a = 0;`.
pub fn is_declaring(text: &[u8], word: &Range<usize>) -> bool {
    /// What can be before a value.
    const STATEMENTS: [&[u8]; 9] = [
        b"return", b"else", b"case", b"goto", b"sizeof", b"do", b"typeof", b"defined", b"in",
    ];
    const TYPES: [&[u8]; 14] = [
        b"void",
        b"char",
        b"short",
        b"int",
        b"long",
        b"float",
        b"double",
        b"signed",
        b"unsigned",
        b"bool",
        b"const",
        b"struct",
        b"union",
        b"enum",
    ];
    let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    let last_word = |text: &[u8]| -> Range<usize> {
        let count = text.iter().rev().take_while(|byte| is_letter(byte)).count();
        text.len() - count..text.len()
    };
    let before = text[..word.start].trim_ascii_end();
    let after = text[word.end..].trim_ascii_start();
    // `IF_BIG(NAME,)`, in an `enum`.
    if after
        .strip_prefix(b",")
        .is_some_and(|rest| rest.trim_ascii_start().starts_with(b")"))
    {
        return true;
    }
    let is_star = |byte: &&u8| **byte == b'*' || byte.is_ascii_whitespace();
    let stars = before.iter().rev().take_while(is_star).count();
    let kind = last_word(&before[..before.len() - stars]);
    let first = last_word(before[..kind.start].trim_ascii_end());
    let (kind, first) = (&before[kind], &before[first]);
    let is_word = kind.first().is_some_and(|one| !one.is_ascii_digit());
    if stars == 0 {
        return is_word && !STATEMENTS.contains(&kind);
    }
    // `a * b` can be a multiplication.
    TYPES.contains(&kind) || TYPES.contains(&first)
}
