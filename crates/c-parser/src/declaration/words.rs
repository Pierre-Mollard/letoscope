//! The words that C and its compilers reserve, and the usual ways to name macros.
//!
//! C can't be read without knowing which names are types and which are macros. Here they are not
//! known: the place of each word decides, and its spelling when the place isn't enough.

use crate::code::Code;

pub(super) const STORAGE: &[&str] = &[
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
pub(super) const QUALIFIERS: &[&str] = &[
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
pub(super) const TYPES: &[&str] = &[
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
];
pub(super) const TYPEOF: &[&str] = &["typeof", "__typeof__", "__typeof", "typeof_unqual"];
pub(super) const TAGGED: &[&str] = &["struct", "union", "enum"];
/// Attributes with something in parentheses.
pub(super) const ATTRIBUTES: &[&str] = &[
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
pub(super) const LONE_ATTRIBUTES: &[&str] = &["__extension__", "_Noreturn", "noreturn"];
pub(super) const ASSERTS: &[&str] = &["_Static_assert", "static_assert"];
pub(super) const STATEMENTS: &[&str] = &[
    "if", "else", "for", "while", "do", "switch", "case", "default", "return", "goto", "break",
    "continue",
];

impl Code<'_, '_> {
    /// `NAME`: usually a macro.
    pub(super) fn is_upper(&self, index: usize) -> bool {
        let text = self.text(index);
        text.len() > 1
            && text.iter().any(u8::is_ascii_uppercase)
            && !text.iter().any(u8::is_ascii_lowercase)
    }

    /// `__name`: usually an attribute, or a macro that hides one.
    pub(super) fn is_reserved(&self, index: usize) -> bool {
        self.text(index).starts_with(b"__")
    }

    pub(super) fn is_macro_like(&self, index: usize) -> bool {
        self.is_reserved(index) || self.is_upper(index)
    }
}
