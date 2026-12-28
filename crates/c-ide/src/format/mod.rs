//! Formats the code: only the spaces and the line ends change.
//!
//! - `style` reads the `.clang-format` of the project.
//! - `pieces` says what each piece of the code is.
//! - `layout` says what is before each one.
//! - `wrap` cuts the lines that are too long.
//!
//! The result is read again: it must have the same pieces in the same order, or nothing is changed.

mod layout;
mod pieces;
mod style;
mod wrap;

use std::ops::Range;

use c_linker::Kind;
use c_parser::{Source, TokenKind};

use crate::Code;
use crate::error::DiagnosticKind;

use layout::{Gap, Layout, indentation};
use pieces::Pieces;
pub use style::Style;

/// The changes that format a file, or only what is in `part`: what to replace, and with what. In order. `is_type` says
/// whether a name is a type. `Err` when the code would not be the same any more, which is a mistake here.
pub fn format(
    path: &str,
    text: &[u8],
    part: Range<usize>,
    style: &Style,
    is_type: &dyn Fn(&str) -> bool,
) -> Result<Vec<(Range<usize>, String)>, String> {
    if style.is_off {
        return Ok(Vec::new());
    }
    let pieces = Pieces::read(path, text, style.tab, is_type);
    let gaps = Layout::new(&pieces, style).run();
    let mut found = Vec::new();
    let mut last = 0;
    for (piece, gap) in pieces.list.iter().zip(gaps) {
        let before = last..piece.range.start;
        last = piece.range.end;
        let new = match gap {
            Gap::Keep => continue,
            Gap::Spaces(count) => " ".repeat(count),
            Gap::Line(breaks, column, indent) => {
                "\n".repeat(breaks) + &indentation(style, column, indent)
            }
        };
        if text[before.clone()] != *new.as_bytes() {
            found.push((before, new));
        }
        if let Gap::Line(_, column, _) = gap
            && piece.kind == pieces::Kind::Comment
            && column != piece.column
        {
            let shift = column as isize - piece.column as isize;
            move_lines(&mut found, text, piece.range.clone(), shift, style);
        }
    }
    // The spaces at the end of the file.
    let end = text.trim_ascii_end().len().max(last);
    if last > 0 && text[end..] != *b"\n" && text[last..end].is_empty() {
        found.push((end..text.len(), "\n".to_owned()));
    }
    let is_inside = |range: &Range<usize>| {
        range.end > part.start && range.start < part.end || part == (0..text.len())
    };
    found.retain(|(range, _)| is_inside(range));
    let new = apply(text, &found);
    if !are_same(path, text, &new) {
        return Err(format!("{path}: the code would change"));
    }
    Ok(found)
}

/// The files that say how the code is written, in the folder of a file or in those around it.
pub const STYLE_FILES: [&str; 2] = [".clang-format", "_clang-format"];

/// The same as [`format`], for a file of a project. `Err` says why it isn't done: some code that isn't finished would go
/// anywhere.
pub fn format_file(
    code: &Code,
    path: &str,
    text: &[u8],
    part: Range<usize>,
    style: &Style,
) -> Result<Vec<(Range<usize>, String)>, NotFormatted> {
    let mistakes = crate::diagnostics(code, path, text).into_iter();
    let mut mistakes = mistakes.filter(|one| one.kind == DiagnosticKind::Syntax && one.is_always);
    if let Some(one) = mistakes.next() {
        return Err(NotFormatted::Unfinished(one.range.start, one.message));
    }
    let projects = [Some(code.project), code.system.map(|system| system.project)];
    let is_type = |name: &str| {
        projects.into_iter().flatten().any(|project| {
            let name = project.find_name(name);
            let mut places = name
                .map_or(&[][..], |name| project.declared_as(name))
                .iter();
            places.any(|&place| project.declared(place).kind == Kind::Typedef)
        })
    };
    format(path, text, part, style, &is_type).map_err(NotFormatted::Wrong)
}

/// Why a file isn't formatted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotFormatted {
    /// The offset of a mistake, and its message.
    Unfinished(usize, String),
    /// A mistake of ours.
    Wrong(String),
}

/// Moves the next lines of a comment with its first one.
fn move_lines(
    found: &mut Vec<(Range<usize>, String)>,
    text: &[u8],
    comment: Range<usize>,
    shift: isize,
    style: &Style,
) {
    let mut start = comment.start;
    for line in text[comment.clone()]
        .split_inclusive(|byte| *byte == b'\n')
        .skip(1)
    {
        start = match start == comment.start {
            true => {
                comment.start
                    + text[comment.clone()]
                        .iter()
                        .position(|byte| *byte == b'\n')
                        .map_or(0, |at| at + 1)
            }
            false => start,
        };
        let spaces = line.len() - line.trim_ascii_start().len();
        if spaces < line.len() {
            let column = pieces::column_after(&line[..spaces], 0, style.tab) as isize + shift;
            let new = indentation(style, column.max(0) as usize, column.max(0) as usize);
            if line[..spaces] != *new.as_bytes() {
                found.push((start..start + spaces, new));
            }
        }
        start += line.len();
    }
}

pub fn apply(text: &[u8], changes: &[(Range<usize>, String)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut last = 0;
    for (range, new) in changes {
        out.extend_from_slice(&text[last..range.start]);
        out.extend_from_slice(new.as_bytes());
        last = range.end;
    }
    out.extend_from_slice(&text[last..]);
    out
}

/// Whether two texts have the same code and the same comments.
fn are_same(path: &str, one: &[u8], other: &[u8]) -> bool {
    let read = |text: &[u8]| {
        let source = Source::of_file(path, text);
        let tokens = source.tokens();
        let tokens = tokens
            .iter()
            .filter(|token| !matches!(token.kind, TokenKind::Space | TokenKind::Newline));
        let tokens = tokens.map(|token| {
            let text = &text[token.start()..token.end()];
            let is_comment = token.kind == TokenKind::BlockComment;
            // Only the start of its lines can move.
            let lines = text.split(|byte| *byte == b'\n');
            let kept: Vec<&[u8]> = lines
                .map(|line| {
                    if is_comment {
                        line.trim_ascii_start()
                    } else {
                        line
                    }
                })
                .collect();
            (token.kind, kept.join(&b'\n'))
        });
        tokens.collect::<Vec<_>>()
    };
    read(one) == read(other)
}
