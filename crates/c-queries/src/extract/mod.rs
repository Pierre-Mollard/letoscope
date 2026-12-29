//! Puts some code in a variable or in a function of its own.
//!
//! It is only offered when the program does the same thing after it, as far as the text can say it.

mod function;
mod kinds;
mod variable;

use std::ops::Range;

use c_linker::{Declared, Kind, Project};
use c_parser::{Condition, Directives, Locals, Source, Token, TokenKind};

use crate::Code;

pub use function::extract_function;
pub use variable::extract_variable;

/// A change of one file, with a new name in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extracted {
    /// `extracted`
    pub name: String,
    /// In order.
    pub edits: Vec<(Range<usize>, String)>,
    /// Where the new name is after the change, to give it a better one: the offset in the new text.
    pub at: usize,
}

type Word = (Range<usize>, String, TokenKind);

/// A selection, inside a function.
struct Selected<'s, 'p> {
    code: &'s Code<'p>,
    path: &'s str,
    text: &'s [u8],
    /// The function around it.
    function: &'p Declared,
    /// The words of the function, from its name.
    words: Vec<Word>,
    /// The numbers of the words that are selected.
    range: Range<usize>,
    locals: Locals,
    /// The conditions of the `#if`s that are around it, inside the function.
    conditions: Vec<Condition>,
}

impl<'s, 'p> Selected<'s, 'p> {
    /// `None` when the selection isn't whole words inside the body of a function.
    fn new(
        code: &'s Code<'p>,
        path: &'s str,
        text: &'s [u8],
        selected: Range<usize>,
    ) -> Option<Self> {
        let project: &'p Project = code.project;
        let file = project
            .find_file(path)
            .filter(|&file| project.has_text(file, text))?;
        let part = text.get(selected.clone())?;
        let start = selected.start + (part.len() - part.trim_ascii_start().len());
        let end = selected.end - (part.len() - part.trim_ascii_end().len());
        if start >= end {
            return None;
        }
        let mut places = project.places(file).map(|place| project.declared(place));
        let function = places.find(|one| {
            let range = one.range();
            one.kind == Kind::Function
                && one.is_defined()
                && range.contains(&start)
                && end <= range.end
        })?;
        let source = Source::of_file(path, text);
        let tokens = source.tokens();
        let mut words = kinds::words_in(
            &source,
            &tokens,
            &(function.word().start..function.range().end),
        );
        // A line of the preprocessor is only one word: `#`.
        let directives = Directives::read(&source, &tokens);
        let mut lines = directives
            .list
            .iter()
            .map(|one| one.start..one.end)
            .peekable();
        words.retain(|(word, ..)| {
            while lines.next_if(|line| line.end <= word.start).is_some() {}
            lines
                .peek()
                .is_none_or(|line| !line.contains(&word.start) || word.start == line.start)
        });
        let first = words.iter().position(|(word, ..)| word.start == start)?;
        let last = words.iter().position(|(word, ..)| word.end == end)?;
        let body = words.iter().position(|(_, word, _)| word == "{")?;
        // Not the name, nor the parameters, nor the last brace.
        let is_inside = first > body && last + 1 < words.len();
        let mut conditions = Vec::new();
        let mut next = directives.branch_at(start);
        while let Some(id) =
            next.filter(|&id| directives.branch(id).content.start > function.range().start)
        {
            conditions.push(directives.branch(id).condition.clone());
            next = directives.branch(id).parent;
        }
        is_inside.then(|| Self {
            conditions,
            locals: Locals::read(&source, path, project.macros()),
            code,
            path,
            text,
            function,
            words,
            range: first..last + 1,
        })
    }

    fn word(&self, at: usize) -> &str {
        self.words.get(at).map_or("", |(_, word, _)| word)
    }

    /// Whether the brackets of some words match.
    fn is_closed(&self, range: Range<usize>) -> bool {
        let mut open = Vec::new();
        for at in range {
            match self.word(at) {
                "(" | "[" | "{" => open.push(self.word(at)),
                close @ (")" | "]" | "}") => {
                    let is_it = matches!(
                        (open.pop(), close),
                        (Some("("), ")") | (Some("["), "]") | (Some("{"), "}")
                    );
                    if !is_it {
                        return false;
                    }
                }
                _ => {}
            }
        }
        open.is_empty()
    }

    /// The lines of the preprocessor are not words of the function.
    fn has_directive(&self, range: Range<usize>) -> bool {
        range.clone().any(|at| self.word(at) == "#")
    }

    /// Where the local name at a word is declared. `None` when it isn't local.
    fn declared(&self, at: usize) -> Option<&[usize]> {
        let (word, _, kind) = self.words.get(at)?;
        if *kind != TokenKind::Word || matches!(self.word(at.checked_sub(1)?), "." | "->") {
            return None;
        }
        self.locals.at(word.start).map(|one| &one.declared[..])
    }

    /// Whether a variable of the function has the name of a type: `list *list`.
    fn is_hidden(&self, kind: &kinds::Kind) -> bool {
        (0..self.words.len()).any(|at| self.word(at) == kind.base && self.declared(at).is_some())
    }

    /// A name that is nowhere in the project.
    fn free_name(&self) -> String {
        let is_free = |name: &String| {
            let is_there = self.words.iter().any(|(_, word, _)| word == name);
            let known = self.code.project.find_name(name);
            let is_used = |name| {
                !self.code.project.declared_as(name).is_empty()
                    || !self.code.project.used_in(name).is_empty()
            };
            !is_there && !known.is_some_and(is_used)
        };
        let mut names = (1..).map(|number| {
            if number == 1 {
                "extracted".into()
            } else {
                format!("extracted{number}")
            }
        });
        names.find(is_free).expect("there is no end")
    }

    /// The spaces at the start of the line of an offset.
    fn indent(&self, at: usize) -> String {
        let start = self.line_start(at);
        let spaces = self.text[start..]
            .iter()
            .take_while(|byte| matches!(byte, b' ' | b'\t'));
        String::from_utf8_lossy(&self.text[start..start + spaces.count()]).into_owned()
    }

    fn line_start(&self, at: usize) -> usize {
        self.text[..at]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1)
    }

    /// Whether something in the words can't be moved: assembly, or the arguments of `...`.
    fn is_strange(&self, range: Range<usize>) -> bool {
        const STRANGE: [&str; 9] = [
            "asm", "__asm__", "__asm", "va_start", "va_arg", "va_end", "va_copy", "alloca",
            "setjmp",
        ];
        range.clone().any(|at| STRANGE.contains(&self.word(at)))
    }

    /// The number of the bracket that opens what closes there, or the other way.
    fn pair(&self, at: usize) -> Option<usize> {
        let is_open = matches!(self.word(at), "(" | "[" | "{");
        let mut depth = 0i32;
        let mut step = |at: usize| {
            match self.word(at) {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                _ => {}
            }
            depth == 0
        };
        match is_open {
            true => (at..self.words.len()).find(|&at| step(at)),
            false => (0..=at).rev().find(|&at| step(at)),
        }
    }

    /// The bracket around a word, when it is not the one of a block.
    fn bracket(&self, at: usize) -> Option<usize> {
        let mut depth = 0;
        for before in (0..at).rev() {
            match self.word(before) {
                ")" | "]" | "}" => depth += 1,
                "(" | "[" | "{" if depth > 0 => depth -= 1,
                "{" => return self.is_value(before).then_some(before),
                "(" | "[" => return Some(before),
                _ => {}
            }
        }
        None
    }

    /// Where the statement that contains a word starts.
    fn statement(&self, at: usize) -> usize {
        let mut start = at;
        while let Some(open) = self.bracket(start) {
            start = open;
        }
        while start > 0 {
            match self.word(start - 1) {
                ")" | "]" => match self.pair(start - 1) {
                    // `if (a) b = c;`: the statement starts at the `b`.
                    Some(open) if self.is_control(open) && self.word(start - 1) == ")" => {
                        return start;
                    }
                    Some(open) => start = open,
                    None => return start,
                },
                "}" => {
                    // `= { 1, 2 }` is a part of it, and a block isn't.
                    match self.pair(start - 1).filter(|&open| self.is_value(open)) {
                        Some(open) => start = open,
                        None => return start,
                    }
                }
                ";" | "{" | "else" | "do" | "#" => return start,
                // A label, or `case 1:`, but not `a ? b : c`.
                ":" if !self.is_choice(start - 1) => return start,
                _ => start -= 1,
            }
        }
        start
    }

    /// The word before another one, whatever the lines of the preprocessor between them.
    fn before(&self, at: usize) -> &str {
        let mut before = (0..at).rev().map(|at| self.word(at));
        before.find(|word| *word != "#").unwrap_or_default()
    }

    /// Whether the parenthesis at a word is the one of `if`, `for`, `while` or `switch`.
    fn is_control(&self, open: usize) -> bool {
        let before = open.checked_sub(1).map_or("", |before| self.word(before));
        matches!(before, "if" | "for" | "while" | "switch")
            || before.contains("for_each")
            || before.ends_with("FOREACH")
    }

    /// Whether a brace is a list of values: `= { 1, { 2 } }`, or `(struct a){ 1 }`.
    fn is_value(&self, open: usize) -> bool {
        let Some(before) = open.checked_sub(1) else {
            return false;
        };
        match self.word(before) {
            "=" | "," | "]" => true,
            // `{ {`: the same as the one around it.
            "{" => self.is_value(before),
            ")" => {
                let start = self.pair(before).and_then(|open| open.checked_sub(1));
                let word = start.map_or("", |at| self.word(at));
                let is_name = word.starts_with(|one: char| one.is_alphabetic() || one == '_');
                !is_name || matches!(word, "return" | "sizeof")
            }
            _ => false,
        }
    }

    /// Whether the `:` at a word has a `?` before it in the same statement.
    fn is_choice(&self, at: usize) -> bool {
        let mut depth = 0;
        for before in (0..at).rev() {
            match self.word(before) {
                ")" | "]" | "}" => depth += 1,
                "(" | "[" | "{" if depth == 0 => return false,
                "(" | "[" | "{" => depth -= 1,
                ";" if depth == 0 => return false,
                "?" if depth == 0 => return true,
                _ => {}
            }
        }
        false
    }
}

/// The words of a token list that only a comment or a line of the preprocessor separates are still next to each other.
fn has_comment(tokens: &[Token], range: &Range<usize>) -> bool {
    tokens.iter().any(|token| {
        let is_comment = matches!(token.kind, TokenKind::LineComment | TokenKind::BlockComment);
        is_comment && range.contains(&token.start())
    })
}
