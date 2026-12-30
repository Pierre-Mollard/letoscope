//! What the documentation comments say, whatever their style: `@param` and `\param` of Doxygen, or `@name:` of Linux.
//!
//! The text is in Markdown. A command that isn't known stays as it is written.

/// A comment, in its parts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doc {
    /// What it is, then everything that belongs to no other part.
    pub text: String,
    /// The parameters of a function, or the fields of a structure.
    pub parameters: Vec<Described>,
    /// The parameters are the fields of a structure, or the values of an `enum`.
    pub are_fields: bool,
    pub returns: String,
    /// `@retval NAME text`
    pub values: Vec<Described>,
    /// `Note` or `Since`, and the text.
    pub notes: Vec<(String, String)>,
}

/// A name, and what is said about it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Described {
    pub name: String,
    /// `in`, `out` or `in, out`.
    pub way: Option<String>,
    pub text: String,
}

/// The commands that start a note, and its title.
const NOTES: &[(&str, &str)] = &[
    ("attention", "Attention"),
    ("author", "Author"),
    ("authors", "Authors"),
    ("bug", "Bug"),
    ("copydoc", "Same as"),
    ("date", "Date"),
    ("deprecated", "Deprecated"),
    ("errors", "Errors"),
    ("example", "Example"),
    ("post", "After the call"),
    ("pre", "Before the call"),
    ("remark", "Note"),
    ("remarks", "Note"),
    ("note", "Note"),
    ("sa", "See"),
    ("see", "See"),
    ("since", "Since"),
    ("thread", "Threads"),
    ("threadsafety", "Threads"),
    ("todo", "To do"),
    ("version", "Version"),
    ("warning", "Warning"),
];

/// The sections of Linux: `Context: Any context.`
const SECTIONS: &[(&str, &str)] = &[
    ("caution", "Caution"),
    ("context", "Context"),
    ("example", "Example"),
    ("examples", "Examples"),
    ("locking", "Locking"),
    ("note", "Note"),
    ("notes", "Notes"),
    ("see also", "See"),
    ("usage", "Usage"),
    ("warning", "Warning"),
];

/// They only say where the comment goes in the pages that Doxygen makes.
const PLACES: &[&str] = &[
    "addtogroup",
    "class",
    "cond",
    "def",
    "enum",
    "endcond",
    "endif",
    "file",
    "fn",
    "headerfile",
    "if",
    "ingroup",
    "internal",
    "struct",
    "typedef",
    "union",
    "var",
    "{",
    "}",
];

/// Where the next line goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Text,
    Parameter,
    Returns,
    Value,
    Note,
}

/// How the comment is written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Doxygen,
    Linux,
}

struct Reader {
    style: Style,
    doc: Doc,
    part: Part,
    text: Block,
    returns: Block,
}

/// The lines of a part.
#[derive(Default)]
struct Block {
    text: String,
    /// The marks of a list that is open: how far each one is.
    lists: Vec<usize>,
    /// The code that is open.
    code: Option<Code>,
}

/// Some code in the text.
struct Code {
    lines: Vec<String>,
    /// It ends at the first line that isn't further to the right. Otherwise, at its command.
    is_indented: bool,
}

impl Doc {
    /// `comment` is without its frame. `None` when it is an ordinary comment.
    pub fn read(comment: &str) -> Option<Self> {
        let style = style(comment)?;
        let mut reader = Reader {
            style,
            doc: Self::default(),
            part: Part::Text,
            text: Block::default(),
            returns: Block::default(),
        };
        let mut lines = comment.lines();
        if style == Style::Linux
            && let Some(first) = lines.clone().next()
            && let Some((kind, text)) = head(first)
        {
            lines.next();
            reader.doc.are_fields = matches!(kind, "struct" | "union" | "enum");
            reader.text.add(text, style);
        }
        let mut open = Block::default();
        for line in lines {
            reader.line(line, &mut open);
        }
        reader.close(&mut open);
        reader.doc.text = reader.text.end();
        reader.doc.returns = reader.returns.end();
        Some(reader.doc)
    }

    /// What it says of a parameter or of a field.
    pub fn parameter(&self, name: &str) -> Option<&str> {
        let is_it = |one: &&Described| {
            // `@param a,b`, or `@sub.name:`
            let mut names = one.name.split([',', '/', '.']);
            names.any(|one| one.trim_start_matches(['*', '&']) == name)
        };
        let found = self.parameters.iter().find(is_it)?;
        (!found.text.is_empty()).then_some(&*found.text)
    }
}

/// The style of a comment, from its commands. `None` for an ordinary one.
fn style(comment: &str) -> Option<Style> {
    let mut lines = comment.lines().map(str::trim_start);
    let mut is_linux = lines.clone().next().is_some_and(|first| {
        head(first).is_some_and(|(kind, _)| !kind.is_empty()) || first.starts_with("DOC:")
    });
    let has_command = lines.any(|line| {
        if parameter_of_linux(line).is_some() {
            is_linux = true;
        }
        let command = command(line).map(|(name, _)| name);
        command.is_some_and(|name| {
            [
                "brief", "details", "param", "return", "returns", "retval", "short", "code",
            ]
            .contains(&name)
                || NOTES.iter().any(|(note, _)| *note == name)
                || PLACES.contains(&name)
        }) && parameter_of_linux(line).is_none()
    });
    match (has_command, is_linux) {
        (true, _) => Some(Style::Doxygen),
        (false, true) => Some(Style::Linux),
        (false, false) => {
            let mut words = comment.split_whitespace();
            let is_inline =
                words.any(|word| ["@p", "@c", "@a", "@ref", "\\p", "\\ref"].contains(&word));
            is_inline.then_some(Style::Doxygen)
        }
    }
}

/// `kfree - free some memory`, `struct page - a page`: the kind, and the text. The kind is `function` with parentheses, and
/// empty when it is only a name.
fn head(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if let Some(title) = line.strip_prefix("DOC:") {
        return Some(("", title.trim()));
    }
    let (name, text) = line.split_once(" - ").or_else(|| line.split_once(": "))?;
    let is_name = |name: &str| {
        let mut letters = name.chars();
        !name.is_empty() && letters.all(|one| one.is_ascii_alphanumeric() || one == '_')
    };
    let words: Vec<&str> = name.split_whitespace().collect();
    match words[..] {
        [kind @ ("struct" | "union" | "enum" | "typedef"), name] if is_name(name) => {
            Some((kind, text))
        }
        [name] => match name.split_once('(') {
            Some((name, _)) => is_name(name).then_some(("function", text)),
            None => (is_name(name) && line.contains(" - ")).then_some(("", text)),
        },
        _ => None,
    }
}

/// `@name: text`
fn parameter_of_linux(line: &str) -> Option<(&str, &str)> {
    let (name, text) = line.strip_prefix('@')?.split_once(':')?;
    let is_name = |one: char| one.is_ascii_alphanumeric() || "_.->[]".contains(one);
    (!name.is_empty() && name.chars().all(is_name)).then_some((name, text.trim()))
}

/// `@param[in] a text`: `param`, and what comes after it.
fn command(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix(['@', '\\'])?;
    if rest.starts_with(['{', '}']) {
        return Some(rest.split_at(1));
    }
    let end = rest
        .find(|one: char| !one.is_ascii_alphabetic())
        .unwrap_or(rest.len());
    let (name, rest) = rest.split_at(end);
    // `@author:`, but `@options[version]` is something else.
    let is_command = rest.is_empty() || rest.starts_with([' ', '\t', ':', '[', '{', '.']);
    (!name.is_empty() && is_command).then_some((name, rest))
}

/// The first word, and the text after it, without the `-` or the `:` between them.
fn name_and_text(rest: &str) -> (&str, &str) {
    let rest = rest.trim_start();
    let (name, text) = rest.split_once([' ', '\t']).unwrap_or((rest, ""));
    let text = text.trim_start();
    let text = text
        .strip_prefix("- ")
        .or(text.strip_prefix(": "))
        .unwrap_or(text);
    (name.trim_end_matches([':', ',']), text)
}

impl Reader {
    fn line(&mut self, line: &str, open: &mut Block) {
        let is_same = match self.part {
            Part::Text => &mut self.text,
            Part::Returns => &mut self.returns,
            _ => &mut *open,
        };
        if is_same.is_in_code(line) {
            return;
        }
        let text = line.trim_start();
        let is_start = match self.style {
            Style::Linux => self.of_linux(text, open),
            Style::Doxygen => self.of_doxygen(text, open),
        };
        if is_start {
            return;
        }
        let block = match self.part {
            Part::Text => &mut self.text,
            Part::Returns => &mut self.returns,
            _ => open,
        };
        // An empty line ends a part, but not before its first word. In Linux, a section goes on.
        let is_end = text.is_empty()
            && !block.text.is_empty()
            && (self.style == Style::Doxygen || self.part == Part::Parameter);
        if is_end && self.part != Part::Text {
            self.close(open);
            self.part = Part::Text;
            self.text.add("", self.style);
            return;
        }
        block.add(line, self.style);
    }

    /// Gives its text to the last parameter, value or note.
    fn close(&mut self, open: &mut Block) {
        let text = std::mem::take(open).end();
        let doc = &mut self.doc;
        match self.part {
            Part::Parameter => {
                if let Some(last) = doc.parameters.last_mut() {
                    last.text = text;
                }
            }
            Part::Value => {
                if let Some(last) = doc.values.last_mut() {
                    last.text = text;
                }
            }
            Part::Note => {
                let Some((title, _)) = doc.notes.pop() else {
                    return;
                };
                // Several `@see` follow each other.
                match doc.notes.last_mut() {
                    Some((known, before)) if *known == title => {
                        before.push_str(if title == "See" { ", " } else { "\n\n" });
                        before.push_str(&text);
                    }
                    _ => doc.notes.push((title, text)),
                }
            }
            Part::Text | Part::Returns => {}
        }
    }

    fn start(&mut self, part: Part, text: &str, open: &mut Block) {
        self.part = part;
        let block = match part {
            Part::Text => &mut self.text,
            Part::Returns => &mut self.returns,
            _ => open,
        };
        if !text.is_empty() {
            block.add(text, self.style);
        }
    }

    fn of_linux(&mut self, text: &str, open: &mut Block) -> bool {
        if let Some((name, text)) = parameter_of_linux(text) {
            self.close(open);
            self.doc.parameters.push(Described {
                name: name.to_owned(),
                ..Described::default()
            });
            self.start(Part::Parameter, text, open);
            return true;
        }
        let Some((title, rest)) = text.split_once(':') else {
            return false;
        };
        let title = title.to_lowercase();
        // `Example::` is followed by some code.
        let rest = rest.strip_prefix(':').map_or(rest.trim(), |_| "::");
        if ["return", "returns", "return value"].contains(&&*title) {
            self.close(open);
            self.start(Part::Returns, rest, open);
            return true;
        }
        if title == "description" {
            self.close(open);
            self.text.add("", self.style);
            self.start(Part::Text, rest, open);
            return true;
        }
        let Some((_, title)) = SECTIONS.iter().find(|(known, _)| *known == title) else {
            return false;
        };
        self.close(open);
        self.doc.notes.push(((*title).to_owned(), String::new()));
        self.start(Part::Note, rest, open);
        true
    }

    fn of_doxygen(&mut self, text: &str, open: &mut Block) -> bool {
        let Some((name, rest)) = command(text) else {
            return false;
        };
        let after = rest.strip_prefix(':').unwrap_or(rest).trim();
        match name {
            "brief" | "short" | "details" => {
                self.close(open);
                self.start(Part::Text, after, open);
            }
            "param" | "tparam" => {
                self.close(open);
                let rest = rest.trim_start();
                let way = rest.strip_prefix('[').and_then(|rest| rest.split_once(']'));
                let (way, rest) = way.map_or((None, rest), |(way, rest)| (Some(way), rest));
                let (name, text) = name_and_text(rest);
                let way = way.map(|way| match way.replace(' ', "").as_str() {
                    "in,out" | "inout" | "out,in" => "in, out".to_owned(),
                    _ => way.to_owned(),
                });
                self.doc.parameters.push(Described {
                    name: name.to_owned(),
                    way,
                    text: String::new(),
                });
                self.start(Part::Parameter, text, open);
            }
            "return" | "returns" | "result" => {
                self.close(open);
                self.start(Part::Returns, after, open);
            }
            "retval" => {
                self.close(open);
                let (name, text) = name_and_text(rest);
                self.doc.values.push(Described {
                    name: name.to_owned(),
                    ..Described::default()
                });
                self.start(Part::Value, text, open);
            }
            "par" => {
                self.close(open);
                let title = if after.is_empty() { "Note" } else { after };
                let title = title.trim_end_matches(':').to_owned();
                self.doc.notes.push((title, String::new()));
                self.start(Part::Note, "", open);
            }
            "li" | "arg" => {
                let block = match self.part {
                    Part::Text => &mut self.text,
                    Part::Returns => &mut self.returns,
                    _ => open,
                };
                block.add(&format!("- {after}"), self.style);
            }
            "code" | "verbatim" => {
                let block = match self.part {
                    Part::Text => &mut self.text,
                    Part::Returns => &mut self.returns,
                    _ => open,
                };
                block.code = Some(Code {
                    lines: Vec::new(),
                    is_indented: false,
                });
            }
            _ if PLACES.contains(&name) => {}
            _ => {
                let Some((_, title)) = NOTES.iter().find(|(known, _)| *known == name) else {
                    return false;
                };
                self.close(open);
                self.doc.notes.push(((*title).to_owned(), String::new()));
                self.start(Part::Note, after, open);
            }
        }
        true
    }
}

impl Block {
    /// Whether the line belongs to the code that is open.
    fn is_in_code(&mut self, line: &str) -> bool {
        let Some(code) = &mut self.code else {
            return false;
        };
        let text = line.trim();
        if code.is_indented {
            if text.is_empty() || line.starts_with([' ', '\t']) {
                code.lines.push(line.to_owned());
                return true;
            }
            self.close_code();
            return false;
        }
        let is_end = ["endcode", "endverbatim"];
        if command(text).is_some_and(|(name, _)| is_end.contains(&name)) {
            self.close_code();
        } else {
            code.lines.push(line.to_owned());
        }
        true
    }

    fn close_code(&mut self) {
        let Some(code) = self.code.take() else {
            return;
        };
        let is_text = |line: &&String| !line.trim().is_empty();
        let lines = &code.lines;
        let Some(first) = lines.iter().position(|line| is_text(&line)) else {
            return;
        };
        let last = lines
            .iter()
            .rposition(|line| is_text(&line))
            .unwrap_or(first);
        let lines = &lines[first..=last];
        let indent = |line: &String| line.len() - line.trim_start().len();
        let own = lines.iter().filter(is_text).map(indent).min().unwrap_or(0);
        self.text.truncate(self.text.trim_end().len());
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str("```c\n");
        for line in lines {
            self.text.push_str(line.get(own..).unwrap_or_default());
            self.text.push('\n');
        }
        self.text.push_str("```\n");
        self.lists.clear();
    }

    fn add(&mut self, line: &str, style: Style) {
        let text = line.trim();
        let indent = line.len() - line.trim_start().len();
        if text.is_empty() {
            if !self.text.is_empty() && !self.text.ends_with("\n\n") {
                self.text.truncate(self.text.trim_end().len());
                self.text.push_str("\n\n");
            }
            return;
        }
        // `Example::` announces some code.
        let is_before_code = style == Style::Linux && text.ends_with("::");
        let text = if is_before_code {
            &text[..text.len() - if text == "::" { 2 } else { 1 }]
        } else {
            text
        };
        let marked = ["- ", "* ", "+ ", "-# "]
            .iter()
            .find_map(|mark| text.strip_prefix(mark));
        let is_number = || {
            let rest = text.trim_start_matches(|one: char| one.is_ascii_digit());
            rest.len() < text.len() && [". ", ") "].iter().any(|mark| rest.starts_with(mark))
        };
        if marked.is_some() || is_number() {
            // Further to the right, it is inside the one before.
            self.lists.retain(|&known| known < indent);
            self.lists.push(indent);
            if !self.text.is_empty() && !self.text.ends_with('\n') {
                self.text.push('\n');
            }
            self.text.push_str(&"  ".repeat(self.lists.len() - 1));
            match marked {
                Some(rest) => {
                    self.text.push_str("- ");
                    self.text.push_str(&inline(rest, style));
                }
                None => self.text.push_str(&inline(text, style)),
            }
        } else {
            if self.text.ends_with("\n\n") {
                self.lists.retain(|&known| known < indent);
            } else if !self.text.is_empty() && !self.text.ends_with('\n') {
                self.text.push('\n');
            }
            self.text.push_str(&"  ".repeat(self.lists.len()));
            self.text.push_str(&inline(text, style));
        }
        if is_before_code {
            self.code = Some(Code {
                lines: Vec::new(),
                is_indented: true,
            });
        }
    }

    fn end(mut self) -> String {
        self.close_code();
        self.text.truncate(self.text.trim_end().len());
        self.text
    }
}

/// One line in Markdown: the names of the code are between marks, so that a `_` or a `*` stays what it is.
fn inline(text: &str, style: Style) -> String {
    let mut out = String::new();
    let mut is_code = false;
    let mut words = text.split(' ').peekable();
    while let Some(word) = words.next() {
        if !out.is_empty() || word.is_empty() {
            out.push(' ');
        }
        let has_marks = word.contains('`');
        if is_code || has_marks {
            // `` ``a b`` `` is one piece of code.
            let marks = word.split('`').count() - 1;
            is_code ^= marks % 2 == 1
                || marks == 2 && (!word.ends_with(['`', '.', ',', ')', ':']) || word == "``");
            out.push_str(word);
            continue;
        }
        let is_command = word.starts_with(['@', '\\']);
        match word.get(1..) {
            Some("p" | "c" | "a" | "ref") if is_command && style == Style::Doxygen => {
                if let Some(next) = words.next() {
                    out.push_str(&code(next, true));
                }
            }
            Some("b") if is_command && style == Style::Doxygen => {
                let next = words.next().unwrap_or_default();
                out.push_str(&format!("**{next}**"));
            }
            Some("e" | "em") if is_command && style == Style::Doxygen => {
                let next = words.next().unwrap_or_default();
                out.push_str(&format!("*{next}*"));
            }
            Some("n") if is_command && style == Style::Doxygen => {}
            // `&struct page`
            Some("struct" | "union" | "enum" | "typedef")
                if word.starts_with('&') && style == Style::Linux =>
            {
                let next = words.next().unwrap_or_default();
                let (name, end) = name_of(next);
                out.push_str(&format!("`{} {name}`{end}", &word[1..]));
            }
            _ => out.push_str(&code(word, false)),
        }
    }
    out
}

/// A word without what ends the sentence.
fn name_of(word: &str) -> (&str, &str) {
    let name = word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '"', '\'']);
    let has =
        |open: &str, close: &str| name.ends_with(open) && word[name.len()..].starts_with(close);
    let is_open = |open: char| name.contains(open) && !has("(", ")");
    let end =
        if has("(", ")") || has("[", "]") || is_open('(') && word[name.len()..].starts_with(')') {
            name.len() + 1
        } else {
            name.len()
        };
    word.split_at(end)
}

/// A word, between the marks of some code when it is a name of the code, or when `is_sure`.
fn code(word: &str, is_sure: bool) -> String {
    let start = word
        .find(|one: char| !"(\"'[".contains(one))
        .unwrap_or(word.len());
    let (before, rest) = word.split_at(start);
    if rest.contains("://") || rest.is_empty() {
        return word.to_owned();
    }
    let (name, after) = name_of(rest);
    // `%NULL` and `&page->flags` in Linux, `#NAME` and `::name` in Doxygen, `@name` in both.
    let marked = ["%", "&", "#", "@", "::"]
        .iter()
        .find_map(|mark| name.strip_prefix(mark));
    let is_letter = |one: char| one.is_ascii_alphabetic() || one == '_';
    let marked = marked.filter(|name| name.starts_with(is_letter));
    let has_letter = name.contains(is_letter);
    let is_balanced = name.matches('(').count() == name.matches(')').count();
    let is_name = marked.is_some()
        || has_letter
            && is_balanced
            && (name.contains(['_', '*', '<', '>']) || name.ends_with("()"));
    match (is_name || is_sure) && !name.is_empty() {
        true => format!("{before}`{}`{after}", marked.unwrap_or(name)),
        false => word.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parameters(doc: &Doc) -> Vec<String> {
        let shown = doc.parameters.iter().map(|one| {
            let way = one
                .way
                .as_ref()
                .map_or(String::new(), |way| format!(" [{way}]"));
            format!("{}{way}: {}", one.name, one.text)
        });
        shown.collect()
    }

    #[test]
    fn doxygen() {
        let comment = "@brief Sends a frame.\n\nIt waits for @p timeout, see esp_wait_all().\n\n\
                       @param[in] uart  The port, UART_NUM_0 for example\n                 or another.\n\
                       @param[in,out] size - The size.\n\n@note Not from an interrupt.\n\n\
                       @code{.c}\n  send(1);\n    wait();\n@endcode\n\
                       @return\n     - ESP_OK: Success\n     - ESP_FAIL Too *late*\n\
                       @retval 0 Nothing\n@see wait()\n@see send_all";
        let doc = Doc::read(comment).unwrap();
        assert_eq!(
            doc.text,
            "Sends a frame.\n\nIt waits for `timeout`, see `esp_wait_all()`.\n\n```c\nsend(1);\n  wait();\n```"
        );
        assert_eq!(
            parameters(&doc),
            [
                "uart [in]: The port, `UART_NUM_0` for example\nor another.",
                "size [in, out]: The size."
            ]
        );
        assert_eq!(
            doc.returns,
            "- `ESP_OK`: Success\n- `ESP_FAIL` Too `*late*`"
        );
        assert_eq!(
            (&*doc.values[0].name, &*doc.values[0].text),
            ("0", "Nothing")
        );
        assert_eq!(doc.notes[1], ("See".into(), "`wait()`, `send_all`".into()));
        assert_eq!(doc.parameter("size"), Some("The size."));
    }

    #[test]
    fn code_in_the_text() {
        let doc =
            Doc::read("\\brief A.\n\\code\n  send(1);\n    wait();\n\\endcode\nThen.").unwrap();
        assert_eq!(doc.text, "A.\n\n```c\nsend(1);\n  wait();\n```\nThen.");
    }

    #[test]
    fn linux() {
        let comment = "kmem_cache_create - Create a cache with a region\nfor all.\n@name: A string, %NULL if none.\n\
                       @flags: SLAB flags,\n        of &struct cache\n\nThe @ctor is run, see kfree().\n\n\
                       Example::\n\n        a = b;\n\nContext: Any.\n\nReturn: a pointer, or ``NULL``.";
        let doc = Doc::read(comment).unwrap();
        assert_eq!(
            doc.text,
            "Create a cache with a region\nfor all.\n\nThe `ctor` is run, see `kfree()`."
        );
        assert_eq!(
            parameters(&doc),
            [
                "name: A string, `NULL` if none.",
                "flags: SLAB flags,\nof `struct cache`"
            ]
        );
        assert_eq!(doc.returns, "a pointer, or ``NULL``.");
        assert_eq!(doc.notes[0], ("Example".into(), "```c\na = b;\n```".into()));
        assert_eq!(doc.notes[1], ("Context".into(), "Any.".into()));
        let doc = Doc::read("struct a - Something\n@b: One\n@c.d: Two").unwrap();
        assert!(doc.are_fields);
        assert_eq!(doc.parameter("d"), Some("Two"));
    }

    #[test]
    fn ordinary_comments() {
        for comment in [
            "Adds a number - and more.",
            "Mail to a@b.c, or @someone: no",
            "size - how much",
            "Returns: 1",
            "It prints \\n at the end.",
        ] {
            assert_eq!(Doc::read(comment), None, "{comment}");
        }
        // Nothing is lost.
        let doc = Doc::read("@brief A\n@nothing b\n  - c").unwrap();
        assert_eq!(doc.text, "A\n`nothing` b\n- c");
    }
}
