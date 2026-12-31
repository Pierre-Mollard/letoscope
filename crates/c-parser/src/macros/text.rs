//! A text made from the definitions of macros, that remembers where each part comes from.

use crate::saved_enum;
use std::borrow::Cow;
use std::cell::Cell;

use crate::code::Shape;
use crate::headers::HeaderId;
use crate::mark::Mark;
use crate::token::TokenKind;

/// The name of the macros that choose between several definitions.
pub(crate) const CHOICE: &str = "c_parser_choice_";

/// Where a token comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Origin {
    /// The index of a token of the file. In the summary of a macro, the number of a parameter.
    Original(u32),
    /// Made from a token of the file and something else: `sys_read` from `read`.
    Pasted(u32),
    /// From the definition of a macro.
    Definition,
}

/// Where a name is written: it decides which definitions it can mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Context {
    /// The file being read.
    File,
    Header(HeaderId),
}

/// A token, before it is written in a text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Piece<'t> {
    pub kind: TokenKind,
    pub mark: Mark,
    pub text: Cow<'t, [u8]>,
    pub origin: Origin,
    pub context: Context,
    /// The macros that can't be replaced in it, because it comes from their own definition. It
    /// is an index in `Run::hidden`.
    pub hidden: u32,
}

#[derive(Debug)]
pub(super) enum Item<'t> {
    Piece(Piece<'t>),
    /// One side for each definition of the macro that has this name.
    Choice(Cow<'t, [u8]>, Vec<Vec<Item<'t>>>),
}

impl<'t> Piece<'t> {
    /// A token that is not in the file.
    pub fn new(kind: TokenKind, text: &'t str) -> Self {
        Self {
            kind,
            mark: match kind {
                TokenKind::Word => Mark::of_word(text.as_bytes()),
                TokenKind::Symbol => Mark::of_symbol(text.as_bytes()),
                _ => Mark::None,
            },
            text: Cow::Borrowed(text.as_bytes()),
            origin: Origin::Definition,
            context: Context::File,
            hidden: 0,
        }
    }

    pub fn symbol(text: &'t str) -> Self {
        Self::new(TokenKind::Symbol, text)
    }

    pub fn word(text: &'t str) -> Self {
        Self::new(TokenKind::Word, text)
    }

    /// `(`
    #[inline]
    pub fn is_open(&self) -> bool {
        self.mark == Mark::Open(Shape::Round)
    }

    /// `)`
    #[inline]
    pub fn is_close(&self) -> bool {
        self.mark == Mark::Close(Shape::Round)
    }

    #[inline]
    pub fn is_symbol(&self, text: &str) -> bool {
        self.kind == TokenKind::Symbol && *self.text == *text.as_bytes()
    }

    #[inline]
    pub fn is_word(&self) -> bool {
        self.kind == TokenKind::Word
    }

    #[inline]
    pub fn is_original(&self) -> bool {
        self.origin != Origin::Definition
    }
}

/// Where a part of a text comes from.
#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    /// The same text as in the file, from this offset.
    Same(usize),
    Replaced {
        /// The number of the replacement.
        call: usize,
        origin: Origin,
    },
}

/// A part, and where it starts.
type Placed = (usize, Part);

#[derive(Clone, Debug, Default)]
pub(super) struct Text {
    pub bytes: Vec<u8>,
    /// In order, with the offset where each one starts.
    parts: Vec<Placed>,
    /// The number of the last part looked at: the next one is often the same, or just after.
    last: Cell<usize>,
}

impl Text {
    pub fn same(&mut self, bytes: &[u8], offset: usize) {
        if !bytes.is_empty() {
            self.parts.push((self.bytes.len(), Part::Same(offset)));
            self.bytes.extend_from_slice(bytes);
        }
    }

    pub fn added(&mut self, text: &str, call: usize) {
        self.part(text.as_bytes(), call, Origin::Definition);
    }

    fn part(&mut self, bytes: &[u8], call: usize, origin: Origin) {
        let part = Part::Replaced { call, origin };
        self.parts.push((self.bytes.len(), part));
        self.bytes.extend_from_slice(bytes);
    }

    pub fn items(&mut self, items: &[Item], call: usize) {
        for item in items {
            match item {
                Item::Piece(piece) => {
                    self.part(&piece.text, call, piece.origin);
                    self.bytes.push(b' ');
                }
                Item::Choice(name, sides) => self.choice(name, sides, call),
            }
        }
        // An empty replacement must not join the words around it.
        if items.is_empty() {
            self.added(" ", call);
        }
    }

    fn choice(&mut self, name: &[u8], sides: &[Vec<Item>], call: usize) {
        let name = String::from_utf8_lossy(name);
        for (number, side) in sides.iter().enumerate() {
            let line = match number {
                0 => format!("\n#if defined({CHOICE}{name}_{number})\n"),
                _ if number + 1 == sides.len() => "\n#else\n".into(),
                _ => format!("\n#elif defined({CHOICE}{name}_{number})\n"),
            };
            self.added(&line, call);
            self.items(side, call);
        }
        self.added("\n#endif\n", call);
    }

    /// The part that contains an offset, and the offset where it starts.
    pub fn part_at(&self, offset: usize) -> (usize, Part) {
        self.parts[self.number_of(offset)]
    }

    pub fn origin_at(&self, offset: usize) -> Option<Origin> {
        match self.part_at(offset).1 {
            Part::Replaced { origin, .. } => Some(origin),
            Part::Same(_) => None,
        }
    }

    /// The indexes of the tokens of the file that are in a replacement.
    pub fn originals(&self) -> impl Iterator<Item = u32> {
        self.parts.iter().filter_map(|(_, part)| match part {
            Part::Replaced {
                origin: Origin::Original(index) | Origin::Pasted(index),
                ..
            } => Some(*index),
            _ => None,
        })
    }

    /// The parts before an offset, the one that contains it included, and those after it.
    pub fn split_at(&self, offset: usize) -> (&[Placed], &[Placed]) {
        self.parts.split_at(self.number_of(offset) + 1)
    }

    /// The parts from an offset to another one, both included.
    pub fn between(&self, first: usize, last: usize) -> impl Iterator<Item = Part> {
        let parts = &self.parts[self.number_of(first)..=self.number_of(last)];
        parts.iter().map(|&(_, part)| part)
    }

    fn number_of(&self, offset: usize) -> usize {
        let start_of = |number: usize| self.parts.get(number).map_or(usize::MAX, |part| part.0);
        let last = self.last.get();
        for number in [last, last + 1] {
            if (start_of(number)..start_of(number + 1)).contains(&offset) {
                self.last.set(number);
                return number;
            }
        }
        let after = self.parts.partition_point(|&(start, _)| start <= offset);
        self.last.set(after.saturating_sub(1));
        self.last.get()
    }
}

saved_enum!(Context {
    File = 0,
    Header(id) = 1,
});
