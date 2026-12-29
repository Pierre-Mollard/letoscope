//! The `case`s that a `switch` doesn't have yet.

use c_parser::Source;

use crate::Code;
use crate::complete::{Proposal, values_of_switch};
use crate::highlight::Words;

/// What to write in a `switch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedCases {
    /// How many there are.
    pub count: usize,
    /// The offset where the text goes: the start of a line.
    pub at: usize,
    pub text: String,
}

/// The values of the `enum` that the `switch` at this offset doesn't have, each one with a `break`. `None` when it has all of
/// them, or when nothing says which `enum` it is.
pub fn missing_cases(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<AddedCases> {
    let source = Source::of_file(path, text);
    let words = Words::new(&source);
    // From the word to its `{`.
    let mut switches = (0..words.list.len())
        .rev()
        .filter(|&at| words.is(at, &["switch"]));
    let (switch, open) = switches.find_map(|at| {
        let open = words.after_bracket(at + 1);
        let is_there = words.is(at + 1, &["("]) && words.is(open, &["{"]);
        let range = words.list[at].start()..=words.list.get(open)?.end();
        (is_there && range.contains(&offset)).then_some((at, open))
    })?;
    let end = words.after_bracket(open) - 1;
    let close = words
        .list
        .get(end)
        .filter(|_| words.is(end, &["}"]))?
        .start();
    let start_of_line = |at: usize| {
        let line = text[..at].iter().rposition(|byte| *byte == b'\n');
        line.map_or(0, |line| line + 1)
    };
    // `switch (a) { }` on one line, or a brace after something else.
    let at = start_of_line(close);
    if at <= words.list[open].start() || !text[at..close].trim_ascii().is_empty() {
        return None;
    }
    // As if the user was writing one more `case`.
    let mut typed = text[..close].to_vec();
    typed.extend_from_slice(b"case ");
    let place = typed.len();
    typed.extend_from_slice(&text[close..]);
    let values = values_of_switch(code, path, &typed, place)?;
    let is_new = |one: &&(Proposal, bool)| !one.1;
    let missing: Vec<&Proposal> = values.iter().filter(is_new).map(|(one, _)| one).collect();
    let names: Vec<&str> = values.iter().map(|(one, _)| &*one.name).collect();
    // `case 1 ... 3:`, `case PREFIX(blue):` and `case 4:` can be any of them.
    let mut inside = Vec::new();
    let mut cases = (open + 1..end).filter(|&at| {
        if words.is(at, &["switch"]) {
            inside.push(words.after_bracket(words.after_bracket(at + 1)));
        }
        inside.iter().all(|&end| at >= end) && words.is(at, &["case"])
    });
    if !cases.all(|at| words.is(at + 1, &names) && words.is(at + 2, &[":"])) {
        return None;
    }
    // `LAST = BLUE` is the same number: two `case`s can't have it.
    let missing: Vec<&Proposal> = missing
        .into_iter()
        .filter(|one| !is_copy(code, path, text, one, &names))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let indent = |at: usize| {
        let line = &text[start_of_line(at)..at];
        let count = line
            .iter()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        String::from_utf8_lossy(&line[..count]).into_owned()
    };
    let own = indent(words.list[switch].start());
    // The next `case` of this `switch`, or of another one of the file.
    let first_case = |from: usize, to: usize| (from..to).find(|&at| words.is(at, &["case"]));
    let unit = if own.contains('\t') || text.contains(&b'\t') {
        "\t"
    } else {
        "    "
    };
    let before = match first_case(open, end) {
        Some(case) => indent(words.list[case].start()),
        None => {
            let mut others =
                (0..words.list.len()).filter(|&at| words.is(at, &["switch"]) && at != switch);
            let is_inside = others.find_map(|other| {
                let case = first_case(other, words.list.len())?;
                Some(indent(words.list[case].start()) != indent(words.list[other].start()))
            });
            match is_inside {
                Some(true) => format!("{own}{unit}"),
                _ => own.clone(),
            }
        }
    };
    let body = match first_case(open, end) {
        // The line after `case A:`
        Some(case) => {
            let mut lines = words.list[case..end]
                .iter()
                .map(|token| indent(token.start()));
            lines.find(|line| line.len() > before.len() && line.starts_with(&*before))
        }
        None => None,
    };
    let body = body.unwrap_or_else(|| format!("{before}{unit}"));
    let mut added = String::new();
    if !is_over(&words, open, end) {
        added += &format!("{body}break;\n");
    }
    let mut last: Option<&str> = None;
    for one in &missing {
        let when = one.when.as_deref();
        if when != last {
            if last.is_some() {
                added += "#endif\n";
            }
            if let Some(when) = when {
                added += &format!("#if {when}\n");
            }
            last = when;
        }
        added += &format!("{before}case {}:\n{body}break;\n", one.name);
    }
    if last.is_some() {
        added += "#endif\n";
    }
    Some(AddedCases {
        count: missing.len(),
        at,
        text: added,
    })
}

/// Whether what is before the last brace goes out of the `switch`, or there is nothing.
fn is_over(words: &Words, open: usize, end: usize) -> bool {
    let last = end - 1;
    if last == open {
        return true;
    }
    if !words.is(last, &[";"]) {
        return false;
    }
    // The start of the last statement.
    let start = (open..last)
        .rev()
        .find(|&at| words.is(at, &[";", "{", "}", ":"]));
    // `if (a) break;` doesn't always.
    start.is_some_and(|start| words.is(start + 1, &["break", "return", "goto", "continue"]))
}

fn is_copy(code: &Code, path: &str, text: &[u8], one: &Proposal, names: &[&str]) -> bool {
    let Some(place) = &one.place else {
        return false;
    };
    let read;
    let text = if place.path == path {
        text
    } else {
        let Some(found) = (code.read)(&place.path) else {
            return false;
        };
        read = found;
        &read
    };
    let rest = text.get(place.start + one.name.len()..).unwrap_or_default();
    let Some(value) = rest.trim_ascii_start().strip_prefix(b"=") else {
        return false;
    };
    let end = value
        .iter()
        .position(|byte| matches!(byte, b',' | b'}' | b'/' | b'\n'));
    let value = String::from_utf8_lossy(&value[..end.unwrap_or(value.len())]);
    names.contains(&value.trim())
}
