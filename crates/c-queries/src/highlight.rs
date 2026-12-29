//! What goes with the word under the cursor, in the same file.

use std::ops::Range;

use c_linker::{Kind, Project};
use c_parser::{DirectiveKind, Directives, Source, Token, TokenKind};

use crate::Code;
use crate::uses::uses;
use c_linker::words::word_around;

/// A place to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Highlight {
    pub word: Range<usize>,
    /// Only for a variable or a field.
    pub access: Option<Access>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// The places of the same file where the name at this offset is written, in order: to show them when the cursor is on one.
/// On a keyword, such as `break`, those that go with it. Empty when nothing does.
pub fn highlights(code: &Code, path: &str, text: &[u8], offset: usize) -> Vec<Highlight> {
    let source = Source::of_file(path, text);
    if let Some(found) = of_directive(&source, offset) {
        return found;
    }
    let mut offset = offset;
    let word = word_around(text, offset).map(|word| (word.start, &text[word]));
    if let Some((start, word)) = word
        && let Ok(word) = std::str::from_utf8(word)
        && KEYWORDS.contains(&word)
    {
        let words = Words::new(&source);
        let Some(at) = words.at(start) else {
            // In a comment, or in a text.
            return Vec::new();
        };
        if word != "goto" {
            let found = words.group_of(at).into_iter();
            return found.map(|word| Highlight { word, access: None }).collect();
        }
        // Its label.
        let Some(label) = words.list.get(at + 1) else {
            return Vec::new();
        };
        offset = label.start();
    }
    of_name(code, path, &source, offset).unwrap_or_default()
}

fn of_name(code: &Code, path: &str, source: &Source, offset: usize) -> Option<Vec<Highlight>> {
    let search = uses(code, path, source.bytes(), offset)?;
    let project: &Project = search.known.code.project;
    let file = project.find_file(path)?;
    let number = search.files.iter().position(|one| *one == file)?;
    let kinds = search.kinds(project);
    let is_value = search.is_field() || search.is_local() || kinds.contains(&Kind::Variable);
    let words = Words::new(source);
    let found = search.in_file(number).1.list.into_iter();
    // Another word can lead to the same thing: `s_malloc`, for `zmalloc`.
    let found = found.filter(|one| one.through.is_none());
    let found = found.map(|one| {
        let is_written = is_value && words.is_written(one.word.start, one.is_declaration);
        Highlight {
            word: one.word,
            access: match (is_value, is_written, one.is_declaration) {
                (_, true, _) => Some(Access::Write),
                (true, false, false) => Some(Access::Read),
                _ => None,
            },
        }
    });
    Some(found.collect())
}

/// On an `#if`, an `#else` or an `#endif`: all those of the same group.
fn of_directive(source: &Source, offset: usize) -> Option<Vec<Highlight>> {
    let text = source.bytes();
    let line = text[..offset.min(text.len())]
        .rsplit(|byte| *byte == b'\n')
        .next()?;
    if !line.trim_ascii_start().starts_with(b"#") && !text[offset..].starts_with(b"#") {
        return None;
    }
    let directives = Directives::read(source, &source.tokens());
    // `#if`, without its condition.
    let word_of = |start: usize| {
        let after = |start: usize, is_in: fn(&u8) -> bool| {
            start + text[start..].iter().take_while(|byte| is_in(byte)).count()
        };
        let name = after(start + 1, |byte| *byte == b' ' || *byte == b'\t');
        start..after(name, u8::is_ascii_lowercase)
    };
    let mut open: Vec<Vec<Range<usize>>> = Vec::new();
    for directive in &directives.list {
        let word = word_of(directive.start);
        match directive.kind {
            DirectiveKind::Branch(branch) if directives.branch(branch).is_first => {
                open.push(vec![word]);
            }
            DirectiveKind::Branch(_) => open.last_mut()?.push(word),
            DirectiveKind::Endif => {
                let mut group = open.pop()?;
                group.push(word);
                if group
                    .iter()
                    .any(|word| (word.start..=word.end).contains(&offset))
                {
                    let group = group.into_iter();
                    return Some(group.map(|word| Highlight { word, access: None }).collect());
                }
            }
            _ => {}
        }
    }
    None
}

const KEYWORDS: [&str; 12] = [
    "if", "else", "for", "while", "do", "switch", "case", "default", "break", "continue", "return",
    "goto",
];

const ASSIGNMENTS: [&str; 13] = [
    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "++", "--",
];

/// Statements inside each other. More is not code that a person wrote.
const MAX_DEPTH: usize = 300;

/// The words and the signs of a file, without the comments and the directives.
pub struct Words<'s, 'a> {
    source: &'s Source<'a>,
    pub list: Vec<Token>,
}

impl<'s, 'a> Words<'s, 'a> {
    pub fn new(source: &'s Source<'a>) -> Self {
        let mut list = Vec::new();
        let mut is_start = true;
        let mut is_directive = false;
        for token in source.tokens() {
            if token.kind == TokenKind::Newline {
                (is_start, is_directive) = (true, false);
            }
            if !token.kind.is_significant() {
                continue;
            }
            is_directive |= is_start && *source.text(&token) == *b"#";
            is_start = false;
            if !is_directive {
                list.push(token);
            }
        }
        Self { source, list }
    }

    fn at(&self, offset: usize) -> Option<usize> {
        let at = self.list.partition_point(|token| token.start() < offset);
        self.list
            .get(at)
            .is_some_and(|token| token.start() == offset)
            .then_some(at)
    }

    pub fn is(&self, at: usize, texts: &[&str]) -> bool {
        self.list.get(at).is_some_and(|token| {
            let text = self.source.text(token);
            texts.iter().any(|one| *one.as_bytes() == *text)
        })
    }

    fn is_word(&self, at: usize) -> bool {
        self.list
            .get(at)
            .is_some_and(|token| token.kind == TokenKind::Word)
    }

    /// After the bracket that closes the one at this place.
    pub fn after_bracket(&self, open: usize) -> usize {
        let mut depth = 0;
        for at in open..self.list.len() {
            if self.is(at, &["(", "[", "{"]) {
                depth += 1;
            } else if self.is(at, &[")", "]", "}"]) {
                depth -= 1;
            }
            if depth == 0 {
                return at + 1;
            }
        }
        self.list.len()
    }

    /// Whether the variable at this offset gets a value there: `a = 1`, `a++`, or `int a[] = { 1 }`.
    fn is_written(&self, start: usize, is_declaration: bool) -> bool {
        let Some(at) = self.at(start) else {
            return false;
        };
        let mut next = at + 1;
        while is_declaration && self.is(next, &["["]) {
            next = self.after_bracket(next);
        }
        let is_before = at
            .checked_sub(1)
            .is_some_and(|before| self.is(before, &["++", "--"]));
        // `a ++b` is not C, but `x = y; ++a` is.
        let is_followed = self.is(next, &[".", "->", "[", "("]);
        self.is(next, &ASSIGNMENTS) || is_before && !is_followed
    }

    /// The words that go with the keyword at this place.
    fn group_of(&self, keyword: usize) -> Vec<Range<usize>> {
        let mut at = 0;
        while at < self.list.len() {
            if !self.is(at, &["{"]) {
                at += 1;
                continue;
            }
            // `extern "C" {`
            if at
                .checked_sub(1)
                .is_some_and(|before| self.list[before].kind == TokenKind::String)
            {
                at += 1;
                continue;
            }
            let end = self.after_bracket(at);
            if end <= keyword {
                at = end;
                continue;
            }
            let mut finder = Finder {
                words: self,
                groups: vec![Vec::new()],
            };
            finder.statement(at, Inside::default(), 0);
            let group = finder
                .groups
                .into_iter()
                .find(|group| group.contains(&keyword));
            let mut group = group.unwrap_or_else(|| vec![keyword]);
            group.sort();
            let words = group.into_iter().map(|at| &self.list[at]);
            return words.map(|token| token.start()..token.end()).collect();
        }
        Vec::new()
    }
}

/// The groups around a statement, by their number. The first one is the function.
#[derive(Clone, Copy, Default)]
struct Inside {
    /// Where `break` goes out.
    breaks: Option<usize>,
    /// The loop of `continue`.
    continues: Option<usize>,
    /// The `switch` of a `case`.
    switch: Option<usize>,
}

struct Finder<'w, 's, 'a> {
    words: &'w Words<'s, 'a>,
    groups: Vec<Vec<usize>>,
}

impl Finder<'_, '_, '_> {
    fn group(&mut self, first: usize) -> usize {
        self.groups.push(vec![first]);
        self.groups.len() - 1
    }

    fn add(&mut self, group: Option<usize>, word: usize) {
        if let Some(group) = group {
            self.groups[group].push(word);
        }
    }

    /// Reads a statement, and gives the place after it.
    fn statement(&mut self, at: usize, inside: Inside, depth: usize) -> usize {
        let words = self.words;
        if depth > MAX_DEPTH {
            return words.list.len();
        }
        if words.is(at, &["{"]) {
            let end = words.after_bracket(at);
            let mut next = at + 1;
            while next + 1 < end {
                next = self.statement(next, inside, depth + 1).max(next + 1);
            }
            return end;
        }
        let in_loop = |group| Inside {
            breaks: Some(group),
            continues: Some(group),
            ..inside
        };
        let after_test = |at: usize| match words.is(at, &["("]) {
            true => words.after_bracket(at),
            false => at,
        };
        if words.is(at, &["if"]) {
            let group = self.group(at);
            let mut at = at;
            loop {
                let next = self.statement(after_test(at + 1), inside, depth + 1);
                if !words.is(next, &["else"]) {
                    return next;
                }
                self.add(Some(group), next);
                if !words.is(next + 1, &["if"]) {
                    return self.statement(next + 1, inside, depth + 1);
                }
                self.add(Some(group), next + 1);
                at = next + 1;
            }
        }
        if words.is(at, &["for", "while"]) {
            let group = self.group(at);
            return self.statement(after_test(at + 1), in_loop(group), depth + 1);
        }
        if words.is(at, &["do"]) {
            let group = self.group(at);
            let next = self.statement(at + 1, in_loop(group), depth + 1);
            if !words.is(next, &["while"]) {
                return next;
            }
            self.add(Some(group), next);
            return self.rest(after_test(next + 1), inside, depth);
        }
        if words.is(at, &["switch"]) {
            let group = Some(self.group(at));
            let own = Inside {
                breaks: group,
                switch: group,
                ..inside
            };
            return self.statement(after_test(at + 1), own, depth + 1);
        }
        if words.is(at, &["case", "default"]) {
            self.add(inside.switch, at);
            // `case A ? B : C:`
            let mut tests = 0;
            let mut end = at + 1;
            while end < words.list.len() && !words.is(end, &[";", "{", "}"]) {
                if words.is(end, &["?"]) {
                    tests += 1;
                } else if words.is(end, &[":"]) {
                    if tests == 0 {
                        break;
                    }
                    tests -= 1;
                }
                end += 1;
            }
            return end + 1;
        }
        // A label.
        if words.is_word(at) && words.is(at + 1, &[":"]) {
            return at + 2;
        }
        let group = if words.is(at, &["break"]) {
            inside.breaks
        } else if words.is(at, &["continue"]) {
            inside.continues
        } else if words.is(at, &["return"]) {
            Some(0)
        } else {
            None
        };
        self.add(group, at);
        // `list_for_each_entry(a, b, list) { ... }`
        if words.is_word(at) && words.is(at + 1, &["("]) {
            let next = words.after_bracket(at + 1);
            if words.is(next, &["{"]) {
                let group = self.group(at);
                return self.statement(next, in_loop(group), depth + 1);
            }
        }
        self.rest(at, inside, depth)
    }

    /// Until the `;`.
    fn rest(&mut self, mut at: usize, inside: Inside, depth: usize) -> usize {
        let words = self.words;
        while at < words.list.len() {
            if words.is(at, &[";"]) {
                return at + 1;
            }
            if words.is(at, &["}"]) {
                return at;
            }
            // `({ ... })`
            at = match words.is(at, &["{"]) {
                true if words.is(at.wrapping_sub(1), &["("]) => {
                    self.statement(at, inside, depth + 1)
                }
                true => words.after_bracket(at),
                false => at + 1,
            };
        }
        at
    }
}
