use crate::saved_enum;
use std::borrow::Cow;
use std::fmt;

use crate::mark::Mark;
use crate::names;
use crate::source::Source;
use crate::template::join_unknowns;

/// One piece of a file.
///
/// There are many of them, so they are kept small: a file can't be longer than 2 GB.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Token {
    start: u32,
    end: u32,
    pub kind: TokenKind,
    /// False for a string, a character or a comment that is never closed.
    pub closed: bool,
    /// Without one, the text is exactly the one of the file.
    has_backslash: bool,
    mark: Mark,
}

impl Token {
    /// Offset of the first byte in the file.
    #[inline]
    pub fn start(&self) -> usize {
        self.start as usize
    }

    /// Offset after the last byte.
    #[inline]
    pub fn end(&self) -> usize {
        self.end as usize
    }

    /// The same, when there is less text before it. `None` when it was in this text.
    pub(crate) fn without_before(self, count: usize) -> Option<Self> {
        let less = |at: u32| at.checked_sub(count as u32);
        Some(Self {
            start: less(self.start)?,
            end: less(self.end)?,
            ..self
        })
    }

    #[inline]
    pub(crate) fn has_backslash(&self) -> bool {
        self.has_backslash
    }

    #[inline]
    pub(crate) fn mark(&self) -> Mark {
        self.mark
    }

    /// Whether it is a `{` or a `}` of the code, and not in the text that a macro makes.
    pub fn is_brace(&self) -> bool {
        use crate::code::Shape::Curly;
        matches!(self.mark, Mark::Open(Curly) | Mark::Close(Curly))
    }

    pub(crate) fn is_number(&self) -> bool {
        self.kind == TokenKind::Number
    }

    /// Only one word for all these tokens.
    pub(crate) fn word(parts: &[Self]) -> Self {
        Self {
            kind: TokenKind::Word,
            start: parts[0].start,
            end: parts[parts.len() - 1].end,
            closed: true,
            has_backslash: parts.iter().any(|part| part.has_backslash),
            mark: Mark::None,
        }
    }

    /// The word is an ordinary name here.
    pub(crate) fn forget_mark(&mut self) {
        self.mark = Mark::None;
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Token")
            .field("kind", &self.kind)
            .field("start", &self.start)
            .field("end", &self.end)
            .field("closed", &self.closed)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TokenKind {
    /// A name or a keyword: which names are keywords depends on the version of C.
    Word,
    Number,
    String,
    Character,
    /// The file name of an `#include`, with its quotes or its angle brackets.
    HeaderName,
    Symbol,
    LineComment,
    BlockComment,
    Space,
    /// The end of a line, except inside a comment or after a backslash.
    Newline,
    /// Something that has no meaning in C.
    Unknown,
}

impl TokenKind {
    /// What can continue a word.
    pub(crate) fn is_word_part(self) -> bool {
        matches!(self, Self::Word | Self::Number)
    }

    /// Neither a space, an end of line nor a comment.
    #[inline]
    pub fn is_significant(self) -> bool {
        use TokenKind::*;
        !matches!(self, Space | Newline | LineComment | BlockComment)
    }
}

const UTF8_MARK: &[u8] = b"\xef\xbb\xbf";

/// Where we are in an `#include` line, the only place where a header name can be.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    Start,
    Hash,
    Include,
    Other,
}

/// What a byte can start, or continue for a word.
#[derive(Clone, Copy, PartialEq)]
enum Class {
    /// `$` is a GNU extension. The bytes from 0x80 are letters outside ASCII, in any encoding.
    Letter,
    /// A letter that can also start a string: `L"a"`.
    Prefix,
    Digit,
    Quote,
    Symbol,
    Space,
    LineEnd,
    Backslash,
    Unknown,
}

const CLASSES: [Class; 256] = {
    let mut classes = [Class::Unknown; 256];
    let mut byte = 0;
    while byte < 256 {
        classes[byte] = match byte as u8 {
            b'L' | b'u' | b'U' => Class::Prefix,
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' | 0x80.. => Class::Letter,
            b'0'..=b'9' => Class::Digit,
            b'"' | b'\'' => Class::Quote,
            b' ' | b'\t' | b'\x0b' | b'\x0c' => Class::Space,
            b'\n' | b'\r' => Class::LineEnd,
            b'\\' => Class::Backslash,
            b'[' | b']' | b'(' | b')' | b'{' | b'}' | b'.' | b'&' | b'*' | b'+' | b'-' | b'~'
            | b'!' | b'/' | b'%' | b'<' | b'>' | b'^' | b'|' | b'?' | b':' | b';' | b'=' | b','
            | b'#' => Class::Symbol,
            _ => Class::Unknown,
        };
        byte += 1;
    }
    classes
};

#[inline]
fn class(byte: u8) -> Class {
    CLASSES[byte as usize]
}

#[inline]
fn is_word_byte(byte: u8) -> bool {
    matches!(class(byte), Class::Letter | Class::Prefix | Class::Digit)
}

/// The symbols of several bytes that start with a byte, the longest first.
fn long_symbols(first: u8) -> &'static [&'static [u8]] {
    match first {
        b'%' => &[b"%:%:", b"%=", b"%>", b"%:"],
        b'.' => &[b"..."],
        b'<' => &[b"<<=", b"<<", b"<=", b"<:", b"<%"],
        b'>' => &[b">>=", b">>", b">="],
        b'-' => &[b"->", b"--", b"-="],
        b'+' => &[b"++", b"+="],
        b'=' => &[b"=="],
        b'!' => &[b"!="],
        b'&' => &[b"&&", b"&="],
        b'|' => &[b"||", b"|="],
        b'*' => &[b"*="],
        b'/' => &[b"/="],
        b'^' => &[b"^="],
        b'#' => &[b"##"],
        b':' => &[b":>"],
        _ => &[],
    }
}

/// `LINE(0, } );`: a macro can make a text from its arguments, where a brace is alone. It is then not a brace of this file. Only
/// when the parentheses are closed on the same line: in `run(a };`, it is a `)` that is missing.
fn forget_lone_braces(tokens: &mut [Token]) {
    use crate::code::Shape::{Curly, Round};
    // The brackets that are open on this line, and the closed braces that nothing opens there.
    let mut open: Vec<(Mark, usize)> = Vec::new();
    let mut closed: Vec<usize> = Vec::new();
    let mut previous = Mark::None;
    for at in 0..tokens.len() {
        let token = tokens[at];
        if token.kind == TokenKind::Newline {
            open.clear();
            closed.clear();
            continue;
        }
        if !token.kind.is_significant() {
            continue;
        }
        let is_after_name = previous == Mark::None;
        previous = match token.kind {
            TokenKind::Word => token.mark,
            // Not the one of a name.
            _ => Mark::Comma,
        };
        match token.mark {
            // `if (a) {`, and `({ a; })`: the braces of the last one go together.
            Mark::Open(Round) if is_after_name => open.push((token.mark, at)),
            Mark::Open(Round) => open.push((Mark::None, at)),
            Mark::Open(Curly) if !open.is_empty() => open.push((token.mark, at)),
            Mark::Close(Curly) if !open.is_empty() => match open.last() {
                Some((Mark::Open(Curly), _)) => _ = open.pop(),
                _ => closed.push(at),
            },
            Mark::Close(Round) => {
                let Some(start) = open
                    .iter()
                    .rposition(|(mark, _)| *mark != Mark::Open(Curly))
                else {
                    continue;
                };
                let (mark, place) = open[start];
                let is_call = mark != Mark::None;
                for (_, brace) in open.drain(start..).skip(1).filter(|_| is_call) {
                    tokens[brace].forget_mark();
                }
                while let Some(brace) = closed.pop_if(|brace| *brace > place) {
                    if is_call {
                        tokens[brace].forget_mark();
                    }
                }
            }
            _ => {}
        }
    }
}

/// # Panics
///
/// When the file is longer than 2 GB.
pub(crate) fn tokenize(source: &Source) -> Vec<Token> {
    let length = source.bytes().len();
    assert!(i32::try_from(length).is_ok(), "a file of more than 2 GB");
    let mut lexer = Lexer {
        source,
        at: 0,
        has_backslash: false,
    };
    let mut line = Line::Start;
    // Close to the usual size of a token, spaces included.
    let mut tokens = Vec::with_capacity(length / 3);
    let mut newer = Vec::new();
    while lexer.at < length {
        let start = lexer.at;
        lexer.has_backslash = false;
        let (kind, closed) = lexer.token(line == Line::Include);
        let has_backslash = lexer.has_backslash;
        let is_named = matches!(kind, TokenKind::Word | TokenKind::Symbol);
        let mut joined = Cow::Borrowed(&[][..]);
        if is_named && has_backslash {
            joined = source.joined(start..lexer.at);
        }
        let text = match has_backslash {
            true => &joined,
            false => &source.bytes()[start..lexer.at],
        };
        let mark = match kind {
            TokenKind::Word => {
                let mark = Mark::of_word(text);
                if mark != Mark::None && names::looks_newer(text) {
                    newer.push(tokens.len());
                }
                mark
            }
            TokenKind::Symbol => Mark::of_symbol(text),
            _ => Mark::None,
        };
        if line != Line::Other || kind == TokenKind::Newline {
            line = line_after(line, kind, text);
        }
        // Written at once: a token that is changed after it is made takes much more time.
        tokens.push(Token {
            kind,
            start: start as u32,
            end: lexer.at as u32,
            closed,
            has_backslash,
            mark,
        });
    }
    names::restore(source, &mut tokens, &newer);
    forget_lone_braces(&mut tokens);
    if source.is_template() {
        tokens = join_unknowns(source, &tokens);
    }
    tokens
}

#[inline]
fn line_after(line: Line, kind: TokenKind, text: &[u8]) -> Line {
    use TokenKind::*;
    match (line, kind) {
        (_, Newline) => Line::Start,
        (_, Space | LineComment | BlockComment) => line,
        (Line::Start, Symbol) if matches!(text, b"#" | b"%:") => Line::Hash,
        (Line::Hash, Word) if matches!(text, b"include" | b"include_next" | b"import") => {
            Line::Include
        }
        _ => Line::Other,
    }
}

/// The offset of the first byte that is one of `stops`, eight bytes at a time.
#[inline]
pub(crate) fn find<const N: usize>(bytes: &[u8], stops: [u8; N]) -> usize {
    const ONES: u64 = u64::from_ne_bytes([0x01; 8]);
    const HIGHS: u64 = u64::from_ne_bytes([0x80; 8]);
    let mut at = 0;
    for word in bytes.as_chunks::<8>().0 {
        let word = u64::from_ne_bytes(*word);
        let mut found = 0;
        for stop in stops {
            // A byte is 0 where `word` contains `stop`.
            let zeros = word ^ (ONES * u64::from(stop));
            found |= zeros.wrapping_sub(ONES) & !zeros & HIGHS;
        }
        if found != 0 {
            break;
        }
        at += 8;
    }
    let rest = bytes[at..].iter().position(|byte| stops.contains(byte));
    rest.map_or(bytes.len(), |rest| at + rest)
}

struct Lexer<'s, 'a> {
    source: &'s Source<'a>,
    at: usize,
    /// The current token contains a backslash.
    has_backslash: bool,
}

impl Lexer<'_, '_> {
    /// Reads one token, of at least one byte. The caller checks that there is something left.
    #[inline]
    fn token(&mut self, header_expected: bool) -> (TokenKind, bool) {
        let bytes = self.source.bytes();
        let first = bytes[self.at];
        match class(first) {
            Class::Letter if self.at > 0 || first != UTF8_MARK[0] => {
                self.word();
                return (TokenKind::Word, true);
            }
            Class::LineEnd => {
                if let Some(end) = self.source.newline_end(self.at) {
                    self.at = end;
                    return (TokenKind::Newline, true);
                }
            }
            Class::Space => {
                self.at += 1;
                while bytes
                    .get(self.at)
                    .is_some_and(|&byte| class(byte) == Class::Space)
                {
                    self.at += 1;
                }
                // It can continue on the next line.
                if matches!(bytes.get(self.at), Some(b'\\' | b'\r')) {
                    self.space();
                }
                return (TokenKind::Space, true);
            }
            _ => {}
        }
        let is_symbol = class(first) == Class::Symbol;
        if !is_symbol && self.space() {
            return (TokenKind::Space, true);
        }
        if header_expected && self.header_name() {
            return (TokenKind::HeaderName, true);
        }
        match class(first) {
            Class::Letter => {
                self.word();
                return (TokenKind::Word, true);
            }
            Class::Prefix | Class::Quote => {
                // Most words that start with these letters are only words.
                let next = bytes.get(self.at + 1).copied();
                if next.is_some_and(|next| next != b'8' && is_word_byte(next))
                    && first != b'"'
                    && first != b'\''
                {
                    self.word();
                    return (TokenKind::Word, true);
                }
                if self.eat_first(&[b"\"", b"L\"", b"u8\"", b"u\"", b"U\""]) {
                    return (TokenKind::String, self.quoted(b'"'));
                }
                if self.eat_first(&[b"'", b"L'", b"u8'", b"u'", b"U'"]) {
                    return (TokenKind::Character, self.quoted(b'\''));
                }
                self.word();
                return (TokenKind::Word, true);
            }
            Class::Digit => {
                self.number();
                return (TokenKind::Number, true);
            }
            Class::Symbol => {
                match first {
                    b'/' if self.eat(b"//") => {
                        self.rest_of_line();
                        return (TokenKind::LineComment, true);
                    }
                    b'/' if self.eat(b"/*") => {
                        return (TokenKind::BlockComment, self.block_comment());
                    }
                    b'.' if self.number() => return (TokenKind::Number, true),
                    _ => {}
                }
                self.symbol(first);
                return (TokenKind::Symbol, true);
            }
            _ => {}
        }
        if self.written_letter().is_some() {
            self.word();
            return (TokenKind::Word, true);
        }
        self.bump();
        (TokenKind::Unknown, true)
    }

    fn peek(&self) -> Option<u8> {
        self.source.next_byte(self.at).map(|(byte, _)| byte)
    }

    fn bump(&mut self) {
        self.has_backslash |= self.source.bytes().get(self.at) == Some(&b'\\');
        self.at = match self.source.next_byte(self.at) {
            Some((_, next)) => next,
            None => self.source.bytes().len(),
        };
    }

    /// Moves after `expected` if it comes next.
    #[inline]
    fn eat(&mut self, expected: &[u8]) -> bool {
        let mut at = self.at;
        for &wanted in expected {
            match self.source.next_byte(at) {
                Some((byte, next)) if byte == wanted => at = next,
                _ => return false,
            }
        }
        self.has_backslash |= at - self.at != expected.len();
        self.at = at;
        true
    }

    fn eat_first(&mut self, choices: &[&[u8]]) -> bool {
        choices.iter().any(|choice| self.eat(choice))
    }

    #[inline]
    fn symbol(&mut self, first: u8) {
        let next = self.source.bytes().get(self.at + 1).copied();
        // Nothing starts with these after another symbol, and they are very common.
        let is_alone =
            next.is_some_and(|next| !matches!(class(next), Class::Symbol | Class::Backslash));
        if is_alone || !self.eat_first(long_symbols(first)) {
            self.at += 1;
        }
    }

    /// Reads the rest of a word.
    #[inline]
    fn word(&mut self) {
        let bytes = self.source.bytes();
        while bytes.get(self.at).is_some_and(|&byte| is_word_byte(byte)) {
            self.at += 1;
        }
        // It can continue on the next line, or with a letter outside ASCII written `\u00E9`.
        while bytes.get(self.at) == Some(&b'\\') {
            if let Some(end) = self.written_letter() {
                self.at = end;
            } else if !self.peek().is_some_and(is_word_byte) {
                break;
            }
            while self.peek().is_some_and(is_word_byte) {
                self.bump();
            }
        }
    }

    /// The end of a letter written `\u00E9` or `\U000000E9`.
    fn written_letter(&self) -> Option<usize> {
        let length = match self.source.bytes()[self.at..] {
            [b'\\', b'u', ..] => 4,
            [b'\\', b'U', ..] => 8,
            _ => return None,
        };
        let start = self.at + 2;
        let digits = self.source.bytes().get(start..start + length)?;
        digits
            .iter()
            .all(u8::is_ascii_hexdigit)
            .then_some(start + length)
    }

    fn at_line_end(&self) -> bool {
        let mut at = self.at;
        while let Some(after) = self.source.line_join_end(at) {
            at = after;
        }
        at >= self.source.bytes().len() || self.source.newline_end(at).is_some()
    }

    #[inline]
    fn space(&mut self) -> bool {
        let start = self.at;
        if start == 0 && self.source.bytes().starts_with(UTF8_MARK) {
            self.at = UTF8_MARK.len();
        }
        loop {
            self.at = match self.source.bytes().get(self.at) {
                Some(b' ' | b'\t' | b'\x0b' | b'\x0c') => self.at + 1,
                Some(b'\r') if self.source.newline_end(self.at).is_none() => self.at + 1,
                Some(b'\\') if let Some(end) = self.source.line_join_end(self.at) => {
                    self.has_backslash = true;
                    end
                }
                _ => return self.at > start,
            };
        }
    }

    fn header_name(&mut self) -> bool {
        let start = self.at;
        let close = match self.peek() {
            Some(b'<') => b'>',
            Some(b'"') => b'"',
            _ => return false,
        };
        self.bump();
        while !self.at_line_end() {
            let found = self.peek() == Some(close);
            self.bump();
            if found {
                return true;
            }
        }
        self.at = start;
        false
    }

    /// Moves to the next byte that is one of `stops`, which must include the backslash.
    #[inline]
    fn skip_to<const N: usize>(&mut self, stops: [u8; N]) {
        self.at += find(&self.source.bytes()[self.at..], stops);
    }

    fn rest_of_line(&mut self) {
        self.skip_to(*b"\\\n\r");
        while !self.at_line_end() {
            self.bump();
            self.skip_to(*b"\\\n\r");
        }
    }

    fn block_comment(&mut self) -> bool {
        loop {
            self.skip_to(*b"\\*");
            if self.peek().is_none() {
                break;
            }
            if self.eat(b"*/") {
                return true;
            }
            self.bump();
        }
        self.has_backslash = true;
        self.at = self.source.bytes().len();
        false
    }

    /// Reads up to the closing quote. Without one, stops at the end of the line, as compilers do.
    fn quoted(&mut self, quote: u8) -> bool {
        loop {
            self.skip_to([b'\\', b'\n', b'\r', quote]);
            if self.at_line_end() {
                return false;
            }
            let byte = self.peek();
            self.bump();
            if byte == Some(quote) {
                return true;
            }
            if byte == Some(b'\\') && !self.at_line_end() {
                self.bump();
            }
        }
    }

    /// Reads a number the way the preprocessor does, without checking that it is valid.
    fn number(&mut self) -> bool {
        let start = self.at;
        self.eat(b".");
        if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at = start;
            return false;
        }
        let bytes = self.source.bytes();
        // Most numbers have no exponent, which can contain a sign.
        while bytes.get(self.at).is_some_and(|&byte| {
            byte == b'.' || (is_word_byte(byte) && !matches!(byte, b'e' | b'E' | b'p' | b'P'))
        }) {
            self.at += 1;
        }
        while let Some(byte) = self.peek() {
            if byte == b'\'' && self.separator(start) {
                continue;
            }
            if byte != b'.' && !is_word_byte(byte) {
                break;
            }
            self.bump();
            if matches!(byte, b'e' | b'E' | b'p' | b'P') {
                self.eat_first(&[b"+", b"-"]);
            }
        }
        true
    }

    /// Moves after the `'` of `1'000`. It has to be between two digits: in older versions of C, `1'a'`
    /// is a number, then a character.
    fn separator(&mut self, number: usize) -> bool {
        let bytes = self.source.bytes();
        let is_hexadecimal = matches!(bytes[number..], [b'0', b'x' | b'X', ..]);
        let is_digit = |byte: u8| match is_hexadecimal {
            true => byte.is_ascii_hexdigit(),
            false => byte.is_ascii_digit(),
        };
        let next = self.source.next_byte(self.at + 1);
        let is_one = is_digit(bytes[self.at - 1]) && next.is_some_and(|(next, _)| is_digit(next));
        if is_one {
            self.bump();
        }
        is_one
    }
}

saved_enum!(TokenKind {
    Word = 0,
    Number = 1,
    String = 2,
    Character = 3,
    HeaderName = 4,
    Symbol = 5,
    LineComment = 6,
    BlockComment = 7,
    Space = 8,
    Newline = 9,
    Unknown = 10,
});
