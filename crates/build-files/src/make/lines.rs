//! Cuts a Makefile into its lines: those that end with a backslash are joined, and the comments are
//! removed.

use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;

use super::evaluator::proofs;

/// A line, once joined with the next ones when it continues.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Line<'t> {
    /// Starts at 1.
    pub number: usize,
    /// As it is written, without the end of the line.
    pub raw: &'t str,
    /// What [`Line::code`] gives, when it is already known.
    known: Option<&'t str>,
}

/// The lines of a file, for all those that include it.
#[derive(Debug)]
pub(crate) struct Cut {
    text: Rc<str>,
    /// The number of each line, where it is, and its code.
    lines: Vec<(usize, Range<usize>, Box<str>)>,
    /// See [`proofs`].
    proofs: Vec<[Range<usize>; 2]>,
}

/// Where a part of a text is in it.
fn place_in(text: &str, part: &str) -> Range<usize> {
    let start = part.as_ptr() as usize - text.as_ptr() as usize;
    start..start + part.len()
}

impl Cut {
    pub fn new(text: Rc<str>) -> Self {
        let all = lines(&text, 1).map(|line| {
            let code = line.code().into_owned().into();
            (line.number, place_in(&text, line.raw), code)
        });
        let proofs =
            proofs(&text).map(|(name, inside)| [name, inside].map(|one| place_in(&text, one)));
        Self {
            lines: all.collect(),
            proofs: proofs.collect(),
            text: text.clone(),
        }
    }

    pub fn lines(&self) -> impl Iterator<Item = Line<'_>> {
        self.lines.iter().map(|(number, raw, code)| Line {
            number: *number,
            raw: &self.text[raw.clone()],
            known: Some(code),
        })
    }

    pub fn proofs(&self) -> Vec<(&str, &str)> {
        let all = self.proofs.iter();
        all.map(|[name, inside]| (&self.text[name.clone()], &self.text[inside.clone()]))
            .collect()
    }
}

/// The lines of a text. The first one has this number.
pub(crate) fn lines(text: &str, first: usize) -> impl Iterator<Item = Line<'_>> {
    let mut rest = text;
    let mut number = first;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut end = 0;
        let mut count = 0;
        loop {
            let line = rest[end..].find('\n').map(|length| end + length);
            count += 1;
            let line_end = line.unwrap_or(rest.len());
            let is_continued = is_odd(&rest[..line_end]);
            end = line.map_or(rest.len(), |line| line + 1);
            if !is_continued || end == rest.len() {
                let raw = rest[..line_end].trim_end_matches('\r');
                let line = Line {
                    number,
                    raw,
                    known: None,
                };
                number += count;
                rest = &rest[end..];
                return Some(line);
            }
        }
    })
}

/// Whether a line ends with a backslash that isn't after another one.
fn is_odd(line: &str) -> bool {
    let line = line.trim_end_matches('\r');
    let backslashes = line.bytes().rev().take_while(|&byte| byte == b'\\');
    backslashes.count() % 2 == 1
}

impl<'t> Line<'t> {
    /// The line for Make: a backslash at the end of a line and the spaces around it are only one
    /// space, and what is after a `#` is a comment.
    pub fn code(&self) -> Cow<'t, str> {
        match self.known {
            Some(known) => known.into(),
            None => without_comment(&joined(self.raw)).into(),
        }
    }

    /// A line of a recipe, for the shell: only the first tab is removed.
    pub fn command(&self) -> String {
        let mut command = String::with_capacity(self.raw.len());
        for (at, line) in self.raw.split('\n').enumerate() {
            if at > 0 {
                command.push('\n');
            }
            command += line.strip_prefix('\t').unwrap_or(line);
        }
        command
    }
}

/// Joins the lines that a backslash continues.
pub(crate) fn joined(text: &str) -> String {
    if !text.contains('\n') {
        return text.to_owned();
    }
    let mut joined = String::with_capacity(text.len());
    for line in text.split('\n') {
        if joined.is_empty() {
            joined += line;
        } else {
            joined.truncate(joined.trim_end_matches('\\').len());
            joined.truncate(joined.trim_end().len());
            joined.push(' ');
            joined += line.trim_start();
        }
        joined.truncate(joined.trim_end_matches('\r').len());
    }
    joined
}

/// Removes what is after a `#`. After a backslash, it is only a character.
pub(crate) fn without_comment(line: &str) -> String {
    if !line.contains('#') {
        return line.to_owned();
    }
    let mut code = String::with_capacity(line.len());
    let mut backslashes = 0;
    // In `$(shell grep -c '#' a)`, it is part of the call.
    let mut depth = 0;
    let mut previous = ' ';
    for one in line.chars() {
        match one {
            '#' if backslashes % 2 == 1 => {
                code.pop();
            }
            '#' if depth == 0 => break,
            '(' | '{' if depth > 0 || previous == '$' => depth += 1,
            ')' | '}' if depth > 0 => depth -= 1,
            _ => {}
        }
        backslashes = if one == '\\' { backslashes + 1 } else { 0 };
        previous = one;
        code.push(one);
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continued_lines() {
        let text = "A = 1 \\\n  2 # no\n\tcc \\\n\t  -c\nB = \\#x\r\nlast\\\\\nend \\";
        let found: Vec<_> = lines(text, 1).collect();
        let numbers: Vec<_> = found.iter().map(|line| line.number).collect();
        assert_eq!(numbers, [1, 3, 5, 6, 7]);
        assert_eq!(found[0].code(), "A = 1 2 ");
        assert_eq!(found[1].command(), "cc \\\n  -c");
        assert_eq!(found[2].code(), "B = #x");
        assert_eq!(found[3].code(), "last\\\\");
        assert_eq!(found[4].raw, "end \\");
    }

    #[test]
    fn comments() {
        assert_eq!(
            without_comment("a $(shell grep '#' b) c # d"),
            "a $(shell grep '#' b) c "
        );
        assert_eq!(without_comment("# a"), "");
    }
}
