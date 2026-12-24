//! The words that C and its compilers reserve, and the usual ways to name macros.
//!
//! C can't be read without knowing which names are types and which are macros. Here they are not
//! known: the place of each word decides, and its spelling when the place isn't enough.

use crate::code::Code;

pub(crate) const STORAGE: &[&str] = &[
    "static",
    "extern",
    "typedef",
    "inline",
    "__inline",
    "__inline__",
    "register",
    "auto",
    "_Thread_local",
    "thread_local",
    "__thread",
    "constexpr",
];
pub(crate) const QUALIFIERS: &[&str] = &[
    "const",
    "volatile",
    "restrict",
    "__const",
    "__const__",
    "__volatile__",
    "__volatile",
    "__restrict",
    "__restrict__",
    "_Atomic",
];
pub(crate) const TYPES: &[&str] = &[
    "void",
    "char",
    "short",
    "int",
    "long",
    "float",
    "double",
    "signed",
    "unsigned",
    "_Bool",
    "bool",
    "_Complex",
    "__signed__",
    "__signed",
    "__int128",
    "__int128_t",
    "_Float128",
    "__auto_type",
];
pub(crate) const TYPEOF: &[&str] = &["typeof", "__typeof__", "__typeof", "typeof_unqual"];
pub(crate) const TAGGED: &[&str] = &["struct", "union", "enum"];
/// Attributes with something in parentheses.
pub(crate) const ATTRIBUTES: &[&str] = &[
    "__attribute__",
    "__attribute",
    "__declspec",
    "_Alignas",
    "alignas",
    "asm",
    "__asm__",
    "__asm",
    "_Pragma",
    "__pragma",
];
pub(crate) const LONE_ATTRIBUTES: &[&str] = &["__extension__", "_Noreturn", "noreturn"];
pub(crate) const ASSERTS: &[&str] = &["_Static_assert", "static_assert"];
pub(crate) const STATEMENTS: &[&str] = &[
    "if", "else", "for", "while", "do", "switch", "case", "default", "return", "goto", "break",
    "continue",
];

/// The attributes whose arguments are values of the code, without their underscores.
pub(crate) const ATTRIBUTES_WITH_VALUES: &[&str] = &[
    "alias",
    "align",
    "aligned",
    "assume_aligned",
    "cleanup",
    "constructor",
    "copy",
    "destructor",
    "malloc",
    "section",
    "vector_size",
];

impl Code<'_, '_> {
    /// `NAME`: usually a macro.
    pub(crate) fn is_upper(&self, index: usize) -> bool {
        let text = self.text(index);
        text.len() > 1
            && text.iter().any(u8::is_ascii_uppercase)
            && !text.iter().any(u8::is_ascii_lowercase)
    }

    pub(crate) fn is_keyword(&self, index: usize) -> bool {
        is_keyword(&self.text(index))
    }

    /// `__name`: usually an attribute, or a macro that hides one.
    pub(crate) fn is_reserved(&self, index: usize) -> bool {
        self.text(index).starts_with(b"__")
    }

    pub(crate) fn is_macro_like(&self, index: usize) -> bool {
        self.is_reserved(index) || self.is_upper(index)
    }

    /// `__be16`, `u32`, `U32`...: always a type.
    pub(crate) fn is_sized_type(&self, index: usize) -> bool {
        let text = self.text(index);
        let sizes = [&b"8"[..], b"16", b"32", b"64", b"128"];
        let mut names = sizes.iter().filter_map(|size| text.strip_suffix(*size));
        names.any(|name| match name.strip_prefix(b"__") {
            Some(name) => !name.is_empty() && name.iter().all(u8::is_ascii_lowercase),
            None => matches!(name, b"u" | b"s" | b"U" | b"S"),
        })
    }
}

/// A word that can't be in a value.
pub(crate) fn is_type_or_statement(word: &[u8]) -> bool {
    let mut words = [STORAGE, QUALIFIERS, TYPES, TAGGED, STATEMENTS, ASSERTS]
        .into_iter()
        .flatten();
    words.any(|known| known.as_bytes() == word)
}

/// A word that C reserves: it is not replaced, even when the code defines it as a macro.
pub(crate) fn is_keyword(word: &[u8]) -> bool {
    const LISTS: &[&[&str]] = &[
        STORAGE,
        QUALIFIERS,
        TYPES,
        TYPEOF,
        TAGGED,
        ATTRIBUTES,
        LONE_ATTRIBUTES,
        ASSERTS,
        STATEMENTS,
        &["sizeof", "offsetof", "va_arg", "asm_inline"],
    ];
    let mut words = LISTS.iter().copied().flatten();
    words.any(|keyword| keyword.as_bytes() == word)
}
