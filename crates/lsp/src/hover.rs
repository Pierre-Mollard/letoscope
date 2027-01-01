//! The text that the editor shows about a name.

use std::fmt::Write as _;

use c_queries::{Described, Doc, Hover, Layout, Measured, Shown, Sure};

/// More lines of a comment than this are cut.
const MOST_LINES: usize = 20;

/// The names of an `#include` that are listed.
const MOST_USED: usize = 20;

/// `line` gives the line of a definition, from 1. `made` gives the path in the project of a header that its build made.
pub fn to_markdown(
    found: &Hover,
    line: impl Fn(&Shown) -> Option<usize>,
    made: impl Fn(&str) -> Option<(String, &'static str)>,
) -> String {
    let mut parts = Vec::new();
    if found.is_left_out {
        parts.push("Not in the selected build".into());
    } else if let Some(doubt) = doubt(found) {
        parts.push(doubt);
    }
    parts.extend(found.shown.iter().enumerate().map(|(number, one)| {
        let mut out = String::new();
        if !one.code.is_empty() {
            block(&mut out, "c", &one.code);
        }
        for note in &one.notes {
            let _ = write!(out, "{note}\n\n");
        }
        // The definitions of several builds often share the comment of their declaration.
        let mut before = found.shown[..number].iter();
        let is_known = before.any(|other| other.comment == one.comment);
        if let Some(comment) = one.comment.as_ref().filter(|_| !is_known) {
            if let Some(doc) = Doc::read(comment) {
                out += &page(&doc);
            } else {
                let count = comment.lines().count();
                let mut kept: Vec<_> = comment.lines().take(MOST_LINES).collect();
                let more = format!("... {} more lines", count.saturating_sub(MOST_LINES));
                if count > MOST_LINES {
                    kept.push(&more);
                }
                // As it is written: a star or a line of it means nothing in Markdown.
                block(&mut out, "text", &kept.join("\n"));
            }
        }
        if let Some(becomes) = &one.becomes {
            block(
                &mut out,
                "c",
                &shortened_lines(&format!("// becomes\n{becomes}")),
            );
        }
        if let Some(value) = one.value {
            let hexadecimal = if value > 9 {
                format!(" ({value:#x})")
            } else {
                String::new()
            };
            let _ = write!(out, "= {value}{hexadecimal}\n\n");
        }
        out += &measures(&one.measured);
        let made = made(&one.path);
        let path = made.as_ref().map_or(&one.path, |(path, _)| path);
        out += &quoted(&match line(one).filter(|_| !one.code.is_empty()) {
            Some(line) => format!("{path}:{line}"),
            None => path.clone(),
        });
        if let Some((_, why)) = made {
            let _ = write!(out, ", {why}");
        }
        if let Some(inside) = &one.inside {
            let _ = write!(out, ", in {}", quoted(inside));
        }
        if let Some(when) = &one.when {
            let _ = write!(out, ", when {}", quoted(&shortened(when, MOST_SHOWN)));
        }
        out
    }));
    let left = found.count.saturating_sub(found.shown.len());
    if left > 0 && !found.shown.is_empty() {
        parts.push(format!("and {left} more"));
    }
    if found.others > 0 {
        parts.push(format!("{} in other builds", found.others));
    }
    if let Some(include) = &found.include {
        parts.push(format!("Given by {}", quoted(include)));
    }
    if !found.used.is_empty() {
        let used = found
            .used
            .iter()
            .take(MOST_USED)
            .map(|(name, count)| match count {
                1 => quoted(name),
                _ => format!("{} ({count} times)", quoted(name)),
            });
        let mut used: Vec<String> = used.collect();
        if found.used.len() > MOST_USED {
            used.push(format!("and {} others", found.used.len() - MOST_USED));
        }
        parts.push(format!("Used here: {}", used.join(", ")));
    }
    parts.join("\n\n---\n\n")
}

/// The value, the size, and how a structure is made.
fn measures(all: &[Measured]) -> String {
    let mut out = String::new();
    // `24 bytes on 64 bits, 16 bytes on 32 bits`
    let mut line = |title: &str, show: &dyn Fn(&Measured) -> Option<String>| {
        let mut found: Vec<(String, Option<u8>)> = Vec::new();
        for one in all {
            if let Some(text) = show(one) {
                match found.last_mut() {
                    Some((known, bits)) if *known == text => *bits = None,
                    _ => found.push((text, one.bits)),
                }
            }
        }
        let found = found.into_iter().map(|(text, bits)| match bits {
            Some(bits) => format!("{text} on {bits} bits"),
            None => text,
        });
        let found: Vec<String> = found.collect();
        if !found.is_empty() {
            let _ = write!(out, "{title}{}\n\n", found.join("; "));
        }
    };
    line("= ", &|one| {
        one.value.map(|value| match value {
            10.. => format!("{value} ({value:#x})"),
            _ => value.to_string(),
        })
    });
    line("**Size** ", &|one| {
        let size = one.size?;
        // Most of the time, it is what everybody expects.
        let is_usual = size.align == size.size || size.align == 1;
        let align = match is_usual {
            true => String::new(),
            false => format!(", aligned on {}", size.align),
        };
        Some(format!("{}{align}", bytes(size.size)))
    });
    line("Its ", &|one| {
        let what = one.depends_on_build?;
        Some(format!("{what} depends on the build"))
    });
    line("**Place** ", &|one| {
        let field = one.field.as_ref()?;
        let hole = match one.hole {
            0 => String::new(),
            hole => format!(", then {} that nothing uses", bits(hole)),
        };
        let start = field.start / 8;
        Some(if field.is_bits {
            let first = field.start % 8;
            format!(
                "{} of byte {start}, from bit {first}{hole}",
                bits_of(field.length)
            )
        } else {
            format!("byte {start}, {}{hole}", bytes(field.length / 8))
        })
    });
    let layout = all
        .iter()
        .find_map(|one| Some((one.layout.as_ref()?, one.bits)));
    if let Some((layout, processor)) = layout.filter(|(layout, _)| layout.fields.len() > 1) {
        block(&mut out, "text", &table(layout, processor));
    }
    out
}

fn bytes(count: u64) -> String {
    match count {
        1 => "1 byte".into(),
        _ => format!("{count} bytes"),
    }
}

fn bits_of(count: u64) -> String {
    match count {
        1 => "1 bit".into(),
        _ => format!("{count} bits"),
    }
}

/// Some space, in bytes when it can be.
fn bits(count: u64) -> String {
    match count % 8 {
        0 => bytes(count / 8),
        _ => bits_of(count),
    }
}

/// Where each field is, with the holes.
fn table(layout: &Layout, processor: Option<u8>) -> String {
    /// More fields than this are cut.
    const MOST: usize = 24;
    let head = processor.map_or(String::new(), |bits| format!("  on {bits} bits"));
    let mut lines = vec![format!(" byte  size{head}")];
    let fields = layout.fields.iter();
    let fields: Vec<_> = fields
        .filter(|field| !field.is_inside || layout.is_union)
        .collect();
    for field in fields.iter().take(MOST) {
        let start = field.start / 8;
        let name = &field.name;
        lines.push(if field.is_bits {
            let first = field.start % 8;
            format!(
                "{start:5}        {name}, {} from bit {first}",
                bits_of(field.length)
            )
        } else {
            format!("{start:5} {:5}  {name}", field.length / 8)
        });
        let hole = layout.hole_after(field);
        if hole > 0 {
            lines.push(match hole % 8 {
                0 => format!("      {:5}  (nothing)", hole / 8),
                _ => format!("             ({} of nothing)", bits_of(hole)),
            });
        }
    }
    if fields.len() > MOST {
        lines.push(format!("... {} more fields", fields.len() - MOST));
    }
    if layout.size.is_none() {
        lines.push("... then it depends on the build, or on something that isn't known".into());
    }
    lines.join("\n")
}

/// A documentation comment: always in the same order, whatever its style.
fn page(doc: &Doc) -> String {
    let mut out = String::new();
    let mut text = |title: &str, text: &str| {
        if text.is_empty() {
            return;
        }
        // A list or some code starts on its own line.
        let is_apart = text.starts_with("- ") || text.starts_with("```");
        let between = if is_apart { "\n\n" } else { " " };
        match title {
            "" => out += text,
            _ => out += &format!("**{title}**{between}{text}"),
        }
        out += "\n\n";
    };
    let list = |all: &[Described]| {
        let lines = all.iter().map(|one| {
            let way = one.way.as_ref().map(|way| format!(" ({way})"));
            let way = way.unwrap_or_default();
            // The next lines stay in the list.
            let text = one.text.replace('\n', "\n  ");
            let between = if text.is_empty() { "" } else { ": " };
            format!("- {}{way}{between}{text}", quoted(&one.name))
        });
        lines.collect::<Vec<_>>().join("\n")
    };
    text("", &first_lines(&doc.text));
    let title = if doc.are_fields {
        "Fields"
    } else {
        "Parameters"
    };
    text(title, &list(&doc.parameters));
    let values = list(&doc.values);
    match (doc.returns.is_empty(), values.is_empty()) {
        (false, false) => text("Returns", &format!("{}\n\n{values}", doc.returns)),
        (true, _) => text("Returns", &values),
        (_, true) => text("Returns", &doc.returns),
    }
    for (title, note) in &doc.notes {
        text(title, &first_lines(note));
    }
    out
}

/// The first lines of a text in Markdown.
fn first_lines(text: &str) -> String {
    let count = text.lines().count();
    if count <= MOST_LINES {
        return text.to_owned();
    }
    let kept: Vec<_> = text.lines().take(MOST_LINES).collect();
    let is_open = kept.iter().filter(|line| line.starts_with("```")).count() % 2 == 1;
    let end = if is_open { "\n```" } else { "" };
    format!(
        "{}{end}\n\n... {} more lines",
        kept.join("\n"),
        count - MOST_LINES
    )
}

/// Only what a server that reads one build can't say: the other builds, and the doubts. `None` when there is nothing of it.
pub fn of_builds(found: &Hover, line: impl Fn(&Shown) -> Option<usize>) -> Option<String> {
    let has_builds = found.is_left_out
        || found.others > 0
        || matches!(found.sure, Sure::DependsOnBuild | Sure::CantTell)
        || found.shown.iter().any(|one| one.when.is_some());
    if !has_builds {
        return None;
    }
    let without_code = |one: &Shown| Shown {
        code: String::new(),
        comment: None,
        becomes: None,
        value: None,
        measured: Vec::new(),
        path: line(one).map_or_else(|| one.path.clone(), |line| format!("{}:{line}", one.path)),
        ..one.clone()
    };
    let shown = found.shown.iter().map(without_code).collect();
    let found = Hover {
        shown,
        include: None,
        used: Vec::new(),
        ..found.clone()
    };
    Some(to_markdown(&found, |_| None, |_| None).replace("\n\n---\n\n", "\n\n"))
}

/// The first lines of a long text.
fn shortened_lines(text: &str) -> String {
    let count = text.lines().count();
    if count <= MOST_LINES {
        return text.to_owned();
    }
    let kept: Vec<_> = text.lines().take(MOST_LINES).collect();
    format!(
        "{}\n// ... {} more lines",
        kept.join("\n"),
        count - MOST_LINES
    )
}

/// Why the answer isn't sure.
fn doubt(found: &Hover) -> Option<String> {
    let name = quoted(&found.name);
    let count = found.count;
    match (found.sure, count) {
        (Sure::Certain, _) => None,
        (Sure::DependsOnBuild, 0) => Some(format!(
            "{name} depends on the build, and is not defined in the code"
        )),
        (Sure::DependsOnBuild, 1) => Some("Depends on the build".into()),
        (Sure::DependsOnBuild, _) => Some(format!("Depends on the build: {count} definitions")),
        (Sure::Possible | Sure::CantTell, 0) => Some(format!("Can't tell where {name} is defined")),
        (Sure::Possible | Sure::CantTell, 1) => Some("Can't tell if it is this one".into()),
        (Sure::Possible | Sure::CantTell, _) => {
            Some(format!("Can't tell which one of these {count} it is"))
        }
        (Sure::Outside, 0) => Some(format!("{name} is outside the project")),
        (Sure::Outside, _) => Some("Defined outside the project, only declared here".into()),
    }
}

/// Some code that can contain the marks of a block.
/// What Kconfig says of an option, for each of its definitions with its file and its line.
pub fn option_to_markdown(name: &str, found: &[(&build_files::OptionText, String)]) -> String {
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

pub fn block(out: &mut String, language: &str, text: &str) {
    let mut mark = "```".to_owned();
    while text.contains(&mark) {
        mark.push('`');
    }
    let _ = writeln!(out, "{mark}{language}\n{text}\n{mark}\n");
}

pub fn quoted(text: &str) -> String {
    match text.contains('`') {
        true => format!("`` {text} ``"),
        false => format!("`{text}`"),
    }
}

/// The most characters of a condition: some of them take pages.
pub const MOST_SHOWN: usize = 150;

pub fn shortened(text: &str, most: usize) -> String {
    let mut short: String = text.chars().take(most).collect();
    if short.len() < text.len() {
        short += "...";
    }
    short
}

#[cfg(test)]
mod tests {
    use super::*;
    use c_queries::{FieldAt, Size};

    fn shown(code: &str, comment: Option<&str>, when: Option<&str>) -> Shown {
        Shown {
            path: "src/a.c".into(),
            start: 0,
            code: code.into(),
            comment: comment.map(Into::into),
            when: when.map(Into::into),
            inside: None,
            becomes: None,
            value: None,
            measured: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn hover(sure: Sure, shown: Vec<Shown>, count: usize) -> String {
        let (word, name) = (0..1, "run".to_owned());
        let found = Hover {
            word,
            name,
            sure,
            shown,
            count,
            others: 0,
            is_left_out: false,
            include: None,
            used: Vec::new(),
        };
        to_markdown(&found, |_| Some(12), |_| None)
    }

    #[test]
    fn one_definition() {
        let one = shown("void run(void)", Some("Runs *all*.\nTwice."), None);
        let expected = "\
```c
void run(void)
```

```text
Runs *all*.
Twice.
```

`src/a.c:12`";
        assert_eq!(hover(Sure::Certain, vec![one], 1), expected);
        // An `#include`.
        assert_eq!(
            hover(Sure::Certain, vec![shown("", None, None)], 1),
            "`src/a.c`"
        );
    }

    #[test]
    fn sizes() {
        let field = |name: &str, start, length, is_bits| FieldAt {
            name: name.into(),
            start,
            length,
            is_bits,
            ..FieldAt::default()
        };
        let layout = Layout {
            size: Some(Size { size: 16, align: 8 }),
            fields: vec![field("one", 0, 8, false), field("two", 64, 3, true)],
            ..Layout::default()
        };
        let one = Measured {
            size: layout.size,
            bits: Some(64),
            layout: Some(layout),
            ..Measured::default()
        };
        let other = Measured {
            size: Some(Size { size: 8, align: 4 }),
            bits: Some(32),
            ..Measured::default()
        };
        let expected = "\
**Size** 16 bytes, aligned on 8 on 64 bits; 8 bytes, aligned on 4 on 32 bits

```text
 byte  size  on 64 bits
    0     1  one
          7  (nothing)
    8        two, 3 bits from bit 0
             (61 bits of nothing)
```

";
        assert_eq!(measures(&[one, other]), expected);
        let one = Measured {
            value: Some(255),
            field: Some(field("three", 13, 1, true)),
            hole: 16,
            ..Measured::default()
        };
        let expected = "= 255 (0xff)\n\n**Place** 1 bit of byte 1, from bit 5, then 2 bytes that nothing uses\n\n";
        assert_eq!(measures(&[one]), expected);
    }

    #[test]
    fn documentation() {
        let comment =
            "@brief Runs.\n@param[in] a One\n  or two\n@param b\n@return\n - OK\n@note Slow.";
        let text = hover(
            Sure::Certain,
            vec![shown("int run", Some(comment), None)],
            1,
        );
        let expected = "Runs.\n\n**Parameters**\n\n- `a` (in): One\n  or two\n- `b`\n\n\
                        **Returns**\n\n- OK\n\n**Note** Slow.\n\n`src/a.c:12`";
        assert!(text.ends_with(expected), "{text}");
    }

    #[test]
    fn field() {
        let one = Shown {
            inside: Some("struct a".into()),
            ..shown("int b", None, Some("defined(A)"))
        };
        let text = hover(Sure::Certain, vec![one], 1);
        assert!(text.ends_with("`src/a.c:12`, in `struct a`, when `defined(A)`"));
    }

    #[test]
    fn several_definitions() {
        let all = vec![
            shown("int run", None, Some("defined(A)")),
            shown("long run", None, Some(&"x".repeat(1000))),
        ];
        let text = hover(Sure::DependsOnBuild, all, 5);
        assert!(text.starts_with("Depends on the build: 5 definitions\n\n---\n\n```c\nint run\n"));
        assert!(text.contains("`src/a.c:12`, when `defined(A)`\n\n---\n\n```c\nlong run"));
        assert!(text.ends_with("...`\n\n---\n\nand 3 more") && text.len() < 400);
    }

    #[test]
    fn same_comment() {
        let all = ["int run", "long run"].map(|code| shown(code, Some("Runs."), None));
        let text = hover(Sure::DependsOnBuild, all.into(), 2);
        assert_eq!(text.matches("Runs.").count(), 1);
    }

    #[test]
    fn nothing_to_show() {
        assert_eq!(
            hover(Sure::Outside, vec![], 0),
            "`run` is outside the project"
        );
        assert_eq!(
            hover(Sure::CantTell, vec![], 0),
            "Can't tell where `run` is defined"
        );
    }

    #[test]
    fn marks_in_the_text() {
        let one = shown("int a; /* ``` */", Some(&"a\n".repeat(40)), None);
        let text = hover(Sure::Certain, vec![one], 1);
        assert!(text.starts_with("````c\nint a; /* ``` */\n````\n"));
        assert!(text.contains("... 20 more lines\n```"));
        assert_eq!(quoted("a`b"), "`` a`b ``");
    }
}
