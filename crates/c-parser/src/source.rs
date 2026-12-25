use std::borrow::Cow;
use std::ops::Range;
use std::sync::OnceLock;

use crate::template::is_template;
use crate::token::{Token, find, tokenize};

/// The content of one file.
///
/// It is made of bytes and not of characters, because old files are not always in UTF-8.
pub struct Source<'a> {
    bytes: &'a [u8],
    /// Found when they are needed.
    line_starts: OnceLock<Vec<usize>>,
    /// Lines end with a lone `\r`, as on old Macs. Only when the file has no `\n` at all:
    /// elsewhere a lone `\r` is a stray character, and editors don't count a line for it.
    cr_lines: bool,
    is_template: bool,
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
        Self {
            bytes,
            line_starts: OnceLock::new(),
            cr_lines: !bytes.contains(&b'\n'),
            is_template: false,
        }
    }

    /// The same for a file of a project: its path says whether it is a template, such as
    /// `config.h.in`.
    pub fn of_file(path: &str, bytes: &'a [u8]) -> Self {
        Self {
            is_template: is_template(path),
            ..Self::new(bytes)
        }
    }

    /// A text made from some code: `can_have_unknowns` when a part of it comes from a template.
    pub(crate) fn made(bytes: &'a [u8], can_have_unknowns: bool) -> Self {
        Self {
            is_template: can_have_unknowns,
            ..Self::new(bytes)
        }
    }

    /// Whether `./configure` makes the real file from this one: `@NAME@` and `#undef NAME` are then
    /// what it decides.
    pub fn is_template(&self) -> bool {
        self.is_template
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
        let line = self.line_starts().partition_point(|&start| start <= offset);
        Position {
            line,
            column: offset - self.line_starts()[line - 1] + 1,
        }
    }

    /// The token exactly as it is in the file.
    #[inline]
    pub fn raw_text(&self, token: &Token) -> &'a [u8] {
        &self.bytes[token.start()..token.end()]
    }

    /// The token as the compiler sees it: when it is cut by a backslash at the end of a line,
    /// its parts are joined.
    #[inline]
    pub fn text(&self, token: &Token) -> Cow<'a, [u8]> {
        let raw = self.raw_text(token);
        if !token.has_backslash() {
            return Cow::Borrowed(raw);
        }
        self.joined(token.start()..token.end())
    }

    #[cold]
    pub(crate) fn joined(&self, range: Range<usize>) -> Cow<'a, [u8]> {
        let mut joined = Vec::with_capacity(range.len());
        let mut at = range.start;
        while let Some((byte, next)) = self.next_byte(at) {
            if next > range.end {
                break;
            }
            joined.push(byte);
            at = next;
        }
        Cow::Owned(joined)
    }

    /// The offset where each line starts.
    pub(crate) fn line_starts(&self) -> &[usize] {
        self.line_starts.get_or_init(|| {
            let line_end = if self.cr_lines { b'\r' } else { b'\n' };
            // A usual length for a line.
            let mut starts = Vec::with_capacity(self.bytes.len() / 30 + 1);
            let mut at = 0;
            loop {
                starts.push(at);
                at += find(&self.bytes[at..], [line_end]) + 1;
                if at > self.bytes.len() {
                    return starts;
                }
            }
        })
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
    #[inline]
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
    #[inline]
    pub(crate) fn newline_end(&self, at: usize) -> Option<usize> {
        match self.bytes.get(at)? {
            b'\n' => Some(at + 1),
            b'\r' if self.cr_lines => Some(at + 1),
            b'\r' if self.bytes.get(at + 1) == Some(&b'\n') => Some(at + 2),
            _ => None,
        }
    }
}
