//! Kconfig, and the Makefiles that use its options.

use super::{Kind, Name, lines, words};

/// What a definition of an option says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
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

pub(crate) fn names(text: &str) -> Vec<Name> {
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
                found.push(Name {
                    kind: Kind::Option,
                    text: name.into(),
                    word,
                    is_definition,
                });
            }
        }
    }
    found
}

/// `obj-$(CONFIG_USB) += usb.o`
pub(crate) fn in_makefile(text: &str) -> Vec<Name> {
    let lines = lines(text).filter(|(_, line)| !line.trim_start().starts_with('#'));
    let words = lines.flat_map(|(start, line)| words(line, start));
    let options = words.filter_map(|(word, name)| {
        let name = name.strip_prefix(PREFIX).filter(|name| !name.is_empty())?;
        Some(Name {
            kind: Kind::Option,
            text: name.into(),
            word: word.start + PREFIX.len()..word.end,
            is_definition: false,
        })
    });
    options.collect()
}

/// What comes after `config A`, until the next entry.
pub(crate) fn about(text: &str, start: usize) -> About {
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
    let mut found = About::default();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Language;
    use crate::tests::shown;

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
        assert_eq!(shown(Language::Kconfig, TEXT), expected);
        let text =
            "# $(CONFIG_OLD)\nobj-$(CONFIG_USB) += a.o\nifeq ($(CONFIG_SMP),y)\nCONFIG_ = 1\n";
        assert_eq!(shown(Language::Makefile, text), "-USB -SMP");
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
}
