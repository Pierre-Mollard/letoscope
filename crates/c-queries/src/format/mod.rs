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
pub mod style;
mod texts;
mod wrap;

use std::collections::HashMap;
use std::ops::Range;

use c_linker::Kind;
use c_parser::{Source, TokenKind};

use crate::Code;
use crate::error::DiagnosticKind;

use layout::{Gap, Layout, indentation};
use pieces::Pieces;
pub use style::Style;

/// What to replace, and with what.
pub(crate) type Changes = Vec<(Range<usize>, String)>;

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
    // When the comments and the texts can't be cut without a doubt, only the spaces change.
    let found = changes(path, text, &pieces, style, true);
    let mut found = match are_same(path, text, &apply(text, &found)) {
        true => found,
        false => changes(path, text, &pieces, style, false),
    };
    let is_inside = |range: &Range<usize>| {
        range.end > part.start && range.start < part.end || part == (0..text.len())
    };
    found.retain(|(range, _)| is_inside(range));
    if !are_same(path, text, &apply(text, &found)) {
        return Err(format!("{path}: the code would change"));
    }
    Ok(found)
}

/// All the changes, in order. `has_texts` says whether the comments, the texts and the lines of the preprocessor change too.
fn changes(path: &str, text: &[u8], pieces: &Pieces, style: &Style, has_texts: bool) -> Changes {
    let gaps = Layout::new(pieces, style).run();
    let columns = columns_of(pieces, &gaps, style);
    let mut inside: HashMap<usize, Changes> = HashMap::new();
    if has_texts {
        inside.extend(texts::comments(pieces, &columns, style));
        inside.extend(texts::texts(pieces, &columns, style));
    }
    let mut found = Vec::new();
    let mut last = 0;
    // The end of the comments that are written again.
    let mut done = 0;
    for (at, (piece, gap)) in pieces.list.iter().zip(gaps).enumerate() {
        if piece.range.end <= done {
            last = piece.range.end;
            continue;
        }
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
        if let Some(changes) = inside.remove(&at) {
            done = changes.last().map_or(0, |(range, _)| range.end);
            found.extend(changes);
            continue;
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
    if has_texts {
        found.extend(texts::macros(pieces, style));
        found.extend(texts::includes(path, pieces, style));
    }
    found.retain(|(range, new)| text[range.clone()] != *new.as_bytes());
    found.sort_by_key(|(range, _)| (range.start, range.end));
    found
}

/// Where each piece starts, once the code is formatted.
fn columns_of(pieces: &Pieces, gaps: &[Gap], style: &Style) -> Vec<usize> {
    let mut found = Vec::with_capacity(gaps.len());
    // The end of the last piece, now and in the file.
    let (mut end, mut old) = (0, 0);
    for (at, (piece, gap)) in pieces.list.iter().zip(gaps).enumerate() {
        let column = match *gap {
            Gap::Keep if piece.breaks > 0 => piece.column,
            Gap::Keep => end + piece.column.saturating_sub(old),
            Gap::Spaces(count) => end + count,
            Gap::Line(_, column, _) => column,
        };
        found.push(column);
        end = pieces::column_after(pieces.get(at), column, style.tab);
        old = pieces::column_after(pieces.get(at), piece.column, style.tab);
    }
    found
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

/// Whether two texts have the same code and the same comments. The comments can be cut between two words, the texts can be cut in two, and
/// the `#include`s can be in another order.
fn are_same(path: &str, one: &[u8], other: &[u8]) -> bool {
    let read = |text: &[u8]| {
        let source = Source::of_file(path, text);
        let tokens = source.tokens();
        let mut includes = Vec::new();
        let mut found: Vec<(TokenKind, Vec<u8>)> = Vec::new();
        for token in &tokens {
            let own = &text[token.start()..token.end()];
            match token.kind {
                TokenKind::Space | TokenKind::Newline => {}
                TokenKind::HeaderName => includes.push(own.to_vec()),
                TokenKind::LineComment | TokenKind::BlockComment => {
                    // Only the words: the marks at the start of the lines move with them.
                    let is_mark = |byte: &u8| matches!(byte, b'/' | b'*');
                    let words = own.split(|byte| byte.is_ascii_whitespace() || is_mark(byte));
                    let words: Vec<Vec<u8>> = words
                        .filter(|word| !word.is_empty())
                        .map(<[u8]>::to_vec)
                        .collect();
                    let words = words.join(&b' ');
                    match found.last_mut() {
                        Some((kind, last))
                            if *kind == TokenKind::LineComment && token.kind == *kind =>
                        {
                            last.push(b' ');
                            last.extend(words);
                            *last = last.trim_ascii().to_vec();
                        }
                        _ => found.push((token.kind, words)),
                    }
                }
                TokenKind::String => match found.last_mut() {
                    // `"a " "b"`
                    Some((TokenKind::String, last))
                        if last.ends_with(b"\"") && own.starts_with(b"\"") =>
                    {
                        last.pop();
                        last.extend_from_slice(&own[1..]);
                    }
                    _ => found.push((token.kind, own.to_vec())),
                },
                _ => found.push((token.kind, own.to_vec())),
            }
        }
        includes.sort();
        (found, includes)
    };
    read(one) == read(other)
}
