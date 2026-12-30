//! The code to show for a declaration.

use std::ops::Range;

use crate::doc::Doc;
use crate::expected::{NUMBERS, QUALIFIERS};
use c_linker::{Kind, Place, Project};
use c_parser::{Source, Token, TokenKind, comment_before, comment_of, comment_text};

/// More lines than this are cut.
const MOST_LINES: usize = 24;

/// A file, and its tokens.
pub struct Text<'c> {
    pub(crate) source: Source<'c>,
    pub(crate) tokens: Vec<Token>,
}

impl<'c> Text<'c> {
    pub fn new(path: &str, code: &'c [u8]) -> Self {
        let source = Source::of_file(path, code);
        let tokens = source.tokens();
        Self { source, tokens }
    }

    pub(crate) fn is(&self, index: usize, texts: &[&str]) -> bool {
        let text = self.source.text(&self.tokens[index]);
        texts.iter().any(|one| *one.as_bytes() == *text)
    }

    /// The tokens that are not spaces nor comments, from an offset.
    pub(crate) fn from(&self, offset: usize) -> impl Iterator<Item = usize> {
        let first = self.tokens.partition_point(|token| token.start() < offset);
        let is_significant = |index: &usize| self.tokens[*index].kind.is_significant();
        (first..self.tokens.len()).filter(is_significant)
    }

    /// The same before an offset, from the last one.
    pub(crate) fn before(&self, offset: usize) -> impl Iterator<Item = usize> {
        let first = self.tokens.partition_point(|token| token.start() < offset);
        let is_significant = |index: &usize| self.tokens[*index].kind.is_significant();
        (0..first).rev().filter(is_significant)
    }

    /// The first token outside brackets, from an offset, that is one of these, or that closes a bracket opened before.
    pub(crate) fn next_of(&self, offset: usize, texts: &[&str]) -> Option<&Token> {
        let mut depth = 0;
        let found = self.from(offset).find(|&index| {
            let is_end = depth == 0 && (self.is(index, texts) || self.is(index, CLOSE));
            if self.is(index, OPEN) {
                depth += 1;
            } else if self.is(index, CLOSE) {
                depth -= 1;
            }
            is_end
        });
        found.map(|index| &self.tokens[index])
    }

    pub(crate) fn string(&self, range: Range<usize>) -> String {
        let bytes = self.source.bytes();
        let end = range.end.min(bytes.len());
        String::from_utf8_lossy(&bytes[range.start.min(end)..end]).into_owned()
    }

    /// Without what is too long, nor the spaces that all the lines have.
    fn shown(&self, range: Range<usize>) -> String {
        let start = range.start;
        let text = self.string(range);
        let bytes = self.source.bytes();
        let line = bytes[..start.min(bytes.len())].iter().rev();
        let own_indent = line
            .take_while(|&&byte| byte == b' ' || byte == b'\t')
            .count();
        let without_indent = |(number, line): (usize, &str)| {
            let is_space = |c: char| c == ' ' || c == '\t';
            let indent = line.len() - line.trim_start_matches(is_space).len();
            let cut = if number == 0 {
                0
            } else {
                own_indent.min(indent)
            };
            line[cut..].trim_end().to_owned()
        };
        let lines = text.trim_end().lines().enumerate();
        let mut shown: Vec<_> = lines.map(without_indent).collect();
        if shown.len() > MOST_LINES {
            // The last line can have the name: `} node_t;`
            let left = MOST_LINES - 2..shown.len() - 1;
            let more = format!("    ... {} more lines", left.len());
            shown.splice(left, [more]);
        }
        shown.join("\n")
    }

    /// The signature of a function, the content of a type, a macro...
    pub fn of_declaration(&self, project: &Project, place: Place) -> String {
        let declared = project.declared(place);
        let range = declared.range();
        match declared.kind {
            Kind::Function => {
                // `int f(a) int a; { }` has some `;` before its code.
                let ends: &[&str] = if declared.is_defined() {
                    &["{"]
                } else {
                    &[";"]
                };
                let end = self.next_of(range.start, ends);
                let end = end.map_or(range.end, |end| end.start().min(range.end));
                self.shown(range.start..end.max(declared.word().end))
            }
            Kind::Variable => self.variable(range),
            Kind::EnumValue => {
                let end = self.next_of(declared.start(), &[","]);
                let end = end.map_or(range.end, Token::start);
                let value = self.string(declared.start()..end).trim_end().to_owned();
                let around = project.places(place.file).filter(|&other| {
                    let other = project.declared(other);
                    other.kind == Kind::Enum && other.range().contains(&declared.start())
                });
                let around = around.min_by_key(|&other| project.declared(other).range().len());
                match around {
                    Some(around) => format!("enum {} {{ {value} }}", project.name_of(around)),
                    None => value,
                }
            }
            Kind::Macro | Kind::Typedef | Kind::Struct | Kind::Union | Kind::Enum => {
                self.shown(range)
            }
        }
    }

    /// The first value of a variable is only shown when it is on the same line.
    fn variable(&self, range: Range<usize>) -> String {
        if !self.string(range.clone()).trim_end().contains('\n') {
            return self.shown(range);
        }
        let end = self.next_of(range.start, &["=", ";"]);
        let end = end.filter(|end| end.start() < range.end);
        self.shown(range.start..end.map_or(range.end, Token::start))
    }

    /// The declaration of a local name: a statement, a parameter, a label, or the `#define` of the parameter of a macro.
    pub fn of_local(&self, start: usize) -> String {
        let bytes = self.source.bytes();
        let is_newline = |token: &&Token| token.kind == TokenKind::Newline;
        let at = self.tokens.partition_point(|token| token.start() < start);
        let line = self.tokens[..at].iter().rev().find(is_newline);
        let line = line.map_or(0, Token::end);
        if self
            .from(line)
            .next()
            .is_some_and(|first| self.is(first, &["#"]))
        {
            let end = self.tokens[at..].iter().find(is_newline);
            return self.shown(line..end.map_or(bytes.len(), Token::start));
        }
        let mut after = self.from(start).skip(1);
        let mut before = self.before(start);
        let is_label = after.next().is_some_and(|index| self.is(index, &[":"]))
            && before
                .next()
                .is_none_or(|index| self.is(index, &[";", "{", "}", ":", ")"]));
        if is_label {
            return self.string(start..self.next_of(start, &[":"]).map_or(start, Token::end));
        }
        self.variable(self.around(start))
    }

    /// The offsets of the statement or of the parameter that declares a name.
    pub fn around(&self, start: usize) -> Range<usize> {
        let bytes = self.source.bytes();
        let mut depth = 0;
        let mut comma = None;
        let mut first = None;
        let mut is_parameter = false;
        for index in self.before(start) {
            if depth == 0 {
                if self.is(index, &[";", "{", "}"]) {
                    break;
                }
                if self.is(index, &["(", "["]) {
                    // `int (*a)(void)`: the parentheses belong to the name.
                    let is_name = first.is_some_and(|first| self.is(first, &["*", "^"]));
                    is_parameter = !is_name;
                    if is_parameter {
                        break;
                    }
                    first = Some(index);
                    continue;
                }
                if self.is(index, &[","]) {
                    comma = comma.or(first);
                }
            }
            if self.is(index, CLOSE) {
                depth += 1;
            } else if self.is(index, OPEN) {
                depth -= 1;
            }
            first = Some(index);
        }
        let mut first = if is_parameter { comma.or(first) } else { first };
        // The lines of an `#if` just before it.
        while let Some(line) = first.filter(|&first| self.is(first, &["#"])) {
            let mut after = self.tokens[line..].iter();
            let end = after.find(|token| token.kind == TokenKind::Newline);
            let next = end.and_then(|end| self.from(end.end()).next());
            first = next.filter(|&next| self.tokens[next].start() <= start);
        }
        let start = first.map_or(start, |first| self.tokens[first].start());
        let ends: &[&str] = if is_parameter { &[",", ";"] } else { &[";"] };
        let end = self.next_of(start, ends).map_or(bytes.len(), Token::start);
        start..end
    }

    /// Where the words that can be the type of what is declared at this offset are: `u32` for `const u32 __user *a`, and
    /// also `__user`. The first ones are the most probable.
    pub fn words_of_type(&self, start: usize) -> Vec<usize> {
        let range = self.around(start);
        let mut found = Vec::new();
        let mut depth = 0;
        for index in self.from(range.start) {
            let token = &self.tokens[index];
            if token.start() >= start {
                break;
            }
            // `__attribute__((packed))`
            if self.is(index, &["("]) {
                depth += 1;
            } else if self.is(index, &[")"]) {
                depth -= 1;
            }
            if depth > 0 || self.is(index, &["(", ")"]) {
                continue;
            }
            if token.kind != TokenKind::Word {
                break;
            }
            let word = self.string(token.start()..token.end());
            if !QUALIFIERS.contains(&&*word) && !NUMBERS.contains(&&*word) {
                found.push(token.start());
            }
        }
        found
    }

    /// The offsets of the braces around a place.
    pub fn braces_around(&self, start: usize) -> Option<Range<usize>> {
        let open = self.bracket_around(start);
        let open = open.filter(|&open| self.is(open, &["{"]))?;
        let close = self.next_of(start, &["}"])?;
        Some(self.tokens[open].start()..close.end())
    }

    /// The first word of each part of `{ a, b = 1 }`, with its offset.
    pub fn words_of_list(&self, range: Range<usize>) -> Vec<(usize, String)> {
        let mut found = Vec::new();
        let mut depth = 0;
        let mut is_first = false;
        for index in self.from(range.start) {
            let token = &self.tokens[index];
            if token.start() >= range.end {
                break;
            }
            if self.is(index, OPEN) {
                depth += 1;
                is_first = depth == 1;
            } else if self.is(index, CLOSE) {
                depth -= 1;
            } else if depth == 1 && self.is(index, &[","]) {
                is_first = true;
            } else if std::mem::take(&mut is_first) && token.kind == TokenKind::Word {
                found.push((token.start(), self.string(token.start()..token.end())));
            }
        }
        found
    }

    /// The comment that describes the code of a range.
    pub fn comment(&self, range: &Range<usize>) -> Option<String> {
        comment_of(&self.source, &self.tokens, range)
    }

    fn comment_at(&self, range: Range<usize>) -> Option<String> {
        comment_text(self.source.bytes().get(range)?)
    }

    /// What the comment of a function says of its parameter at this offset, or the one of a structure of its field.
    pub fn comment_of_part(&self, name: &str, at: usize) -> Option<String> {
        let mut at = at;
        let mut is_first = true;
        while let Some(open) = self.bracket_around(at) {
            // In the code of a function, a name is not a parameter.
            if is_first && !self.is(open, &["(", "{"]) {
                return None;
            }
            is_first = false;
            at = self.tokens[open].start();
            let comment = self.comment_before(&self.around(at));
            let comment = comment.and_then(|range| self.comment_at(range));
            let doc = comment.and_then(|comment| Doc::read(&comment));
            if let Some(text) = doc.as_ref().and_then(|doc| doc.parameter(name)) {
                // It is shown as a documentation comment too.
                return Some(format!("@brief {text}"));
            }
        }
        None
    }

    fn bracket_around(&self, at: usize) -> Option<usize> {
        let mut depth = 0;
        self.before(at).find(|&index| {
            if self.is(index, CLOSE) {
                depth += 1;
            } else if self.is(index, OPEN) {
                depth -= 1;
            }
            depth < 0
        })
    }

    /// Where the comment just before the code of a range is.
    pub fn comment_before(&self, range: &Range<usize>) -> Option<Range<usize>> {
        comment_before(&self.tokens, range)
    }
}

const OPEN: &[&str] = &["(", "[", "{"];
const CLOSE: &[&str] = &[")", "]", "}"];
