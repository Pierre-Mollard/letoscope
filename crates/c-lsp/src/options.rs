//! The options of Kconfig, that the C code writes `CONFIG_X`, and the files that are not C.

use std::fmt::Write as _;
use std::ops::Range;

use build_files::{OptionText, has_options, options_in};
use c_linker_load::has_other_names;

use crate::hover::{block, quoted};

/// What the C code writes before the name of an option.
const PREFIX: &str = "CONFIG_";

/// What it adds when the option is for a module.
const MODULE: &str = "_MODULE";

/// Whether a file is in another language that is followed. A header is one of the C code, even for a linker script.
pub fn is_elsewhere(path: &str) -> bool {
    let is_code = path.ends_with(".h") || path.ends_with(".c");
    !is_code && (has_options(path) || has_other_names(path))
}

/// The option under the cursor in some C code, without `CONFIG_`.
pub fn option_at(text: &[u8], offset: usize) -> Option<String> {
    let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    let offset = offset.min(text.len());
    let start = text[..offset].iter().rposition(|byte| !is_letter(byte));
    let start = start.map_or(0, |at| at + 1);
    let end = text[offset..].iter().position(|byte| !is_letter(byte));
    let end = end.map_or(text.len(), |length| offset + length);
    let word = std::str::from_utf8(&text[start..end]).ok()?;
    let name = word.strip_prefix(PREFIX)?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// `USB` for `USB_MODULE`: Kconfig only has the first one.
pub fn without_module(option: &str) -> Option<&str> {
    option.strip_suffix(MODULE)
}

/// The user can write `CONFIG_X` or `X`.
pub fn without_prefix(name: &str) -> &str {
    name.strip_prefix(PREFIX).unwrap_or(name)
}

/// Whether a word can be the name of an option.
pub fn is_name(name: &str) -> bool {
    let is_letter = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    !name.is_empty() && name.bytes().all(is_letter)
}

/// What a renaming of an option changes in a file, and what is not sure.
#[derive(Debug, Default)]
pub struct OptionChange {
    pub sure: Vec<(Range<usize>, String)>,
    pub unsure: Vec<(Range<usize>, String)>,
}

impl OptionChange {
    pub fn new(path: &str, text: &[u8], old: &str, new: &str) -> Self {
        let mut sure = Vec::new();
        for (old, new) in names_in_c(old).into_iter().zip(names_in_c(new)) {
            let found = c_ide::words(text, old.as_bytes());
            sure.extend(found.map(|word| (word, new.clone())));
        }
        // In a Makefile, the option is a part of `CONFIG_X`.
        let own = options_in(path, &c_linker_load::text_of(text)).into_iter();
        let own = own.filter(|one| *one.name == *old).map(|one| one.word);
        let mut own: Vec<_> = own.collect();
        let mut unsure = Vec::new();
        for word in c_ide::words(text, old.as_bytes()) {
            let before = &text[..word.start];
            if is_argument(before) && text[word.end..].starts_with(b")") {
                own.push(word);
            } else if is_built(before) {
                unsure.push((word, new.to_owned()));
            }
        }
        for word in own {
            let is_new =
                |(one, _): &(Range<usize>, _)| one.end <= word.start || word.end <= one.start;
            if sure.iter().all(is_new) {
                sure.push((word, new.to_owned()));
            }
        }
        sure.sort_by_key(|(word, _)| word.start);
        Self { sure, unsure }
    }
}

/// `CONFIG_IS_ENABLED(`, that U-Boot has: its argument is an option without `CONFIG_`.
fn is_argument(before: &[u8]) -> bool {
    let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    let Some(before) = before.strip_suffix(b"(") else {
        return false;
    };
    let start = before.iter().rposition(|byte| !is_letter(byte));
    before[start.map_or(0, |at| at + 1)..].starts_with(PREFIX.as_bytes())
}

/// `CONFIG_$(PHASE_)`, in a Makefile: what follows is the end of the name of several options.
fn is_built(before: &[u8]) -> bool {
    let start = before.iter().rposition(|byte| *byte == b'$');
    before.ends_with(b")")
        && start.is_some_and(|start| before[..start].ends_with(PREFIX.as_bytes()))
}

/// The names that the C code has for an option.
pub fn names_in_c(name: &str) -> [String; 2] {
    [format!("{PREFIX}{name}"), format!("{PREFIX}{name}{MODULE}")]
}

/// What Kconfig says of an option, for each of its definitions with its file and its line.
pub fn to_markdown(name: &str, found: &[(&OptionText, String)]) -> String {
    /// The most definitions that are shown.
    const MOST: usize = 4;
    let parts = found.iter().take(MOST).map(|(about, place)| {
        let mut out = String::new();
        let mut head = format!("config {name}");
        if let Some(kind) = &about.kind {
            let _ = write!(head, "\n\t{kind}");
            if let Some(title) = &about.title {
                let _ = write!(head, " \"{title}\"");
            }
        }
        for depends in &about.depends {
            let _ = write!(head, "\n\tdepends on {depends}");
        }
        block(&mut out, "kconfig", &head);
        if let Some(help) = &about.help {
            block(&mut out, "text", help);
        }
        out + &quoted(place)
    });
    let mut parts: Vec<String> = parts.collect();
    if found.len() > MOST {
        parts.push(format!("and {} more", found.len() - MOST));
    }
    parts.join("\n\n---\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_under_the_cursor() {
        let at = |text: &str| {
            let offset = text.find('^').unwrap();
            option_at(text.replace('^', "").as_bytes(), offset)
        };
        assert_eq!(at("#ifdef CONFIG_^SMP\n").as_deref(), Some("SMP"));
        assert_eq!(at("^CONFIG_A").as_deref(), Some("A"));
        assert_eq!(at("a;\n  mem^cpy(a);\n"), None);
        assert_eq!(at("CONFIG_^ 1"), None);
        assert_eq!(without_module("USB_MODULE"), Some("USB"));
    }

    #[test]
    fn other_files() {
        assert!(is_elsewhere("Kconfig") && is_elsewhere("a.S") && is_elsewhere("vmlinux.lds.S"));
        assert!(!is_elsewhere("vmlinux.lds.h") && !is_elsewhere("a.c") && !is_elsewhere("README"));
    }

    /// The text after the change, with `?` before what is not sure.
    fn renamed(path: &str, text: &str) -> String {
        let change = OptionChange::new(path, text.as_bytes(), "FIT", "NEW");
        let unsure = change
            .unsure
            .into_iter()
            .map(|(word, _)| (word.start..word.start, "?".to_owned()));
        let mut all: Vec<_> = change.sure.into_iter().chain(unsure).collect();
        all.sort_by_key(|(word, _)| word.start);
        let mut out = text.to_owned();
        for (word, new) in all.into_iter().rev() {
            out.replace_range(word, &new);
        }
        out
    }

    #[test]
    fn changes_of_an_option() {
        assert_eq!(
            renamed(
                "a.c",
                "#if CONFIG_IS_ENABLED(FIT) || defined(CONFIG_FIT) // FIT(FIT) CONFIG_SPL_FIT CONFIG_FIT_MODULE\n"
            ),
            "#if CONFIG_IS_ENABLED(NEW) || defined(CONFIG_NEW) // FIT(FIT) CONFIG_SPL_FIT CONFIG_NEW_MODULE\n"
        );
        assert_eq!(
            renamed(
                "Makefile",
                "obj-$(CONFIG_$(PHASE_)FIT) += a.o\nobj-$(CONFIG_FIT) += FIT.o\n"
            ),
            "obj-$(CONFIG_$(PHASE_)?FIT) += a.o\nobj-$(CONFIG_NEW) += FIT.o\n"
        );
        assert_eq!(
            renamed(
                "Kconfig",
                "config FIT\n\tbool \"FIT\"\nconfig A\n\tdepends on FIT\n"
            ),
            "config NEW\n\tbool \"FIT\"\nconfig A\n\tdepends on NEW\n"
        );
    }
}
