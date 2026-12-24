use std::borrow::Cow;

use crate::token::{Token, tokenize};

/// The content of one file.
///
/// It is made of bytes and not of characters, because old files are not always in UTF-8.
pub struct Source<'a> {
    bytes: &'a [u8],
    line_starts: Vec<usize>,
    /// Lines end with a lone `\r`, as on old Macs. Only when the file has no `\n` at all:
    /// elsewhere a lone `\r` is a stray character, and editors don't count a line for it.
    cr_lines: bool,
}

/// A place in a file, as editors show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    /// Starts at 1.
    pub line: usize,
    /// Starts at 1, counted in bytes.
    pub column: usize,
}

impl<'a> Source<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        let cr_lines = !bytes.contains(&b'\n');
        let line_end = if cr_lines { b'\r' } else { b'\n' };
        let after_line_ends = bytes
            .iter()
            .enumerate()
            .filter(|&(_, &byte)| byte == line_end)
            .map(|(at, _)| at + 1);
        let line_starts = std::iter::once(0).chain(after_line_ends).collect();
        Self {
            bytes,
            line_starts,
            cr_lines,
        }
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Cuts the file into tokens. They follow each other without any gap, spaces and comments
    /// included: put back together, they give exactly the original file.
    pub fn tokens(&self) -> Vec<Token> {
        tokenize(self)
    }

    pub fn position(&self, offset: usize) -> Position {
        let line = self.line_starts.partition_point(|&start| start <= offset);
        Position {
            line,
            column: offset - self.line_starts[line - 1] + 1,
        }
    }

    /// The token exactly as it is in the file.
    pub fn raw_text(&self, token: &Token) -> &'a [u8] {
        &self.bytes[token.start..token.end]
    }

    /// The token as the compiler sees it: when it is cut by a backslash at the end of a line,
    /// its parts are joined.
    #[inline]
    pub fn text(&self, token: &Token) -> Cow<'a, [u8]> {
        let raw = self.raw_text(token);
        if raw.len() == 1 || !raw.contains(&b'\\') {
            return Cow::Borrowed(raw);
        }
        let mut joined = Vec::with_capacity(raw.len());
        let mut at = token.start;
        while let Some((byte, next)) = self.next_byte(at) {
            if next > token.end {
                break;
            }
            joined.push(byte);
            at = next;
        }
        Cow::Owned(joined)
    }

    /// The offset where each line starts.
    pub(crate) fn line_starts(&self) -> &[usize] {
        &self.line_starts
    }

    /// The byte at `at` and the offset after it, once the continued lines are joined.
    #[inline]
    pub(crate) fn next_byte(&self, at: usize) -> Option<(u8, usize)> {
        match *self.bytes.get(at)? {
            b'\\' => self.next_byte_after_joins(at),
            byte => Some((byte, at + 1)),
        }
    }

    fn next_byte_after_joins(&self, mut at: usize) -> Option<(u8, usize)> {
        while let Some(after) = self.line_join_end(at) {
            at = after;
        }
        self.bytes.get(at).map(|&byte| (byte, at + 1))
    }

    /// If a backslash at `at` continues the line, the offset where the next line starts.
    /// Like gcc and clang, accepts spaces between the backslash and the end of the line.
    pub(crate) fn line_join_end(&self, at: usize) -> Option<usize> {
        if self.bytes.get(at) != Some(&b'\\') {
            return None;
        }
        let mut end = at + 1;
        while matches!(self.bytes.get(end), Some(b' ' | b'\t' | b'\x0b' | b'\x0c')) {
            end += 1;
        }
        self.newline_end(end)
    }

    /// If a line ends at `at`, the offset where the next one starts.
    pub(crate) fn newline_end(&self, at: usize) -> Option<usize> {
        match self.bytes.get(at)? {
            b'\n' => Some(at + 1),
            b'\r' if self.cr_lines => Some(at + 1),
            b'\r' if self.bytes.get(at + 1) == Some(&b'\n') => Some(at + 2),
            _ => None,
        }
    }
}
