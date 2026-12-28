//! The names of the options, as they are written: where Kconfig describes each one, and where Kconfig and the Makefiles use it.
//! For an editor: nothing is said of the values here.

mod settle;

use std::collections::HashMap;
use std::ops::Range;

pub use settle::{SettledOption, settle_option};

/// The name of an option in a file, without `CONFIG_`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptionName {
    pub name: Box<str>,
    /// Its offsets in the file, in bytes.
    pub word: Range<usize>,
    pub is_definition: bool,
}

/// A place where an option is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptionPlace<'i> {
    pub path: &'i str,
    pub start: usize,
    pub length: usize,
}

/// All the options of a project.
#[derive(Debug, Default)]
pub struct OptionIndex {
    files: Vec<Box<str>>,
    options: HashMap<Box<str>, Found>,
    about: HashMap<(u32, u32), OptionText>,
}

/// A file, an offset, and a length.
type Known = (u32, u32, u32);

#[derive(Debug, Default)]
struct Found {
    definitions: Vec<Known>,
    uses: Vec<Known>,
}

fn is_kconfig(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ends = [".kconfig", "Kconfig.projbuild"];
    name.starts_with("Kconfig") || name == "Config.in" || ends.iter().any(|end| name.ends_with(end))
}

fn is_makefile(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let is_whole = matches!(name, "Makefile" | "Kbuild" | "GNUmakefile");
    is_whole || name.starts_with("Makefile.") || name.ends_with(".mk")
}

/// Whether the name of a file says that it can have options: Kconfig, or a Makefile.
pub fn has_options(path: &str) -> bool {
    is_kconfig(path) || is_makefile(path)
}

/// The options of a file, in order. Nothing when [`has_options`] is false.
pub fn options_in(path: &str, text: &str) -> Vec<OptionName> {
    let mut found = match (is_kconfig(path), is_makefile(path)) {
        (true, _) => in_kconfig(text),
        (_, true) => in_makefile(text),
        _ => Vec::new(),
    };
    found.sort_by_key(|one| (one.word.start, !one.is_definition));
    found.dedup_by_key(|one| one.word.start);
    found
}

impl OptionIndex {
    pub fn add(&mut self, path: &str, text: &str) {
        let options = options_in(path, text);
        if options.is_empty() {
            return;
        }
        let file = self.files.len() as u32;
        self.files.push(path.into());
        for one in options {
            let place = (file, one.word.start as u32, one.word.len() as u32);
            if one.is_definition {
                self.about
                    .insert((place.0, place.1), about(text, one.word.start));
            }
            let found = self.options.entry(one.name).or_default();
            match one.is_definition {
                true => found.definitions.push(place),
                false => found.uses.push(place),
            }
        }
    }

    /// Adds the files of another one.
    pub fn join(&mut self, other: Self) {
        let first = self.files.len() as u32;
        self.files.extend(other.files);
        let moved = |(file, start, length): Known| (file + first, start, length);
        for (name, found) in other.options {
            let known = self.options.entry(name).or_default();
            known
                .definitions
                .extend(found.definitions.into_iter().map(moved));
            known.uses.extend(found.uses.into_iter().map(moved));
        }
        let about = other.about.into_iter();
        self.about
            .extend(about.map(|((file, start), about)| ((file + first, start), about)));
    }

    fn places(&self, name: &str, list: impl Fn(&Found) -> &[Known]) -> Vec<OptionPlace<'_>> {
        let list = self.options.get(name).map_or(&[][..], list);
        let places = list.iter().map(|&(file, start, length)| OptionPlace {
            path: &self.files[file as usize],
            start: start as usize,
            length: length as usize,
        });
        let mut places: Vec<_> = places.collect();
        places.sort_by_key(|one| (one.path, one.start));
        places
    }

    /// Where Kconfig describes it: several architectures can have the same one.
    pub fn definitions(&self, name: &str) -> Vec<OptionPlace<'_>> {
        self.places(name, |found| &found.definitions)
    }

    pub fn uses(&self, name: &str) -> Vec<OptionPlace<'_>> {
        self.places(name, |found| &found.uses)
    }

    /// What Kconfig says of it, from the place of one of its definitions.
    pub fn about(&self, place: OptionPlace) -> Option<&OptionText> {
        let file = self.files.iter().position(|path| **path == *place.path)?;
        self.about.get(&(file as u32, place.start as u32))
    }
}

/// What a definition of an option says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptionText {
    /// `bool`, `tristate`, `int`, `hex` or `string`.
    pub kind: Option<Box<str>>,
    /// The text of the menu.
    pub title: Option<Box<str>>,
    pub depends: Vec<Box<str>>,
    pub help: Option<Box<str>>,
}

const PREFIX: &str = "CONFIG_";

/// The first words of a line whose other words can be options.
const EXPRESSIONS: [&str; 16] = [
    "depends",
    "select",
    "imply",
    "default",
    "if",
    "visible",
    "range",
    "def_bool",
    "def_tristate",
    "def_int",
    "def_hex",
    "def_string",
    "bool",
    "tristate",
    "int",
    "prompt",
];

fn width(line: &str) -> usize {
    let mut width = 0;
    for letter in line.chars() {
        match letter {
            ' ' => width += 1,
            '\t' => width = (width / 8 + 1) * 8,
            _ => break,
        }
    }
    width
}

fn first_word(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or_default()
}

/// The lines without the help texts. A help goes on as long as its lines are not less indented than the first one.
fn code(text: &str) -> impl Iterator<Item = (usize, &str)> {
    // `None` outside of a help, then its indentation once it is known.
    let mut help: Option<Option<usize>> = None;
    lines(text).filter(move |(_, line)| {
        if line.trim().is_empty() {
            return false;
        }
        if let Some(indent) = &mut help {
            let own = width(line);
            let least = *indent.get_or_insert(own);
            if own >= least && own > 0 {
                return false;
            }
            help = None;
        }
        if matches!(line.trim(), "help" | "---help---") {
            help = Some(None);
            return false;
        }
        true
    })
}

fn in_kconfig(text: &str) -> Vec<OptionName> {
    let mut found = Vec::new();
    // `depends on A && \`
    let mut goes_on = false;
    for (start, line) in code(text) {
        let first = first_word(line);
        let was_going_on = std::mem::replace(&mut goes_on, line.trim_end().ends_with('\\'));
        let is_definition = matches!(first, "config" | "menuconfig");
        if !is_definition && !was_going_on && !EXPRESSIONS.contains(&first) {
            continue;
        }
        let line = line.split(" #").next().unwrap_or(line);
        let skipped = if was_going_on { 0 } else { 1 };
        for (word, name) in words(line, start).skip(skipped) {
            let before = &line[..word.start - start];
            let is_in_text = before.matches('"').count() % 2 == 1;
            if is_in_text || before.ends_with('\'') {
                continue;
            }
            let is_name =
                name.bytes().any(|byte| byte.is_ascii_uppercase()) && !name.starts_with("0x");
            if is_definition || is_name {
                found.push(OptionName {
                    name: name.into(),
                    word,
                    is_definition,
                });
            }
        }
    }
    found
}

/// `obj-$(CONFIG_USB) += usb.o`
fn in_makefile(text: &str) -> Vec<OptionName> {
    let lines = lines(text).filter(|(_, line)| !line.trim_start().starts_with('#'));
    let words = lines.flat_map(|(start, line)| words(line, start));
    let options = words.filter_map(|(word, name)| {
        let name = name.strip_prefix(PREFIX).filter(|name| !name.is_empty())?;
        Some(OptionName {
            name: name.into(),
            word: word.start + PREFIX.len()..word.end,
            is_definition: false,
        })
    });
    options.collect()
}

/// What comes after `config A`, until the next entry.
fn about(text: &str, start: usize) -> OptionText {
    const ENDS: [&str; 13] = [
        "config",
        "menuconfig",
        "choice",
        "endchoice",
        "menu",
        "endmenu",
        "source",
        "if",
        "endif",
        "comment",
        "mainmenu",
        "rsource",
        "orsource",
    ];
    let mut found = OptionText::default();
    let mut help: Option<Vec<&str>> = None;
    let mut indent = 0;
    for line in text[start..].lines().skip(1) {
        if let Some(lines) = &mut help {
            let own = width(line);
            if lines.is_empty() {
                if line.trim().is_empty() {
                    continue;
                }
                indent = own;
            }
            if line.trim().is_empty() || own >= indent && own > 0 {
                lines.push(line);
                continue;
            }
            break;
        }
        let first = first_word(line);
        if ENDS.contains(&first) {
            break;
        }
        let rest = line
            .trim_start()
            .strip_prefix(first)
            .unwrap_or_default()
            .trim();
        match first {
            "help" | "---help---" => help = Some(Vec::new()),
            "bool" | "tristate" | "int" | "hex" | "string" | "prompt" => {
                if first != "prompt" {
                    found.kind = Some(first.into());
                }
                let title = rest.split(['"', '\'']).nth(1);
                found.title = title.map(Into::into).or(found.title);
            }
            "def_bool" | "def_tristate" => {
                found.kind = Some(first.trim_start_matches("def_").into())
            }
            "depends" => found
                .depends
                .push(rest.strip_prefix("on").unwrap_or(rest).trim().into()),
            _ => {}
        }
    }
    found.help = help.map(|lines| {
        let lines = lines.iter().map(|line| line.trim_start());
        lines.collect::<Vec<_>>().join("\n").trim().into()
    });
    found
}

/// The words of a line that can be a name, with their offsets from the start of the text.
fn words(line: &str, start: usize) -> impl Iterator<Item = (Range<usize>, &str)> {
    let is_letter = |one: char| one.is_ascii_alphanumeric() || one == '_';
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = &line[at..];
        let first = at + rest.find(is_letter)?;
        let end = line[first..]
            .find(|one| !is_letter(one))
            .map_or(line.len(), |end| first + end);
        at = end;
        Some((start + first..start + end, &line[first..end]))
    })
}

/// The lines of a text, with their offsets.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    text.split_inclusive('\n').map(move |line| {
        let own = start;
        start += line.len();
        (own, line.trim_end_matches(['\n', '\r']))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `+name` for a definition, `-name` for a use.
    fn shown(path: &str, text: &str) -> String {
        let names = options_in(path, text).into_iter().map(|one| {
            assert_eq!(text[one.word.clone()], *one.name);
            format!("{}{}", if one.is_definition { '+' } else { '-' }, one.name)
        });
        names.collect::<Vec<_>>().join(" ")
    }

    const TEXT: &str = "\
# config OLD
config SMP
\tbool \"Symmetric SMP\" if EXPERT
\tdepends on X86 && \\
\t\t!UML
\tselect GENERIC_IDLE if m
\tdefault y
\thelp
\t  Says SMP is
\t  good.

\t  config NOT
menuconfig USB
\ttristate \"USB\"
if USB
source \"drivers/USB/Kconfig\"
endif
";

    #[test]
    fn options() {
        let expected = "+SMP -EXPERT -X86 -UML -GENERIC_IDLE +USB -USB";
        assert_eq!(shown("arch/x86/Kconfig.cpu", TEXT), expected);
        let text =
            "# $(CONFIG_OLD)\nobj-$(CONFIG_USB) += a.o\nifeq ($(CONFIG_SMP),y)\nCONFIG_ = 1\n";
        assert_eq!(shown("fs/Makefile", text), "-USB -SMP");
    }

    #[test]
    fn what_is_said() {
        let found = about(TEXT, TEXT.find("SMP").unwrap());
        assert_eq!(found.kind.as_deref(), Some("bool"));
        assert_eq!(found.title.as_deref(), Some("Symmetric SMP"));
        assert_eq!(
            found.help.as_deref(),
            Some("Says SMP is\ngood.\n\nconfig NOT")
        );
        let found = about(TEXT, TEXT.find("USB").unwrap());
        assert_eq!((found.title.as_deref(), found.help), (Some("USB"), None));
    }

    #[test]
    fn index() {
        let mut one = OptionIndex::default();
        one.add("a.mk", "obj-$(CONFIG_A) += a.o\n");
        one.add("a.c", "CONFIG_A");
        let mut other = OptionIndex::default();
        other.add("Kconfig", "config A\n\tbool \"B\"\n");
        one.join(other);
        let place = one.definitions("A")[0];
        assert_eq!((place.path, place.start, place.length), ("Kconfig", 7, 1));
        assert_eq!(one.about(place).unwrap().title.as_deref(), Some("B"));
        assert_eq!(one.uses("A").len(), 1);
        assert!(one.definitions("B").is_empty());
    }
}
