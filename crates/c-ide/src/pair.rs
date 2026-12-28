//! The half of a function that is missing: its declaration in the header, or its definition in the `.c` file.

use std::ops::Range;

use c_linker::arguments::parameters;
use c_linker::{Declared, FileId, Kind, Place, Project};
use c_parser::{Condition, Source, TokenKind, is_header};

use crate::{Code, partners};

/// Some text to write in a file, that isn't always the one of the question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingHalf {
    /// `declare it in queue.h`
    pub title: String,
    pub path: String,
    pub at: usize,
    pub text: String,
}

/// What to write for the function whose first lines are at an offset. `None` when it already exists, when the function is only
/// for its file, or when nothing says clearly where it goes.
pub fn missing_half(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<MissingHalf> {
    let project = code.project;
    let file = project
        .find_file(path)
        .filter(|&file| project.has_text(file, text))?;
    let own = function_at(project, file, text, offset)?;
    let one = project.declared(own);
    let name = project.name(one.name());
    // Not one that a macro writes.
    let is_written = text.get(one.word()) == Some(name.as_bytes())
        && text[one.word().end..].trim_ascii_start().starts_with(b"(");
    if !is_written || one.is_static() || name == "main" || has_half(project, own) {
        return None;
    }
    let other = &other_file(code, own)?;
    let other_text = (code.read)(other)?;
    let half = Half {
        project,
        own: Side { file, text },
        other: Side {
            file: project.find_file(other)?,
            text: &other_text,
        },
    };
    let head = String::from_utf8_lossy(half.own.head(one)?).into_owned();
    let (title, (at, text)) = if one.is_defined() {
        ("declare", half.declaration(one, &head)?)
    } else {
        ("define", half.definition(one, &head)?)
    };
    Some(MissingHalf {
        title: format!("{title} `{name}` in `{other}`"),
        path: other.clone(),
        at,
        text,
    })
}

/// The function whose first lines, before its code, are at an offset.
pub(crate) fn function_at(
    project: &Project,
    file: FileId,
    text: &[u8],
    offset: usize,
) -> Option<Place> {
    let mut places = project.places(file);
    places.find(|&place| {
        let one = project.declared(place);
        let head = one.range().start..body_of(text, one).map_or(one.range().end, |body| body + 1);
        one.kind == Kind::Function && head.contains(&offset)
    })
}

/// `int size(struct queue *queue)`. `None` when it isn't clear.
pub(crate) fn head_of<'t>(text: &'t [u8], one: &Declared) -> Option<&'t [u8]> {
    let end = body_of(text, one)?;
    head_in(text, one.range().start..end)
}

/// Where the header of a file can declare one more function, after the last ones of this file, and the text to write there. `after` is
/// the end of the types that it needs in this header.
pub(crate) fn declaration_at_the_end(
    project: &Project,
    file: FileId,
    (header, text): (FileId, &[u8]),
    after: usize,
    line: impl Fn(Option<&str>) -> String,
) -> Option<(usize, String)> {
    let half = Half {
        project,
        own: Side { file, text: &[] },
        other: Side { file: header, text },
    };
    let mut declared = functions(project, header, false);
    declared.retain(|near| {
        let is_always = *project.condition_at(header, near.start()) == Condition::Always;
        is_always && near.start() >= after
    });
    let mine = functions(project, file, true);
    let mut of_mine = declared.iter().filter(|near| {
        let mut mine = mine.iter();
        mine.any(|one| one.name() == near.name())
    });
    let last = of_mine.next_back().or(declared.last());
    let end = last
        .map(|last| last.range().end)
        .or((after > 0).then_some(after))?;
    let at = half.other.line_end(end);
    // `extern` is there when the neighbour has it.
    let is_extern = last.is_some_and(|last| half.declared_as(last, "").starts_with("extern"));
    Some((
        at,
        half.after_a_line(at, &line(is_extern.then_some("extern "))),
    ))
}

/// Whether the other half of a function is already somewhere, in another language included.
fn has_half(project: &Project, own: Place) -> bool {
    let one = project.declared(own);
    let mut all = project.declared_as(one.name()).iter();
    let is_other = |&place: &Place| {
        let other = project.declared(place);
        let is_macro = other.kind == Kind::Macro;
        let is_half = other.kind == Kind::Function && other.is_defined() != one.is_defined();
        is_macro || is_half && !other.is_static()
    };
    all.any(is_other) || !project.elsewhere(project.name(one.name())).is_empty()
}

/// The file where the other half goes: where the functions just before and after this one have theirs. When these two disagree,
/// nothing is clear. A header such as `server.h` can announce the functions of forty files.
fn other_file(code: &Code, own: Place) -> Option<String> {
    let project = code.project;
    let one = project.declared(own);
    let mut near = functions(project, own.file, one.is_defined());
    near.retain(|other| other.name() != one.name());
    let has_header = is_header(project.file(own.file).path());
    let file_of = |near: &&Declared| {
        let halves = project.declared_as(near.name()).iter().filter(|&&place| {
            let half = project.declared(place);
            let is_half = half.kind == Kind::Function && half.is_defined() != near.is_defined();
            is_half && !half.is_static() && is_header(project.file(place.file).path()) != has_header
        });
        let mut files: Vec<FileId> = halves.map(|place| place.file).collect();
        files.dedup();
        let [file] = files[..] else {
            return None;
        };
        Some(file)
    };
    let (before, after) = near.split_at(near.partition_point(|near| near.start() < one.start()));
    let before = before.iter().rev().find_map(file_of);
    let after = after.iter().find_map(file_of);
    let file = match (before, after) {
        (Some(before), Some(after)) => (before == after).then_some(before)?,
        (Some(file), None) | (None, Some(file)) => file,
        // Nothing is on both sides yet.
        (None, None) => {
            let [path] = &partners(code, project.file(own.file).path())[..] else {
                return None;
            };
            return Some(path.clone());
        }
    };
    Some(project.file(file).path().to_owned())
}

/// The functions of a file that the others can call, in order.
fn functions(project: &Project, file: FileId, is_defined: bool) -> Vec<&Declared> {
    let all = project.places(file).map(|place| project.declared(place));
    let own = all.filter(|one| {
        one.kind == Kind::Function && one.is_defined() == is_defined && !one.is_static()
    });
    let mut own: Vec<_> = own.collect();
    own.sort_by_key(|one| one.range().start);
    own
}

/// Where the `{` of a function is.
fn body_of(text: &[u8], one: &Declared) -> Option<usize> {
    let start = one.word().end;
    let part = text
        .get(start..one.range().end)
        .filter(|_| one.is_defined())?;
    let source = Source::new(part);
    let tokens = source.tokens();
    let mut depth = 0;
    for token in tokens.iter().filter(|token| token.kind.is_significant()) {
        match &*source.text(token) {
            b"(" => depth += 1,
            b")" => depth -= 1,
            b"{" if depth == 0 => return Some(start + token.start()),
            _ => {}
        }
    }
    None
}

fn head_in(text: &[u8], range: Range<usize>) -> Option<&[u8]> {
    let head = text.get(range)?.trim_ascii_end();
    let head = head.strip_suffix(b";").unwrap_or(head).trim_ascii_end();
    // Without its last word, it is an old one: `int size(queue) struct queue *queue;`. A comment or an `#if` inside is
    // something that the user has to look at.
    let source = Source::new(head);
    let is_strange =
        |kind: TokenKind| matches!(kind, TokenKind::LineComment | TokenKind::BlockComment);
    let tokens = source.tokens();
    let is_clear = !tokens
        .iter()
        .any(|token| is_strange(token.kind) || *source.text(token) == *b"#");
    (is_clear && head.ends_with(b")")).then_some(head)
}

/// Some lines with an `#if` around them. Nothing changes when they are always there.
pub(crate) fn with_condition(when: &Condition, text: &str) -> String {
    let line = match when {
        Condition::Always => return text.to_owned(),
        Condition::Defined(name) => format!("#ifdef {name}"),
        Condition::Not(inside) => match &**inside {
            Condition::Defined(name) => format!("#ifndef {name}"),
            _ => format!("#if {when}"),
        },
        _ => format!("#if {when}"),
    };
    format!("{line}\n{text}#endif\n")
}

/// One of the two files.
struct Side<'t> {
    file: FileId,
    text: &'t [u8],
}

impl Side<'_> {
    /// `int size(struct queue *queue)`: without the `;` or the body, nor what is around it.
    fn head(&self, one: &Declared) -> Option<&[u8]> {
        let range = one.range();
        let end = match body_of(self.text, one) {
            Some(body) => body,
            None if one.is_defined() => return None,
            None => range.end,
        };
        head_in(self.text, range.start..end)
    }

    /// The end of the line that contains an offset, after its line break.
    fn line_end(&self, at: usize) -> usize {
        let left = self.text[at..].iter().position(|byte| *byte == b'\n');
        left.map_or(self.text.len(), |length| at + length + 1)
    }
}

struct Half<'t, 'p> {
    project: &'p Project,
    own: Side<'t>,
    other: Side<'t>,
}

impl Half<'_, '_> {
    /// The function of the other file that shows where this one goes: the other half of a neighbour with the same condition,
    /// the closest one before it, or else after it. Then, whether it goes after or before.
    fn neighbour(&self, one: &Declared) -> Option<(&Declared, bool)> {
        let when =
            |file: FileId, one: &Declared| self.project.condition_at(file, one.start()).clone();
        let own = when(self.own.file, one);
        let mine = functions(self.project, self.own.file, one.is_defined());
        let others = functions(self.project, self.other.file, !one.is_defined());
        let half = |near: &&Declared| {
            let mut halves = others.iter().filter(|other| other.name() == near.name());
            let half = halves.next()?;
            // On several sides, nothing says which one it is.
            (halves.next().is_none() && when(self.own.file, near) == own).then_some(*half)
        };
        let start = one.range().start;
        let before = mine.iter().rev().filter(|near| near.range().start < start);
        let after = mine.iter().filter(|near| near.range().start > start);
        let before = before.filter_map(half).next().map(|near| (near, true));
        before.or_else(|| after.filter_map(half).next().map(|near| (near, false)))
    }

    /// The condition of a function, as an `#if` around it.
    fn with_condition(&self, one: &Declared, text: &str) -> String {
        with_condition(self.project.condition_at(self.own.file, one.start()), text)
    }

    /// Where to write the declaration in the header, and its text.
    fn declaration(&self, one: &Declared, head: &str) -> Option<(usize, String)> {
        let declared = functions(self.project, self.other.file, false);
        if let Some((near, is_after)) = self.neighbour(one) {
            let line = self.declared_as(near, head);
            let at = match is_after {
                true => self.other.line_end(near.range().end),
                false => near.range().start,
            };
            return Some((at, self.after_a_line(at, &line)));
        }
        // After the last one that is always there.
        let is_always = |near: &&&Declared| {
            *self.project.condition_at(self.other.file, near.start()) == Condition::Always
        };
        let last = declared.iter().rfind(is_always)?;
        let at = self.other.line_end(last.range().end);
        let text = self.with_condition(one, &self.declared_as(last, head));
        Some((at, self.after_a_line(at, &text)))
    }

    /// `extern` is there when the neighbour has it.
    fn declared_as(&self, near: &Declared, head: &str) -> String {
        let is_extern = |text: &[u8]| {
            text.starts_with(b"extern") && text.get(6).is_some_and(u8::is_ascii_whitespace)
        };
        let needs =
            is_extern(&self.other.text[near.range().start..]) && !is_extern(head.as_bytes());
        format!("{}{head};\n", if needs { "extern " } else { "" })
    }

    /// The last line of a file can have no line break.
    fn after_a_line(&self, at: usize, text: &str) -> String {
        let is_open = self.other.text[..at]
            .last()
            .is_some_and(|byte| *byte != b'\n');
        format!("{}{text}", if is_open { "\n" } else { "" })
    }

    /// Where to write the empty function in the `.c` file, and its text.
    fn definition(&self, one: &Declared, head: &str) -> Option<(usize, String)> {
        let head = head
            .strip_prefix("extern")
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .map_or(head, str::trim_start);
        let signature =
            &head[head.find(&*String::from_utf8_lossy(&self.own.text[one.word()]))?..];
        let signature = &signature[one.word().len()..];
        if !are_named(signature) || has_attribute(head) {
            return None;
        }
        let near = self.neighbour(one);
        let is_on_next_line = |near: &Declared| {
            let body = body_of(self.other.text, near)?;
            let between = &self.other.text[near.word().end..body];
            Some(between[between.trim_ascii_end().len()..].contains(&b'\n'))
        };
        let defined = functions(self.project, self.other.file, true);
        let like = near
            .map(|(near, _)| near)
            .or_else(|| defined.last().copied());
        let brace = if like.and_then(is_on_next_line).unwrap_or(false) {
            "\n"
        } else {
            " "
        };
        let text = format!("{head}{brace}{{\n}}\n");
        Some(match near {
            Some((near, true)) => {
                let at = self.other.line_end(near.range().end);
                (at, self.after_a_line(at, &format!("\n{text}")))
            }
            Some((near, false)) => (near.range().start, format!("{text}\n")),
            None => {
                let at = self.other.text.len();
                (
                    at,
                    self.after_a_line(at, &format!("\n{}", self.with_condition(one, &text))),
                )
            }
        })
    }
}

/// Whether each parameter has a name: without it, the definition isn't C.
fn are_named(signature: &str) -> bool {
    let inside = signature
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .trim();
    if inside.is_empty() || inside == "void" {
        return true;
    }
    let all = parameters(signature.as_bytes());
    let has_more = inside.ends_with("...");
    all.iter().enumerate().all(|(number, one)| match one {
        Some(one) => one.is_named,
        None => has_more && number + 1 == all.len(),
    })
}

fn has_attribute(head: &str) -> bool {
    ["__attribute__", "[[", "__asm__"]
        .iter()
        .any(|one| head.contains(one))
}
