//! The text of a file, and the places in it: offsets in bytes for the linker, lines and columns for the editor.

use std::ops::Range;
use std::sync::Arc;

use gen_lsp_types::{self as lsp, Position, PositionEncodingKind};

/// How the editor counts the columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
    Utf32,
}

impl Encoding {
    /// The first one of the editor that is known. Without any, LSP says that it is UTF-16.
    pub fn choose(offered: &[PositionEncodingKind]) -> Self {
        let known = offered.iter().find_map(|one| match one {
            PositionEncodingKind::UTF8 => Some(Self::Utf8),
            PositionEncodingKind::UTF16 => Some(Self::Utf16),
            PositionEncodingKind::UTF32 => Some(Self::Utf32),
            PositionEncodingKind::Custom(_) => None,
        });
        known.unwrap_or(Self::Utf16)
    }

    pub fn kind(self) -> PositionEncodingKind {
        match self {
            Self::Utf8 => PositionEncodingKind::UTF8,
            Self::Utf16 => PositionEncodingKind::UTF16,
            Self::Utf32 => PositionEncodingKind::UTF32,
        }
    }

    fn length(self, one: char) -> usize {
        match self {
            Self::Utf8 => one.len_utf8(),
            Self::Utf16 => one.len_utf16(),
            Self::Utf32 => 1,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Text {
    bytes: Arc<[u8]>,
    /// Where each line starts.
    lines: Vec<usize>,
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

/// The characters of some bytes with their lengths: in bytes, then as the editor counts them. What isn't UTF-8 is
/// shown as one character.
fn characters(bytes: &[u8], encoding: Encoding) -> impl Iterator<Item = (usize, usize)> {
    bytes.utf8_chunks().flat_map(move |chunk| {
        let valid = chunk.valid().chars();
        let valid = valid.map(move |one| (one.len_utf8(), encoding.length(one)));
        let wrong = chunk.invalid().len();
        let own = if encoding == Encoding::Utf8 { wrong } else { 1 };
        valid.chain((wrong > 0).then_some((wrong, own)))
    })
}

impl Text {
    pub fn new(bytes: Vec<u8>) -> Self {
        let ends = bytes.iter().enumerate();
        let ends = ends.filter(|(_, byte)| **byte == b'\n');
        let lines = [0].into_iter().chain(ends.map(|(at, _)| at + 1)).collect();
        let bytes = bytes.into();
        Self { bytes, lines }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The same, to keep them.
    pub fn shared(&self) -> Arc<[u8]> {
        self.bytes.clone()
    }

    /// The bytes of a line, without its end.
    fn line(&self, number: usize) -> Range<usize> {
        let Some(&start) = self.lines.get(number) else {
            return self.bytes.len()..self.bytes.len();
        };
        let next = self.lines.get(number + 1);
        let mut end = next.map_or(self.bytes.len(), |next| next - 1);
        if next.is_some() && self.bytes[start..end].ends_with(b"\r") {
            end -= 1;
        }
        start..end
    }

    /// A place after the end of a line is at this end, as LSP says.
    pub fn offset(&self, position: Position, encoding: Encoding) -> usize {
        let line = self.line(position.line as usize);
        let mut left = position.character as usize;
        let mut offset = line.start;
        for (length, own) in characters(&self.bytes[line], encoding) {
            if left < own {
                break;
            }
            left -= own;
            offset += length;
        }
        offset
    }

    /// The line of an offset, without its end.
    pub fn line_at(&self, offset: usize) -> &[u8] {
        let is_end = |byte: &u8| *byte == b'\n';
        let offset = offset.min(self.bytes.len());
        let start = self.bytes[..offset]
            .iter()
            .rposition(is_end)
            .map_or(0, |end| end + 1);
        let end = self.bytes[offset..].iter().position(is_end);
        &self.bytes[start..end.map_or(self.bytes.len(), |end| offset + end)]
    }

    pub fn position(&self, offset: usize, encoding: Encoding) -> Position {
        let offset = offset.min(self.bytes.len());
        let line = self.lines.partition_point(|&start| start <= offset) - 1;
        let before = &self.bytes[self.lines[line]..offset];
        let column: usize = characters(before, encoding).map(|(_, own)| own).sum();
        Position::new(line as u32, column as u32)
    }

    pub fn range(&self, range: &Range<usize>, encoding: Encoding) -> lsp::Range {
        lsp::Range::new(
            self.position(range.start, encoding),
            self.position(range.end, encoding),
        )
    }

    /// The same text after a change of the editor.
    pub fn replaced(&self, range: lsp::Range, new: &str, encoding: Encoding) -> Self {
        let start = self.offset(range.start, encoding);
        let end = self.offset(range.end, encoding).max(start);
        let (before, after) = (&self.bytes[..start], &self.bytes[end..]);
        Self::new([before, new.as_bytes(), after].concat())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Encoding; 3] = [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32];

    #[test]
    fn columns() {
        // One, two, three and four bytes.
        let text = Text::new("a\né€😀b\n".into());
        let b = "a\né€😀".len();
        for (encoding, column) in [(ALL[0], 9), (ALL[1], 4), (ALL[2], 3)] {
            assert_eq!(text.position(b, encoding), Position::new(1, column));
            assert_eq!(text.offset(Position::new(1, column), encoding), b);
        }
        // In the middle of a character: before it.
        assert_eq!(text.offset(Position::new(1, 3), Encoding::Utf16), b - 4);
    }

    #[test]
    fn every_offset_there_and_back() {
        for code in ["", "a", "\n", "a\r\nbé\r\n\r\n😀", "no end\nof line"] {
            let text = Text::new(code.into());
            for (offset, _) in code.char_indices().chain([(code.len(), ' ')]) {
                // The end of a line is before its `\r\n`.
                if code[..offset].ends_with('\r') {
                    continue;
                }
                for encoding in ALL {
                    let position = text.position(offset, encoding);
                    assert_eq!(text.offset(position, encoding), offset, "{code:?}");
                }
            }
        }
    }

    #[test]
    fn outside_the_text() {
        let text = Text::new("ab\r\ncd".into());
        let at = |line, column| text.offset(Position::new(line, column), Encoding::Utf16);
        assert_eq!((at(0, 9), at(1, 9), at(9, 0)), (2, 6, 6));
        assert_eq!(text.position(99, Encoding::Utf8), Position::new(1, 2));
    }

    #[test]
    fn what_is_not_utf8() {
        // An `é` in Latin-1.
        let text = Text::new(b"/* \xe9 */ int a;".into());
        assert_eq!(text.position(12, Encoding::Utf16), Position::new(0, 12));
        assert_eq!(text.offset(Position::new(0, 12), Encoding::Utf16), 12);
    }

    #[test]
    fn changes() {
        let text = Text::new("int é;\nint b;\n".into());
        let range = |a, b, c, d| lsp::Range::new(Position::new(a, b), Position::new(c, d));
        let change = |range, new| {
            let text = text.replaced(range, new, Encoding::Utf16);
            String::from_utf8(text.bytes.to_vec()).unwrap()
        };
        assert_eq!(change(range(0, 4, 0, 5), "a"), "int a;\nint b;\n");
        assert_eq!(change(range(0, 6, 1, 0), ""), "int é;int b;\n");
        assert_eq!(change(range(1, 0, 2, 0), ""), "int é;\n");
        assert_eq!(change(range(2, 0, 2, 0), "c"), "int é;\nint b;\nc");
    }

    /// The same changes on a list of characters, which is slow but simple.
    #[test]
    fn thousands_of_changes() {
        const PARTS: [&str; 7] = ["a", "é", "€", "😀", "\n", "\r\n", "int b;\n"];
        let mut seed = 1_u32;
        let mut random = |most: usize| {
            // From "Numerical Recipes".
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % most
        };
        for encoding in ALL {
            let mut text = Text::new(Vec::new());
            let mut simple: Vec<char> = Vec::new();
            for _ in 0..3000 {
                let start = random(simple.len() + 1);
                let end = simple.len().min(start + random(6));
                let new: String = (0..random(4)).map(|_| PARTS[random(7)]).collect();
                let place = |at: usize| {
                    // An editor can't be between `\r` and `\n`.
                    let is_inside =
                        simple[..at].ends_with(&['\r']) && simple.get(at) == Some(&'\n');
                    let at = if is_inside { at - 1 } else { at };
                    let before: String = simple[..at].iter().collect();
                    (at, text.position(before.len(), encoding))
                };
                let ((start, first), (end, last)) = (place(start), place(end));
                let end = end.max(start);
                text = text.replaced(lsp::Range::new(first, last), &new, encoding);
                simple.splice(start..end, new.chars());
                let simple: String = simple.iter().collect();
                assert_eq!(text, Text::new(simple.into()));
                assert_eq!(text.lines, Text::new(text.bytes.to_vec()).lines);
            }
        }
    }
}
