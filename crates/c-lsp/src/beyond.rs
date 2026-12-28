//! The names that the C code shares with the other files of the project: Kconfig, device trees, assembly and linker scripts.

use std::fmt::Write as _;

use beyond_c::{About, Kind, Language};

use crate::hover::{block, quoted};

/// What the C code writes before the name of an option.
pub const OPTION: &str = "CONFIG_";

/// What it adds when the option is for a module.
const MODULE: &str = "_MODULE";

/// The property of a device tree, and the field of the drivers.
pub const COMPATIBLE: &str = "compatible";

/// The language of a file that is not C. A header is one of the project, even when it is for a linker script.
pub fn language_of(path: &str) -> Option<Language> {
    let is_code = path.ends_with(".h") || path.ends_with(".c");
    Language::of(path).filter(|_| !is_code)
}

/// What the C code can share at an offset: a name, or the text of a device.
pub fn shared_at(text: &[u8], offset: usize) -> Option<(Kind, String)> {
    let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    let offset = offset.min(text.len());
    let line_start = text[..offset]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    let line_end = text[offset..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(text.len(), |at| offset + at);
    let line = &text[line_start..line_end];
    let at = offset - line_start;
    // `{ .compatible = "vendor,chip" }`
    let has_property = line[..at]
        .windows(COMPATIBLE.len())
        .any(|part| part == COMPATIBLE.as_bytes());
    let quotes = line[..at].iter().filter(|byte| **byte == b'"').count();
    if has_property && quotes % 2 == 1 {
        let start = line[..at].iter().rposition(|byte| *byte == b'"')? + 1;
        let end = at + line[at..].iter().position(|byte| *byte == b'"')?;
        return Some((
            Kind::Device,
            String::from_utf8_lossy(&line[start..end]).into_owned(),
        ));
    }
    let start = line[..at]
        .iter()
        .rposition(|byte| !is_letter(byte))
        .map_or(0, |at| at + 1);
    let end = at
        + line[at..]
            .iter()
            .position(|byte| !is_letter(byte))
            .unwrap_or(line.len() - at);
    let word = String::from_utf8_lossy(&line[start..end]).into_owned();
    match word.strip_prefix(OPTION) {
        Some(option) if !option.is_empty() => Some((Kind::Option, option.to_owned())),
        _ => (!word.is_empty()).then_some((Kind::Symbol, word)),
    }
}

/// `USB` for `USB_MODULE`: Kconfig only has the first one.
pub fn without_module(option: &str) -> Option<&str> {
    option.strip_suffix(MODULE)
}

/// Without the places of the other processors, when the file of the question is for one of them: `arch/x86/lib/a.S` never
/// calls something of `arch/arm`.
pub fn same_processor<T>(places: Vec<T>, path: &str, path_of: impl Fn(&T) -> &str) -> Vec<T> {
    let folder = |path: &str| {
        let rest = path.strip_prefix("arch/")?;
        rest.split_once('/').map(|(name, _)| name.to_owned())
    };
    let own = folder(path);
    let is_own = |one: &T| folder(path_of(one)) == own;
    if own.is_none() || !places.iter().any(is_own) {
        return places;
    }
    let is_kept = |one: &T| folder(path_of(one)).is_none_or(|other| Some(other) == own);
    places.into_iter().filter(is_kept).collect()
}

/// The names that the C code has for something: `CONFIG_USB` and `CONFIG_USB_MODULE`.
pub fn names_in_c(kind: Kind, name: &str) -> Vec<String> {
    match kind {
        Kind::Option => vec![format!("{OPTION}{name}"), format!("{OPTION}{name}{MODULE}")],
        Kind::Symbol => vec![name.to_owned()],
        Kind::Device => Vec::new(),
    }
}

/// What Kconfig says of an option, for each of its definitions with its file and its line.
pub fn to_markdown(name: &str, found: &[(&About, String)]) -> String {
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
    fn processors() {
        let places = ["arch/arm/a.S", "arch/x86/a.S", "lib/a.c"];
        let kept = |path: &str| same_processor(places.to_vec(), path, |one| one).join(" ");
        assert_eq!(kept("arch/x86/b.S"), "arch/x86/a.S lib/a.c");
        assert_eq!(kept("arch/sh/b.S"), places.join(" "));
        assert_eq!(kept("lib/b.c"), places.join(" "));
    }

    #[test]
    fn what_is_shared() {
        let at = |text: &str| {
            let offset = text.find('^').unwrap();
            shared_at(text.replace('^', "").as_bytes(), offset)
        };
        assert_eq!(
            at("#ifdef CONFIG_^SMP\n"),
            Some((Kind::Option, "SMP".into()))
        );
        assert_eq!(
            at("a;\n  mem^cpy(a);\n"),
            Some((Kind::Symbol, "memcpy".into()))
        );
        let device = Some((Kind::Device, "a,b-1".into()));
        assert_eq!(
            at("\t{ .compatible = \"a,^b-1\", .data = \"c\" },\n"),
            device
        );
        assert_eq!(at("f(\"a,^b\");\n"), Some((Kind::Symbol, "b".into())));
        assert_eq!(at("a = ^ 1;"), None);
        assert_eq!(without_module("USB_MODULE"), Some("USB"));
    }
}
