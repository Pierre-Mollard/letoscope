//! Linker scripts: the names that they give to addresses, and those that they use.

use super::{Kind, Name, lines, without_comments, words};

/// The words of the language.
const WORDS: [&str; 34] = [
    "SECTIONS",
    "MEMORY",
    "PROVIDE",
    "PROVIDE_HIDDEN",
    "HIDDEN",
    "ALIGN",
    "BLOCK",
    "KEEP",
    "SORT",
    "SORT_BY_NAME",
    "SORT_BY_ALIGNMENT",
    "SORT_NONE",
    "SORT_BY_INIT_PRIORITY",
    "ASSERT",
    "ENTRY",
    "OUTPUT_ARCH",
    "OUTPUT_FORMAT",
    "ADDR",
    "LOADADDR",
    "SIZEOF",
    "ORIGIN",
    "LENGTH",
    "ABSOLUTE",
    "DEFINED",
    "MAX",
    "MIN",
    "BYTE",
    "SHORT",
    "LONG",
    "QUAD",
    "FILL",
    "INPUT",
    "GROUP",
    "NOLOAD",
];

pub(crate) fn names(text: &str) -> Vec<Name> {
    let clean = without_comments(text, &[]);
    let mut found = Vec::new();
    for (start, line) in lines(&clean) {
        if line.trim_start().starts_with('#') && !line.contains(';') && !line.contains('=') {
            continue;
        }
        let bytes = clean.as_bytes();
        for (word, name) in words(line, start) {
            let is_name =
                !WORDS.contains(&name) && !name.starts_with(|one: char| one.is_ascii_digit());
            // `.text`, `*(.init)`, `"a"`: sections and files.
            let before = word.start.checked_sub(1).map(|at| bytes[at]);
            let next = clean[word.end..].trim_start();
            let is_in_text = line[..word.start - start].matches('"').count() % 2 == 1;
            if !is_name
                || is_in_text
                || matches!(before, Some(b'.' | b'"' | b'/' | b'-' | b'*' | b'$'))
                || next.starts_with(['.', '/']) && !next.starts_with(". ")
            {
                continue;
            }
            let is_definition = next.starts_with('=') && !next.starts_with("==");
            let head = line[..word.start - start].trim_end();
            // `ENTRY(start)`, `ASSERT(_end < 1)`, `. = _end`
            let is_used = ["ENTRY(", "DEFINED(", "ASSERT(", "EXTERN("]
                .iter()
                .any(|start| head.ends_with(start))
                || head.contains('=') && name.starts_with('_')
                || head.contains("ASSERT(") && name.starts_with('_');
            if is_definition || is_used {
                found.push(Name {
                    kind: Kind::Symbol,
                    text: name.into(),
                    word,
                    is_definition,
                });
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use crate::Language;
    use crate::tests::shown;

    #[test]
    fn symbols() {
        let text = "\
ENTRY(start)
SECTIONS {
  .text : { _stext = .; *(.text .text.*) KEEP(*(.init)) }
  PROVIDE(end = .); /* no = 1 */
  __bss_size = _end - __bss_start;
  ASSERT(_end < 0x100, \"too _big\")
#define DATA \\
\t__start_data = .; \\
\tQUAD(0)
}
";
        let expected = "-start +_stext +end +__bss_size -_end -__bss_start -_end +__start_data";
        assert_eq!(shown(Language::LinkerScript, text), expected);
    }
}
