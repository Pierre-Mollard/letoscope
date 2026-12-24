use std::borrow::Cow;
use std::ops::Range;

use crate::source::Source;
use crate::token::{Token, TokenKind};

/// A file cut into tokens, with short ways to look at them. Tokens are named by their index.
#[derive(Clone, Copy)]
pub(crate) struct Code<'s, 'a> {
    pub source: &'s Source<'a>,
    pub tokens: &'s [Token],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bracket {
    Open(Shape),
    Close(Shape),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Round,
    Square,
    Curly,
}

impl<'a> Code<'_, 'a> {
    pub fn text(&self, index: usize) -> Cow<'a, [u8]> {
        self.source.text(&self.tokens[index])
    }

    pub fn string(&self, index: usize) -> String {
        String::from_utf8_lossy(&self.text(index)).into_owned()
    }

    pub fn is(&self, index: usize, text: &str) -> bool {
        self.is_in(index, &[text])
    }

    pub fn is_in(&self, index: usize, words: &[&str]) -> bool {
        let text = self.text(index);
        words.iter().any(|word| *word.as_bytes() == *text)
    }

    pub fn is_word(&self, index: usize) -> bool {
        self.tokens[index].kind == TokenKind::Word
    }

    /// Some old keyboards had no brackets: C also accepts `<%`, `%>`, `<:` and `:>`.
    pub fn bracket(&self, index: usize) -> Option<Bracket> {
        use Bracket::*;
        if self.tokens[index].kind != TokenKind::Symbol {
            return None;
        }
        match &*self.text(index) {
            b"(" => Some(Open(Shape::Round)),
            b")" => Some(Close(Shape::Round)),
            b"[" | b"<:" => Some(Open(Shape::Square)),
            b"]" | b":>" => Some(Close(Shape::Square)),
            b"{" | b"<%" => Some(Open(Shape::Curly)),
            b"}" | b"%>" => Some(Close(Shape::Curly)),
            _ => None,
        }
    }

    /// The index of the first token at `offset` or after it.
    pub fn index_at(&self, offset: usize) -> usize {
        self.tokens.partition_point(|token| token.start < offset)
    }

    /// The tokens that are neither spaces, ends of lines nor comments.
    pub fn significant(&self, range: Range<usize>) -> impl DoubleEndedIterator<Item = usize> {
        range.filter(|&index| self.tokens[index].kind.is_significant())
    }
}
