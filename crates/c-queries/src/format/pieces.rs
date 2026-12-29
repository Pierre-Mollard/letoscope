//! The code cut into pieces, with what each one is: a `*` can be a pointer or a multiplication.

use std::ops::Range;

use c_parser::{Directives, Source, TokenKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Word,
    Number,
    /// A string or a character.
    Text,
    Symbol,
    Comment,
    /// A whole line of the preprocessor: it stays as it is.
    Directive,
}

/// What a symbol is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Nothing special, or not known.
    None,
    /// Between two values.
    Binary,
    /// Before a value: `-a`, `*a`.
    Unary,
    /// After a value: `a++`.
    After,
    /// `int *a`
    Pointer,
    /// The parenthesis that ends a cast.
    Cast,
}

#[derive(Clone, Debug)]
pub struct Piece {
    pub range: Range<usize>,
    pub kind: Kind,
    pub role: Role,
    /// How many line ends are before it.
    pub breaks: usize,
    /// Its column in the file.
    pub column: usize,
    /// The other bracket.
    pub pair: Option<usize>,
    /// The whole name of a type, or a part of it: `unsigned`, `foo_t`.
    pub is_type: bool,
}

pub struct Pieces<'t> {
    pub text: &'t [u8],
    pub list: Vec<Piece>,
}

const TYPES: [&[u8]; 17] = [
    b"void",
    b"char",
    b"short",
    b"int",
    b"long",
    b"float",
    b"double",
    b"signed",
    b"unsigned",
    b"_Bool",
    b"bool",
    b"const",
    b"volatile",
    b"struct",
    b"union",
    b"enum",
    b"restrict",
];

/// What can be before a value, and is not one.
const BEFORE_VALUE: [&[u8]; 8] = [
    b"return", b"case", b"else", b"do", b"goto", b"sizeof", b"typeof", b"in",
];

/// How far the start of a declaration is searched.
const MOST_BEFORE: usize = 40;

/// The column after some text, from another column.
pub fn column_after(text: &[u8], mut column: usize, tab: usize) -> usize {
    for letter in String::from_utf8_lossy(text).chars() {
        column = match letter {
            '\n' => 0,
            '\t' => (column / tab + 1) * tab,
            _ => column + 1,
        };
    }
    column
}

pub fn strength(operator: &[u8]) -> Option<u8> {
    Some(match operator {
        b"||" => 1,
        b"&&" => 2,
        b"|" => 3,
        b"^" => 4,
        b"&" => 5,
        b"==" | b"!=" => 6,
        b"<" | b">" | b"<=" | b">=" => 7,
        b"<<" | b">>" => 8,
        b"+" | b"-" => 9,
        b"*" | b"/" | b"%" => 10,
        _ => return None,
    })
}

pub fn is_assignment(symbol: &[u8]) -> bool {
    symbol.last() == Some(&b'=') && !matches!(symbol, b"==" | b"!=" | b"<=" | b">=")
}

impl<'t> Pieces<'t> {
    pub fn read(path: &str, text: &'t [u8], tab: usize, is_type: &dyn Fn(&str) -> bool) -> Self {
        let source = Source::of_file(path, text);
        let tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let mut directives = directives.list.iter().peekable();
        let mut list: Vec<Piece> = Vec::new();
        let (mut last, mut column) = (0, 0);
        let mut add = |range: Range<usize>, kind: Kind| {
            let before = &text[last..range.start];
            let start = column_after(before, column, tab);
            let is_type = kind == Kind::Word && {
                let word = &text[range.clone()];
                TYPES.contains(&word)
                    || word.ends_with(b"_t")
                    || is_type(&String::from_utf8_lossy(word))
            };
            list.push(Piece {
                kind,
                role: Role::None,
                breaks: before.iter().filter(|byte| **byte == b'\n').count(),
                column: start,
                pair: None,
                is_type,
                range: range.clone(),
            });
            column = column_after(&text[range.clone()], start, tab);
            last = range.end;
        };
        let mut end = 0;
        for token in &tokens {
            while let Some(directive) = directives.next_if(|one| one.start <= token.start()) {
                add(directive.start..directive.end, Kind::Directive);
                end = directive.end;
            }
            if token.start() < end {
                continue;
            }
            let kind = match token.kind {
                TokenKind::Word => Kind::Word,
                TokenKind::Number => Kind::Number,
                TokenKind::LineComment | TokenKind::BlockComment => Kind::Comment,
                TokenKind::Symbol => Kind::Symbol,
                _ if token.kind.is_significant() => Kind::Text,
                _ => continue,
            };
            add(token.start()..token.end(), kind);
        }
        let mut found = Self { text, list };
        found.match_brackets();
        found.find_roles();
        found
    }

    pub fn get(&self, at: usize) -> &'t [u8] {
        self.list
            .get(at)
            .map_or(b"", |piece| &self.text[piece.range.clone()])
    }

    /// The piece before another one, without the comments. `None` after a line of the preprocessor.
    pub fn before(&self, at: usize) -> Option<usize> {
        let mut all = (0..at).rev();
        let found = all.find(|&at| self.list[at].kind != Kind::Comment)?;
        (self.list[found].kind != Kind::Directive).then_some(found)
    }

    /// The piece of code before another one, even on another side of an `#if`.
    fn code_before(&self, at: usize) -> Option<usize> {
        let mut all = (0..at).rev();
        all.find(|&at| !matches!(self.list[at].kind, Kind::Comment | Kind::Directive))
    }

    pub fn after(&self, at: usize) -> Option<usize> {
        let mut all = at + 1..self.list.len();
        let is_code = |at: &usize| !matches!(self.list[*at].kind, Kind::Comment | Kind::Directive);
        all.find(is_code)
    }

    pub fn is_word(&self, at: usize) -> bool {
        self.list
            .get(at)
            .is_some_and(|piece| piece.kind == Kind::Word)
    }

    fn match_brackets(&mut self) {
        let mut open: Vec<usize> = Vec::new();
        for at in 0..self.list.len() {
            if self.list[at].kind != Kind::Symbol {
                continue;
            }
            let other: &[u8] = match self.get(at) {
                b"(" | b"[" | b"{" => {
                    open.push(at);
                    continue;
                }
                b")" => b"(",
                b"]" => b"[",
                b"}" => b"{",
                _ => continue,
            };
            // Another side of an `#if` can have opened it.
            if let Some(&last) = open.last()
                && self.get(last) == other
            {
                open.pop();
                self.list[at].pair = Some(last);
                self.list[last].pair = Some(at);
            }
        }
    }

    fn find_roles(&mut self) {
        // Whether each brace that is open is the body of a function or a value. Outside of them, there are only declarations.
        let mut braces: Vec<bool> = Vec::new();
        let mut has_value = false;
        // `[` that are open.
        let mut squares = 0;
        for at in 0..self.list.len() {
            if self.list[at].kind != Kind::Symbol {
                continue;
            }
            let is_declaration = !has_value && squares == 0 && !braces.contains(&true);
            let is_number = |at: usize| self.list[at].kind == Kind::Number;
            let role = match self.get(at) {
                b"{" => {
                    braces.push(!self.is_declaration_brace(at));
                    Role::None
                }
                b"}" => {
                    braces.pop();
                    Role::None
                }
                b";" => {
                    has_value = false;
                    Role::None
                }
                b"=" => {
                    has_value = true;
                    Role::Binary
                }
                b"[" | b"]" => {
                    squares = if self.get(at) == b"[" { squares + 1 } else { 0 };
                    Role::None
                }
                b"*" if is_declaration && !self.code_before(at).is_some_and(is_number) => {
                    Role::Pointer
                }
                b"&&" => {
                    let before = self
                        .code_before(at)
                        .map_or(&b""[..], |before| self.get(before));
                    match before {
                        // The address of a label.
                        b"=" | b"," | b"{" | b"(" => Role::Unary,
                        _ => Role::Binary,
                    }
                }
                b")" if self.is_cast(at) => Role::Cast,
                b"++" | b"--" => match self.has_value_before(at) {
                    true => Role::After,
                    false => Role::Unary,
                },
                b"!" | b"~" => Role::Unary,
                b"*" => self.star(at),
                b"&" | b"+" | b"-" => match self.has_value_before(at) {
                    true => Role::Binary,
                    false => Role::Unary,
                },
                symbol if strength(symbol).is_some() || is_assignment(symbol) => Role::Binary,
                _ => Role::None,
            };
            self.list[at].role = role;
        }
    }

    /// `struct a {`, `extern "C" {`
    fn is_declaration_brace(&self, at: usize) -> bool {
        let start = (0..at).rev().take(MOST_BEFORE).find(|&at| {
            self.list[at].kind == Kind::Symbol
                && matches!(self.get(at), b";" | b"{" | b"}" | b")" | b"=")
        });
        let mut words = start.map_or(0, |start| start + 1)..at;
        words.any(|at| matches!(self.get(at), b"struct" | b"union" | b"extern"))
    }

    fn has_value_before(&self, at: usize) -> bool {
        let Some(before) = self.code_before(at) else {
            return false;
        };
        let piece = &self.list[before];
        match piece.kind {
            Kind::Word => !BEFORE_VALUE.contains(&self.get(before)),
            Kind::Number | Kind::Text => true,
            _ => match self.get(before) {
                b")" => piece.role != Role::Cast && !self.is_header(before),
                b"]" => true,
                b"++" | b"--" => piece.role == Role::After,
                _ => false,
            },
        }
    }

    /// Whether this parenthesis ends the one of an `if`.
    fn is_header(&self, close: usize) -> bool {
        let word = self.list[close].pair.and_then(|open| self.before(open));
        word.is_some_and(|word| matches!(self.get(word), b"if" | b"while" | b"for" | b"switch"))
    }

    fn star(&self, at: usize) -> Role {
        let Some(before) = self.before(at) else {
            return Role::Unary;
        };
        if self.get(before) == b"*" {
            return match self.list[before].role {
                Role::Pointer => Role::Pointer,
                _ => Role::Unary,
            };
        }
        if !self.has_value_before(at) {
            return Role::Unary;
        }
        if !self.is_word(before) {
            let word = self.list[before].pair.and_then(|open| self.before(open));
            let is_type = word.is_some_and(|word| {
                matches!(
                    self.get(word),
                    b"typeof" | b"__typeof__" | b"__attribute__" | b"_Atomic"
                )
            });
            return if is_type { Role::Pointer } else { Role::Binary };
        }
        if self.list[before].is_type {
            return Role::Pointer;
        }
        // Two names in a row are never a value: `struct foo *a`, `foo __iomem *a`.
        let first = self.before(before);
        if first.is_some_and(|first| {
            (self.is_word(first) && !BEFORE_VALUE.contains(&self.get(first)))
                || self.list[first].role == Role::Pointer
        }) {
            return Role::Pointer;
        }
        // `foo *a;` alone is not a multiplication.
        let is_start = first.is_none_or(|first| matches!(self.get(first), b";" | b"{" | b"}"));
        let mut name = self.after(at);
        while let Some(next) = name.filter(|&next| matches!(self.get(next), b"*" | b"const")) {
            name = self.after(next);
        }
        let is_name = name.is_some_and(|name| self.is_word(name));
        let end = name.and_then(|name| self.after(name));
        let is_end =
            end.is_some_and(|end| matches!(self.get(end), b";" | b"=" | b"," | b"(" | b"[" | b")"));
        match is_start && is_name && is_end {
            true => Role::Pointer,
            false => Role::Binary,
        }
    }

    /// Whether what is between two parentheses is only a type.
    pub fn is_type_between(&self, open: usize, close: usize) -> bool {
        let mut all = (open + 1..close).filter(|&at| self.list[at].kind != Kind::Comment);
        let Some(first) = all.next().filter(|&first| self.is_word(first)) else {
            return false;
        };
        let inside: Vec<usize> = all.collect();
        let is_inside = |&at: &usize| {
            self.is_word(at) || matches!(self.get(at), b"*" | b"(" | b")" | b"[" | b"]" | b",")
        };
        let ends_with_star = inside.last().is_some_and(|&last| self.get(last) == b"*");
        let is_known = self.list[first].is_type || ends_with_star && self.is_word(first);
        is_known && inside.iter().all(is_inside)
    }

    fn is_cast(&self, close: usize) -> bool {
        let Some(open) = self.list[close].pair else {
            return false;
        };
        // `f(int)`, `sizeof(int)`
        if let Some(before) = self.before(open)
            && (self.is_word(before)
                && !matches!(self.get(before), b"return" | b"case" | b"else" | b"do")
                || matches!(self.get(before), b")" | b"]")
                    && self.list[before].role != Role::Cast
                    && !self.is_header(before))
        {
            return false;
        }
        let next = self.after(close);
        let has_value = next.is_some_and(|next| {
            matches!(self.list[next].kind, Kind::Word | Kind::Number | Kind::Text)
                || matches!(
                    self.get(next),
                    b"(" | b"&" | b"*" | b"-" | b"~" | b"!" | b"+" | b"{"
                )
        });
        // `(HANDLE)f(a)`: two values in a row don't exist.
        let is_before_word = next.is_some_and(|next| self.list[next].kind != Kind::Symbol);
        let is_word = (open + 1..close).all(|at| self.is_word(at) || self.get(at) == b"*");
        let is_surely = is_before_word && is_word && self.is_word(open + 1);
        has_value && (is_surely || self.is_type_between(open, close))
    }
}

/// `int`, `unsigned`: what can't be the name of something.
pub fn is_basic_type(word: &[u8]) -> bool {
    TYPES.contains(&word)
}
