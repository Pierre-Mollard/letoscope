//! What can be written at a place of a file, while it is being typed.
//!
//! The code after this place is often broken: a bracket is open, or a semicolon is missing. So only the text before it is
//! read, with an invented name at the place itself, then with what closes the open brackets.

mod around;

pub use around::{OpenCall, OpenSwitch, Other, Purpose, PurposeKind};

use std::ops::Range;

use crate::code::{Bracket, Code, Shape};
use crate::directive::{DirectiveKind, Directives, Macro};
use crate::macros::Macros;
use crate::mark::Mark;
use crate::source::Source;
use crate::token::{Token, TokenKind};
use crate::types::{FieldOf, Types};
use crate::uses::UseKind;

/// The invented name.
pub(crate) const CURSOR: &str = "c_parser_cursor";

/// A place in a file, and what is known there.
#[derive(Debug)]
pub struct Cursor {
    /// The part of the word that is already there. For an `#include`, the part of the path.
    pub word: Range<usize>,
    pub kind: CursorKind,
    /// The local names that can be used there, the last one that is declared first. Nothing for a field, a tag...
    pub locals: Vec<VisibleName>,
    /// What the text before the place says about types.
    pub types: Types,
    pub expected: Expected,
}

/// What a name is, most of the time, at a place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Expected {
    #[default]
    Any,
    /// At the start of a declaration, or for a parameter.
    Type,
    /// After `=`, `return`, an operator...
    Value,
}

/// What can be there.
#[derive(Clone, Debug)]
pub enum CursorKind {
    /// Any name: a variable, a function, a macro, a type...
    Name,
    /// `a->`, or the argument of a macro that expects a field.
    Field(FieldOf),
    /// After `struct`, `union` or `enum`.
    Tag(UseKind),
    /// After `goto`: the labels of the function.
    Label(Vec<Box<str>>),
    /// In an `#if`.
    Condition,
    /// The path of an `#include`.
    Include { is_local: bool },
}

/// A local name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleName {
    pub name: Box<str>,
    /// See [`LocalName::declared`](crate::LocalName::declared).
    pub declared: Vec<usize>,
    pub is_type: bool,
}

/// What the reading of the code finds at the invented name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Around {
    #[default]
    Name,
    /// The name of something new: `int a`.
    New,
    Tag(UseKind),
    Label,
}

/// An open bracket.
#[derive(Clone, Copy)]
struct Open {
    /// The number of its token.
    index: usize,
    shape: Shape,
    /// The braces of a value: `{ 1, 2 }`.
    is_value: bool,
    /// The number of directives before it.
    lines: usize,
    /// Where its content starts, for the code of a function, of an `if`...
    code: Option<usize>,
    /// The same, for the values of a variable outside of the functions.
    list: Option<usize>,
    /// Where `NAME(...)` starts, for `NAME(...) { ... }` outside the functions.
    from: Option<usize>,
}

/// What is open at the end of a text.
#[derive(Default)]
struct Unfinished {
    brackets: Vec<Open>,
    /// For each `#if`, the number of brackets that were open before it.
    conditions: Vec<usize>,
    /// What is inside the blocks that are closed, as offsets: the names that they declare are not known after them.
    closed: Vec<Range<usize>>,
    /// What is inside the lists of values outside of the functions.
    lists: Vec<Range<usize>>,
}

/// Whether these parentheses are in `struct __attribute__((packed)) {`, and not after the name of a function. When it
/// isn't sure, it can be.
fn is_structure(code: Code, round: usize) -> bool {
    let before = (0..round).rev();
    let mut before = before.filter(|&index| code.tokens[index].kind.is_significant());
    let mut before = before.by_ref().take(3);
    before.any(|index| code.mark(index) == Mark::Tag || code.is(index, ")"))
}

/// `DECLARE(a) { int b; };` is probably not a function.
fn is_before_semicolon(code: Code, close: usize) -> bool {
    let mut after = close + 1..code.tokens.len();
    let next = after.find(|&index| code.tokens[index].kind.is_significant());
    next.is_some_and(|next| code.is(next, ";"))
}

/// What is inside some braces that are closed.
pub struct Block {
    pub range: Range<usize>,
    /// The values of a variable outside of the functions: `a = { ... }`. Otherwise, it is code.
    pub is_list: bool,
}

/// The blocks of code that are closed, the ones of the functions most of the time, and the lists of values outside of them. Those
/// that share something with an `#if` are left out.
pub(crate) fn closed_blocks(source: &Source) -> Vec<Block> {
    let tokens = source.tokens();
    let directives = Directives::read(source, &tokens);
    let tokens = &tokens;
    let read = Unfinished::read(Code { source, tokens }, &directives);
    let block = |is_list| move |range| Block { range, is_list };
    let code = read.closed.into_iter().map(block(false));
    code.chain(read.lists.into_iter().map(block(true)))
        .collect()
}

impl Unfinished {
    fn read(code: Code, directives: &Directives) -> Self {
        let mut lines = directives.list.iter().peekable();
        let mut open: Vec<Open> = Vec::new();
        // All the sides of an `#if` start from the same brackets.
        let mut before: Vec<Vec<Open>> = Vec::new();
        let mut closed: Vec<Range<usize>> = Vec::new();
        let mut lists = Vec::new();
        // The number of directives, without the `#if ... #endif` that are whole.
        let mut count = 0;
        // For each `#if` that is open: this number, and whether it has another directive, or a bracket that isn't closed with it.
        let mut whole: Vec<(usize, bool)> = Vec::new();
        let changes = |before: &[Open], open: &[Open], whole: &mut [(usize, bool)]| {
            let is_same = |(one, other): (&Open, &Open)| one.index == other.index;
            if before.len() != open.len() || !before.iter().zip(open).all(is_same) {
                whole.iter_mut().for_each(|one| one.1 = true);
            }
        };
        let mut index = 0;
        let mut previous = None;
        // The parenthesis that opens the last ones that are closed.
        let mut last_round = 0;
        // Outside the brackets, the first token since the last `;` or `}`, and the number of directives before it.
        let mut first: Option<(usize, usize)> = None;
        while index < code.tokens.len() {
            let start = code.tokens[index].start();
            if let Some(line) = lines.next_if(|line| line.start <= start) {
                count += 1;
                let mut words = code.tokens[index..].iter();
                let word = words.find(|one| one.kind == TokenKind::Word);
                let is_if = word.is_some_and(|word| code.source.text(word).starts_with(b"if"));
                match &line.kind {
                    DirectiveKind::Branch(_) if is_if => {
                        before.push(open.clone());
                        whole.push((count - 1, false));
                    }
                    DirectiveKind::Branch(_) => {
                        if let Some(before) = before.last() {
                            changes(before, &open, &mut whole);
                            open.clone_from(before);
                        }
                    }
                    DirectiveKind::Endif => {
                        if let Some(before) = before.pop() {
                            changes(&before, &open, &mut whole);
                        }
                        if let Some((start, false)) = whole.pop() {
                            count = start;
                        }
                    }
                    _ => whole.iter_mut().for_each(|one| one.1 = true),
                }
                while index < code.tokens.len() && code.tokens[index].start() < line.end {
                    index += 1;
                }
                continue;
            }
            match code.bracket(index) {
                Some(Bracket::Open(shape)) => {
                    let is_after = |marks: &[&str]| {
                        previous.is_some_and(|index| marks.iter().any(|mark| code.is(index, mark)))
                    };
                    let is_in_value = open.last().is_some_and(|last| last.is_value);
                    let is_code = shape == Shape::Curly
                        && is_after(&[")"])
                        && !is_structure(code, last_round);
                    // `SYSCALL_DEFINE2(name, ...) { ... }`: nothing after it needs to know what it declares.
                    let macros = first.filter(|&(first, lines)| {
                        let mut between = first + 1..last_round;
                        let is_alone = !between.any(|at| code.tokens[at].kind.is_significant());
                        open.is_empty() && is_alone && lines == count && code.is_word(first)
                    });
                    let from = macros
                        .filter(|_| is_code)
                        .map(|(at, _)| code.tokens[at].start());
                    open.push(Open {
                        index,
                        shape,
                        is_value: shape == Shape::Curly
                            && (is_in_value || is_after(&["=", ",", "("])),
                        lines: count,
                        code: is_code.then(|| code.tokens[index].end()),
                        list: (open.is_empty() && shape == Shape::Curly && is_after(&["="]))
                            .then(|| code.tokens[index].end()),
                        from,
                    });
                }
                Some(Bracket::Close(shape)) => {
                    if let Some(at) = open.iter().rposition(|one| one.shape == shape) {
                        let one = open[at];
                        open.truncate(at);
                        if shape == Shape::Round {
                            last_round = one.index;
                        }
                        if let Some(start) = one.list.filter(|_| one.lines == count) {
                            lists.push(start..code.tokens[index].start());
                        }
                        // The sides of an `#if` can share a block.
                        if let Some(start) = one.code.filter(|_| one.lines == count)
                            && !is_before_semicolon(code, index)
                        {
                            let inside = match one.from {
                                Some(from) => from..code.tokens[index].end(),
                                None => start..code.tokens[index].start(),
                            };
                            while closed.last().is_some_and(|last| last.start > inside.start) {
                                closed.pop();
                            }
                            closed.push(inside);
                        }
                    }
                }
                None => {}
            }
            if code.tokens[index].kind.is_significant() {
                previous = Some(index);
                let is_end = code.is(index, ";") || code.is(index, "}");
                if open.is_empty() && is_end {
                    first = None;
                } else if first.is_none() {
                    first = Some((index, count));
                }
            }
            index += 1;
        }
        Self {
            brackets: open,
            conditions: before.iter().map(Vec::len).collect(),
            closed,
            lists,
        }
    }

    /// What closes all of it, after a name.
    fn end(&self) -> String {
        let mut end = String::new();
        let mut needs_semicolon = true;
        let mut conditions = self.conditions.iter().rev().peekable();
        for (number, one) in self.brackets.iter().enumerate().rev() {
            while conditions.next_if(|&&before| before > number).is_some() {
                end += "\n#endif\n";
            }
            match one.shape {
                Shape::Round => end.push(')'),
                Shape::Square => end.push(']'),
                Shape::Curly if one.is_value => end.push('}'),
                Shape::Curly => {
                    end += if std::mem::take(&mut needs_semicolon) {
                        ";}"
                    } else {
                        "}"
                    };
                }
            }
        }
        for _ in conditions {
            end += "\n#endif\n";
        }
        end.push_str(";\n");
        end
    }
}

impl Cursor {
    /// `None` where nothing can be proposed: in a comment, a text or a number, or for the name of something new. The other
    /// parameters are those of [`CFile::read_with`](crate::CFile::read_with).
    pub fn read(bytes: &[u8], offset: usize, path: &str, macros: &Macros) -> Option<Self> {
        let before = bytes.get(..offset)?;
        let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_' || !byte.is_ascii();
        let length = before.iter().rev().take_while(|byte| is_word(byte)).count();
        let word = offset - length..offset;
        if let Some(found) = Self::in_include(before) {
            return Some(found);
        }
        if before[word.clone()].first().is_some_and(u8::is_ascii_digit) {
            return None;
        }
        let mut text = before[..word.start].to_vec();
        text.extend(CURSOR.as_bytes());
        // An open comment or an open text swallows the name.
        let source = Source::new(&text);
        let tokens = source.tokens();
        let last = tokens.last()?;
        if last.kind != TokenKind::Word || last.start() != word.start {
            return None;
        }
        let directives = Directives::read(&source, &tokens);
        let code = Code {
            source: &source,
            tokens: &tokens,
        };
        let line = directives
            .list
            .last()
            .filter(|line| line.end >= word.start && line.start < word.start);
        if let Some(line) = line {
            return Self::in_directive(code, &line.kind, word);
        }
        let unfinished = Unfinished::read(code, &directives);
        let labels = || labels(bytes, &tokens, &unfinished);
        let mut whole = [&text, unfinished.end().as_bytes()].concat();
        // Most of a file is the code of its other functions: it would take nearly all the time.
        for range in &unfinished.closed {
            whole[range.clone()].fill(b' ');
        }
        let source = Source::new(&whole);
        let (mut types, found) = Types::read_locals(&source, path, macros);
        let at = found.cursor.unwrap_or_default();
        let expected = at.expected;
        let names = at
            .names
            .into_iter()
            .map(|(name, set, is_type)| VisibleName {
                name,
                declared: found.sets[set as usize].clone(),
                is_type,
            });
        let names = || names.collect();
        let field = types
            .fields
            .iter()
            .position(|one| one.name.start() == word.start);
        let (kind, locals) = match (field, at.around) {
            (Some(number), _) => {
                let of = types.fields.swap_remove(number).of;
                // `offsetof(struct a, b)`: a macro can also expect a value there.
                let locals = if matches!(of, FieldOf::Value(_)) {
                    Vec::new()
                } else {
                    names()
                };
                (CursorKind::Field(of), locals)
            }
            (None, _) if is_after_access(code) => (
                CursorKind::Field(FieldOf::Value(crate::Expression::Unknown)),
                Vec::new(),
            ),
            (None, Around::New) => return None,
            (None, Around::Tag(kind)) => (CursorKind::Tag(kind), Vec::new()),
            (None, Around::Label) => (CursorKind::Label(labels()), Vec::new()),
            (None, Around::Name) => (CursorKind::Name, names()),
        };
        Some(Self {
            word,
            kind,
            locals,
            types,
            expected,
        })
    }

    fn alone(word: Range<usize>, kind: CursorKind, locals: Vec<VisibleName>) -> Self {
        Self {
            word,
            kind,
            locals,
            types: Types::default(),
            expected: Expected::Any,
        }
    }

    /// `#include <sys/`
    fn in_include(before: &[u8]) -> Option<Self> {
        let start = before
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |end| end + 1);
        let line = before[start..]
            .trim_ascii_start()
            .strip_prefix(b"#")?
            .trim_ascii_start();
        let line = line.strip_prefix(b"include")?;
        let line = line
            .strip_prefix(b"_next")
            .unwrap_or(line)
            .trim_ascii_start();
        let (&open, path) = line.split_first()?;
        let is_open =
            matches!(open, b'<' | b'"') && !path.iter().any(|byte| matches!(byte, b'>' | b'"'));
        let word = before.len() - path.len()..before.len();
        let is_local = open == b'"';
        is_open.then(|| Self::alone(word, CursorKind::Include { is_local }, Vec::new()))
    }

    fn in_directive(code: Code, line: &DirectiveKind, word: Range<usize>) -> Option<Self> {
        match line {
            DirectiveKind::Branch(_) => Some(Self::alone(word, CursorKind::Condition, Vec::new())),
            // The name of the macro itself is new.
            DirectiveKind::Define(defined) if !defined.body.is_empty() => Some(Self::alone(
                word,
                CursorKind::Name,
                parameters(code, defined),
            )),
            _ => None,
        }
    }
}

fn parameters(code: Code, defined: &Macro) -> Vec<VisibleName> {
    let parameters = defined.parameters.iter().flatten();
    let parameters = parameters.map(|token| VisibleName {
        name: String::from_utf8_lossy(&code.source.text(token)).into(),
        declared: vec![token.start()],
        is_type: false,
    });
    parameters.collect()
}

/// Whether there is a `.` or a `->` before the last word.
fn is_after_access(code: Code) -> bool {
    let mut before = (0..code.tokens.len() - 1).rev();
    let last = before.find(|&index| code.tokens[index].kind.is_significant());
    last.is_some_and(|index| code.mark(index) == Mark::Access)
}

/// The labels of the function around the end of these tokens, in the whole text: they can be used before they are there.
fn labels(bytes: &[u8], tokens: &[Token], unfinished: &Unfinished) -> Vec<Box<str>> {
    // Not the one of `extern "C" {`.
    let is_function = |one: &&Open| {
        let mut before = tokens[..one.index].iter().rev();
        let last = before.find(|token| token.kind.is_significant());
        one.shape == Shape::Curly && last.is_none_or(|last| last.kind != TokenKind::String)
    };
    let Some(open) = unfinished.brackets.iter().find(is_function) else {
        return Vec::new();
    };
    let start = tokens[open.index].start();
    let source = Source::new(&bytes[start..]);
    let tokens = source.tokens();
    let code = Code {
        source: &source,
        tokens: &tokens,
    };
    let is_there = |index: &usize| tokens[*index].kind.is_significant();
    let indexes: Vec<usize> = (0..tokens.len()).filter(is_there).collect();
    let mut found: Vec<Box<str>> = Vec::new();
    let mut depth = 0;
    for around in indexes.windows(3) {
        match code.bracket(around[0]) {
            Some(Bracket::Open(Shape::Curly)) => depth += 1,
            Some(Bracket::Close(Shape::Curly)) => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        let is_start = [";", "{", "}", ":"]
            .iter()
            .any(|mark| code.is(around[0], mark));
        let is_name = code.is_word(around[1]) && code.mark(around[1]) == Mark::None;
        if is_start && is_name && code.is(around[2], ":") {
            let name = code.string(around[1]).into();
            if !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found
}
