//! The words of a function, as one build sees them.

use std::ops::Range;

use c_parser::{Token, TokenKind};

/// The words and the signs of a function in one build: without the comments, the directives, nor the other sides of the
/// `#if`s.
pub struct Words<'t> {
    text: &'t [u8],
    list: Vec<Token>,
    /// For each bracket, the one that goes with it.
    pairs: Vec<u32>,
}

const NONE: u32 = u32::MAX;

impl<'t> Words<'t> {
    /// `None` when the brackets don't go together.
    pub fn new(text: &'t [u8], list: Vec<Token>) -> Option<Self> {
        let mut pairs = vec![NONE; list.len()];
        let mut open: Vec<(usize, u8)> = Vec::new();
        for (at, token) in list.iter().enumerate() {
            let close = match &text[token.start()..token.end()] {
                b"(" => b')',
                b"[" => b']',
                b"{" => b'}',
                word @ (b")" | b"]" | b"}") => {
                    let (other, close) = open.pop()?;
                    if [close] != *word {
                        return None;
                    }
                    pairs[at] = other as u32;
                    pairs[other] = at as u32;
                    continue;
                }
                _ => continue,
            };
            open.push((at, close));
        }
        open.is_empty().then_some(Self { text, list, pairs })
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn raw(&self, at: usize) -> &'t [u8] {
        self.list
            .get(at)
            .map_or(b"", |token| &self.text[token.start()..token.end()])
    }

    pub fn is(&self, at: usize, texts: &[&str]) -> bool {
        let own = self.raw(at);
        !own.is_empty() && texts.iter().any(|one| one.as_bytes() == own)
    }

    pub fn string(&self, at: usize) -> String {
        String::from_utf8_lossy(self.raw(at)).into_owned()
    }

    /// The text of several words, with one space between them.
    pub fn joined(&self, range: Range<usize>) -> String {
        range
            .map(|at| self.string(at))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn is_word(&self, at: usize) -> bool {
        self.list
            .get(at)
            .is_some_and(|token| token.kind == TokenKind::Word)
    }

    pub fn kind(&self, at: usize) -> Option<TokenKind> {
        self.list.get(at).map(|token| token.kind)
    }

    /// The bracket that goes with this one.
    pub fn pair(&self, at: usize) -> Option<usize> {
        let other = *self.pairs.get(at)?;
        (other != NONE).then_some(other as usize)
    }

    /// The offsets of a word.
    pub fn place(&self, at: usize) -> Range<usize> {
        self.list
            .get(at)
            .map_or(self.text.len()..self.text.len(), |token| {
                token.start()..token.end()
            })
    }

    /// The offsets from the first word to the last one.
    pub fn places(&self, range: &Range<usize>) -> Range<usize> {
        let first = self.place(range.start);
        first.start..self.place(range.end.max(range.start + 1) - 1).end
    }

    /// The word at an offset.
    pub fn at(&self, offset: usize) -> Option<usize> {
        let at = self.list.binary_search_by_key(&offset, Token::start);
        at.ok()
    }

    /// The first word at an offset, or after it.
    pub fn index_from(&self, offset: usize) -> usize {
        self.list.partition_point(|token| token.start() < offset)
    }

    /// Whether two words are on the same line.
    pub fn is_same_line(&self, one: usize, other: usize) -> bool {
        let between = self.place(one).end..self.place(other).start;
        self.text
            .get(between)
            .is_some_and(|text| !text.contains(&b'\n'))
    }

    pub fn text(&self) -> &'t [u8] {
        self.text
    }
}
