//! The usual ways to name macros and types.
//!
//! C can't be read without knowing which names are types and which are macros. Here they are not
//! known: the place of each word decides, and its spelling when the place isn't enough.

use crate::code::Code;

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
