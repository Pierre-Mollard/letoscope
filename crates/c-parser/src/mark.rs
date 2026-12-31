//! What C says about a word or a symbol, whatever is around it.
//!
//! It is found once, when the file is cut into tokens. The rest of the parser asks this question
//! many times for each token, and only has to compare two small numbers.

use crate::code::{Bracket, Shape};
use crate::saved_enum;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Mark {
    /// A name, or something else that says nothing alone.
    None,
    Type,
    /// `struct`, `union` or `enum`
    Tag,
    /// A type with something in parentheses: `typeof(a)`, `_BitInt(8)`.
    TypeOf,
    Storage,
    Qualifier,
    /// An attribute with something in parentheses.
    Attribute,
    /// The same, with a type or a value of the code.
    AlignAs,
    /// Linux defines it, for `asm __inline`.
    AsmInline,
    LoneAttribute,
    Assert,
    Statement,
    SizeOf,
    AlignOf,
    /// `offsetof` and `va_arg`: they are read like the name of a function.
    Macro,
    /// `__func__` and what looks like it.
    Value,
    Open(Shape),
    Close(Shape),
    /// `.` or `->`
    Access,
    /// `*`, or `^` for the blocks of Apple.
    Star,
    Semicolon,
    Comma,
}

const WORDS: &[(&[u8], Mark)] = &[
    (b"static", Mark::Storage),
    (b"extern", Mark::Storage),
    (b"typedef", Mark::Storage),
    (b"inline", Mark::Storage),
    (b"__inline", Mark::Storage),
    (b"__inline__", Mark::Storage),
    (b"register", Mark::Storage),
    (b"auto", Mark::Storage),
    (b"_Thread_local", Mark::Storage),
    (b"thread_local", Mark::Storage),
    (b"__thread", Mark::Storage),
    (b"constexpr", Mark::Storage),
    (b"const", Mark::Qualifier),
    (b"volatile", Mark::Qualifier),
    (b"restrict", Mark::Qualifier),
    (b"__const", Mark::Qualifier),
    (b"__const__", Mark::Qualifier),
    (b"__volatile__", Mark::Qualifier),
    (b"__volatile", Mark::Qualifier),
    (b"__restrict", Mark::Qualifier),
    (b"__restrict__", Mark::Qualifier),
    (b"_Atomic", Mark::Qualifier),
    (b"void", Mark::Type),
    (b"char", Mark::Type),
    (b"short", Mark::Type),
    (b"int", Mark::Type),
    (b"long", Mark::Type),
    (b"float", Mark::Type),
    (b"double", Mark::Type),
    (b"signed", Mark::Type),
    (b"unsigned", Mark::Type),
    (b"_Bool", Mark::Type),
    (b"bool", Mark::Type),
    (b"_Complex", Mark::Type),
    (b"__complex__", Mark::Type),
    (b"__complex", Mark::Type),
    (b"_Imaginary", Mark::Type),
    (b"__signed__", Mark::Type),
    (b"__signed", Mark::Type),
    (b"__int128", Mark::Type),
    (b"_Float16", Mark::Type),
    (b"__bf16", Mark::Type),
    (b"__fp16", Mark::Type),
    (b"_Float32", Mark::Type),
    (b"_Float64", Mark::Type),
    (b"_Float128", Mark::Type),
    (b"_Float32x", Mark::Type),
    (b"_Float64x", Mark::Type),
    (b"__float80", Mark::Type),
    (b"__float128", Mark::Type),
    (b"_Decimal32", Mark::Type),
    (b"_Decimal64", Mark::Type),
    (b"_Decimal128", Mark::Type),
    (b"__auto_type", Mark::Type),
    (b"typeof", Mark::TypeOf),
    (b"__typeof__", Mark::TypeOf),
    (b"__typeof", Mark::TypeOf),
    (b"typeof_unqual", Mark::TypeOf),
    (b"__typeof_unqual__", Mark::TypeOf),
    (b"__typeof_unqual", Mark::TypeOf),
    (b"_BitInt", Mark::TypeOf),
    (b"struct", Mark::Tag),
    (b"union", Mark::Tag),
    (b"enum", Mark::Tag),
    (b"__attribute__", Mark::Attribute),
    (b"__attribute", Mark::Attribute),
    (b"__declspec", Mark::Attribute),
    (b"asm", Mark::Attribute),
    (b"__asm__", Mark::Attribute),
    (b"__asm", Mark::Attribute),
    (b"_Pragma", Mark::Attribute),
    (b"__pragma", Mark::Attribute),
    (b"_Alignas", Mark::AlignAs),
    (b"alignas", Mark::AlignAs),
    (b"asm_inline", Mark::AsmInline),
    (b"__extension__", Mark::LoneAttribute),
    // These are before a value, and say nothing about it.
    (b"__real__", Mark::LoneAttribute),
    (b"__real", Mark::LoneAttribute),
    (b"__imag__", Mark::LoneAttribute),
    (b"__imag", Mark::LoneAttribute),
    (b"_Noreturn", Mark::LoneAttribute),
    (b"noreturn", Mark::LoneAttribute),
    (b"_Static_assert", Mark::Assert),
    (b"static_assert", Mark::Assert),
    (b"if", Mark::Statement),
    (b"else", Mark::Statement),
    (b"for", Mark::Statement),
    (b"while", Mark::Statement),
    (b"do", Mark::Statement),
    (b"switch", Mark::Statement),
    (b"case", Mark::Statement),
    (b"default", Mark::Statement),
    (b"return", Mark::Statement),
    (b"goto", Mark::Statement),
    (b"break", Mark::Statement),
    (b"continue", Mark::Statement),
    (b"sizeof", Mark::SizeOf),
    (b"_Alignof", Mark::AlignOf),
    (b"alignof", Mark::AlignOf),
    (b"__alignof__", Mark::AlignOf),
    (b"__alignof", Mark::AlignOf),
    (b"offsetof", Mark::Macro),
    (b"va_arg", Mark::Macro),
    (b"__func__", Mark::Value),
    (b"__FUNCTION__", Mark::Value),
    (b"__PRETTY_FUNCTION__", Mark::Value),
    (b"__VA_ARGS__", Mark::Value),
    (b"_Generic", Mark::Value),
    (b"__label__", Mark::Value),
];

/// The place of each word of the list, plus one. When two words have the same place, the second
/// one takes the next free place. Most names fall on an empty one.
const PLACES: [u8; 512] = {
    let mut places = [0; 512];
    let mut number = 0;
    while number < WORDS.len() {
        let mut place = place(WORDS[number].0);
        while places[place] != 0 {
            place = (place + 1) % places.len();
        }
        number += 1;
        places[place] = number as u8;
    }
    places
};

const LONGEST: usize = {
    let mut longest = 0;
    let mut number = 0;
    while number < WORDS.len() {
        if WORDS[number].0.len() > longest {
            longest = WORDS[number].0.len();
        }
        number += 1;
    }
    longest
};

#[inline]
const fn place(word: &[u8]) -> usize {
    let length = word.len();
    let (first, middle, last) = (word[0], word[length / 2], word[length - 1]);
    (first as usize * 7 + middle as usize * 31 + last as usize * 89 + length * 13) % 512
}

impl Mark {
    #[inline]
    pub fn of_word(word: &[u8]) -> Self {
        if word.is_empty() || word.len() > LONGEST {
            return Self::None;
        }
        let mut place = place(word);
        loop {
            let Some(number) = PLACES[place].checked_sub(1) else {
                return Self::None;
            };
            let (known, mark) = WORDS[usize::from(number)];
            if *known == *word {
                return mark;
            }
            place = (place + 1) % PLACES.len();
        }
    }

    /// Some old keyboards had no brackets: C also accepts `<%`, `%>`, `<:` and `:>`.
    #[inline]
    pub fn of_symbol(symbol: &[u8]) -> Self {
        match symbol {
            b"(" => Self::Open(Shape::Round),
            b")" => Self::Close(Shape::Round),
            b"[" | b"<:" => Self::Open(Shape::Square),
            b"]" | b":>" => Self::Close(Shape::Square),
            b"{" | b"<%" => Self::Open(Shape::Curly),
            b"}" | b"%>" => Self::Close(Shape::Curly),
            b"." | b"->" => Self::Access,
            b"*" | b"^" => Self::Star,
            b";" => Self::Semicolon,
            b"," => Self::Comma,
            _ => Self::None,
        }
    }

    #[inline]
    pub fn bracket(self) -> Option<Bracket> {
        match self {
            Self::Open(shape) => Some(Bracket::Open(shape)),
            Self::Close(shape) => Some(Bracket::Close(shape)),
            _ => None,
        }
    }

    /// An attribute with something in parentheses.
    #[inline]
    pub fn is_attribute(self) -> bool {
        matches!(self, Self::Attribute | Self::AlignAs)
    }

    /// A word that C reserves: it is not replaced, even when the code defines it as a macro.
    #[inline]
    pub fn is_keyword(self) -> bool {
        !matches!(self, Self::None | Self::AlignOf | Self::Value)
    }

    /// A word that can't be in a value.
    pub fn is_type_or_statement(self) -> bool {
        use Mark::*;
        matches!(self, Storage | Qualifier | Type | Tag | Statement | Assert)
    }
}

saved_enum!(Mark {
    None = 0, Type = 1, Tag = 2, TypeOf = 3, Storage = 4, Qualifier = 5, Attribute = 6, AlignAs = 7, AsmInline = 8,
    LoneAttribute = 9, Assert = 10, Statement = 11, SizeOf = 12, AlignOf = 13, Macro = 14, Value = 15, Open(shape) = 16,
    Close(shape) = 17, Access = 18, Star = 19, Semicolon = 20, Comma = 21,
});
