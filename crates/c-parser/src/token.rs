use crate::source::Source;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    /// Offset of the first byte in the file.
    pub start: usize,
    /// Offset after the last byte.
    pub end: usize,
    /// False for a string, a character or a comment that is never closed.
    pub closed: bool,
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
    /// Neither a space, an end of line nor a comment.
    pub fn is_significant(self) -> bool {
        use TokenKind::*;
        !matches!(self, Space | Newline | LineComment | BlockComment)
    }
}

/// Longest first, so that the first match is the right one.
const SYMBOLS: &[&[u8]] = &[
    b"%:%:", b"...", b"<<=", b">>=", b"->", b"++", b"--", b"<<", b">>", b"<=", b">=", b"==", b"!=",
    b"&&", b"||", b"*=", b"/=", b"%=", b"+=", b"-=", b"&=", b"^=", b"|=", b"##", b"<:", b":>",
    b"<%", b"%>", b"%:", b"[", b"]", b"(", b")", b"{", b"}", b".", b"&", b"*", b"+", b"-", b"~",
    b"!", b"/", b"%", b"<", b">", b"^", b"|", b"?", b":", b";", b"=", b",", b"#",
];

const UTF8_MARK: &[u8] = b"\xef\xbb\xbf";

/// Where we are in an `#include` line, the only place where a header name can be.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    Start,
    Hash,
    Include,
    Other,
}

pub(crate) fn tokenize(source: &Source) -> Vec<Token> {
    let mut lexer = Lexer { source, at: 0 };
    let mut line = Line::Start;
    // Close to the usual size of a token, spaces included.
    let mut tokens = Vec::with_capacity(source.bytes().len() / 3);
    while lexer.at < source.bytes().len() {
        let start = lexer.at;
        let (kind, closed) = lexer.token(line == Line::Include);
        let token = Token {
            kind,
            start,
            end: lexer.at,
            closed,
        };
        line = line_after(source, line, &token);
        tokens.push(token);
    }
    tokens
}

fn line_after(source: &Source, line: Line, token: &Token) -> Line {
    use TokenKind::*;
    match (line, token.kind) {
        (_, Newline) => Line::Start,
        (_, Space | LineComment | BlockComment) => line,
        (Line::Start, Symbol) if matches!(&*source.text(token), b"#" | b"%:") => Line::Hash,
        (Line::Hash, Word)
            if matches!(
                &*source.text(token),
                b"include" | b"include_next" | b"import"
            ) =>
        {
            Line::Include
        }
        _ => Line::Other,
    }
}

struct Lexer<'s, 'a> {
    source: &'s Source<'a>,
    at: usize,
}

impl Lexer<'_, '_> {
    /// Reads one token, of at least one byte. The caller checks that there is something left.
    fn token(&mut self, header_expected: bool) -> (TokenKind, bool) {
        if let Some(end) = self.source.newline_end(self.at) {
            self.at = end;
            return (TokenKind::Newline, true);
        }
        if self.space() {
            return (TokenKind::Space, true);
        }
        if header_expected && self.header_name() {
            return (TokenKind::HeaderName, true);
        }
        // The first byte avoids trying everything for every token.
        match self.peek() {
            Some(b'/') => {
                if self.eat(b"//") {
                    self.rest_of_line();
                    return (TokenKind::LineComment, true);
                }
                if self.eat(b"/*") {
                    return (TokenKind::BlockComment, self.block_comment());
                }
            }
            Some(b'"' | b'\'' | b'L' | b'u' | b'U') => {
                if self.eat_first(&[b"\"", b"L\"", b"u8\"", b"u\"", b"U\""]) {
                    return (TokenKind::String, self.quoted(b'"'));
                }
                if self.eat_first(&[b"'", b"L'", b"u'", b"U'"]) {
                    return (TokenKind::Character, self.quoted(b'\''));
                }
            }
            Some(b'.' | b'0'..=b'9') if self.number() => return (TokenKind::Number, true),
            _ => {}
        }
        if self.eat_while(is_word_byte) {
            return (TokenKind::Word, true);
        }
        if self.symbol() {
            return (TokenKind::Symbol, true);
        }
        self.bump();
        (TokenKind::Unknown, true)
    }

    fn peek(&self) -> Option<u8> {
        self.source.next_byte(self.at).map(|(byte, _)| byte)
    }

    fn bump(&mut self) {
        self.at = match self.source.next_byte(self.at) {
            Some((_, next)) => next,
            None => self.source.bytes().len(),
        };
    }

    /// Moves after `expected` if it comes next.
    fn eat(&mut self, expected: &[u8]) -> bool {
        let mut at = self.at;
        for &wanted in expected {
            match self.source.next_byte(at) {
                Some((byte, next)) if byte == wanted => at = next,
                _ => return false,
            }
        }
        self.at = at;
        true
    }

    fn eat_first(&mut self, choices: &[&[u8]]) -> bool {
        choices.iter().any(|choice| self.eat(choice))
    }

    fn symbol(&mut self) -> bool {
        let first = self.peek();
        SYMBOLS
            .iter()
            .any(|symbol| Some(symbol[0]) == first && self.eat(symbol))
    }

    /// Moves to the next byte that is one of `stops`, which must include the backslash.
    fn skip_to(&mut self, stops: &[u8]) {
        let left = &self.source.bytes()[self.at..];
        self.at += left
            .iter()
            .position(|byte| stops.contains(byte))
            .unwrap_or(left.len());
    }

    fn eat_while(&mut self, accepted: impl Fn(u8) -> bool) -> bool {
        let start = self.at;
        while self.peek().is_some_and(&accepted) {
            self.bump();
        }
        self.at > start
    }

    fn at_line_end(&self) -> bool {
        let mut at = self.at;
        while let Some(after) = self.source.line_join_end(at) {
            at = after;
        }
        at >= self.source.bytes().len() || self.source.newline_end(at).is_some()
    }

    fn space(&mut self) -> bool {
        let start = self.at;
        if start == 0 && self.source.bytes().starts_with(UTF8_MARK) {
            self.at = UTF8_MARK.len();
        }
        loop {
            self.at = match self.source.bytes().get(self.at) {
                Some(b' ' | b'\t' | b'\x0b' | b'\x0c') => self.at + 1,
                Some(b'\r') if self.source.newline_end(self.at).is_none() => self.at + 1,
                Some(b'\\') if let Some(end) = self.source.line_join_end(self.at) => end,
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

    fn rest_of_line(&mut self) {
        self.skip_to(b"\\\n\r");
        while !self.at_line_end() {
            self.bump();
            self.skip_to(b"\\\n\r");
        }
    }

    fn block_comment(&mut self) -> bool {
        loop {
            self.skip_to(b"\\*");
            if self.peek().is_none() {
                break;
            }
            if self.eat(b"*/") {
                return true;
            }
            self.bump();
        }
        self.at = self.source.bytes().len();
        false
    }

    /// Reads up to the closing quote. Without one, stops at the end of the line, as compilers do.
    fn quoted(&mut self, quote: u8) -> bool {
        loop {
            self.skip_to(&[b'\\', b'\n', b'\r', quote]);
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
        while let Some(byte) = self.peek() {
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
}

/// `$` is a GNU extension. The bytes from 0x80 are letters outside ASCII, in any encoding.
fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | 0x80..)
}
