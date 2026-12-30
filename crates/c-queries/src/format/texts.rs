//! What is inside the comments, the texts and the lines of the preprocessor.

use std::ops::Range;

use super::Changes;
use super::pieces::{Kind, Pieces, column_after};
use super::style::Style;

/// The text of a line that can be cut between two words.
fn width(text: &str) -> usize {
    text.chars().count()
}

/// The place of the last space where the start is not longer than `most`, or else of the first one after.
fn split_at(text: &str, most: usize) -> Option<usize> {
    let inside = text.trim_start();
    let first = text.len() - inside.len();
    let end = text.trim_end().len();
    let spaces = text.char_indices().enumerate();
    let mut spaces =
        spaces.filter(|(_, (at, letter))| *at > first && *at < end && matches!(letter, ' ' | '\t'));
    let mut found = None;
    for (count, (at, _)) in spaces.by_ref() {
        if count > most && found.is_some() {
            break;
        }
        found = Some(at);
        if count > most {
            break;
        }
    }
    found
}

/// Whether the end of the line before can go in front of this one: it isn't the start of a list, nor a mark.
fn can_receive(text: &str) -> bool {
    let text = text.trim();
    const MARKS: [&str; 10] = [
        "@", "\\", "TODO", "FIXME", "XXX", "-# ", "- ", "+ ", "* ", "```",
    ];
    let number = text.split(". ").next().unwrap_or_default();
    let is_numbered = number.len() < text.len()
        && (1..=2).contains(&number.len())
        && number.bytes().all(|byte| byte.is_ascii_digit());
    let mut letters = text.chars();
    let is_mark = |letter: Option<char>| letter.is_some_and(|one| one.is_ascii_punctuation());
    let (first, second) = (letters.next(), letters.next());
    second.is_some()
        && !is_numbered
        && !MARKS.iter().any(|mark| text.starts_with(mark))
        && !text.ends_with('\\')
        && !(is_mark(first) && is_mark(second))
}

/// A line of a comment: what is before its text, such as ` * `, and its text.
#[derive(Clone, Debug)]
struct Line {
    before: String,
    text: String,
}

/// Cuts the lines that are too long. What is too much goes in front of the next line, when it can. `column` is where the lines start,
/// and `last` what is needed after the last one.
fn reflowed(lines: &[Line], column: usize, most: usize, last: usize) -> Option<Vec<Line>> {
    if most == 0 {
        return None;
    }
    let mut found: Vec<Line> = Vec::new();
    let mut rest: Option<Line> = None;
    let mut is_changed = false;
    for (number, line) in lines.iter().enumerate() {
        let mut line = line.clone();
        if let Some(before) = rest.take() {
            if can_receive(&line.text) && line.before.trim() == before.before.trim() {
                line.text = format!("{} {}", before.text.trim_end(), line.text.trim_start());
            } else {
                found.push(before);
            }
        }
        let needed = if number + 1 == lines.len() { last } else { 0 };
        let mut is_waiting = false;
        loop {
            let start = column + width(&line.before);
            let is_long = start + width(line.text.trim_end()) + needed > most;
            let cut = split_at(&line.text, most.saturating_sub(start)).filter(|_| is_long);
            let Some(at) = cut else { break };
            is_changed = true;
            let next = Line {
                before: next_before(&line.before),
                text: line.text[at..].trim_start().to_owned(),
            };
            line.text.truncate(line.text[..at].trim_end().len());
            // All of it can be cut again, or only its end goes to the next line.
            let start = column + width(&next.before);
            let is_short = start + width(next.text.trim_end()) <= most;
            found.push(std::mem::replace(&mut line, next));
            if is_short && number + 1 < lines.len() {
                is_waiting = true;
                break;
            }
        }
        match is_waiting {
            true => rest = Some(line),
            false => found.push(line),
        }
    }
    found.extend(rest);
    is_changed.then_some(found)
}

/// What is before the text of the line after this one.
fn next_before(before: &str) -> String {
    match before.trim_end() {
        start if start.ends_with("/*") || start.ends_with("/**") => {
            let indent = &before[..before.len() - before.trim_start().len()];
            format!("{indent} * ")
        }
        _ => before.to_owned(),
    }
}

/// Whether a comment can't be cut: the licence of the file, or a mark for a tool.
fn is_kept(text: &str, style: &Style) -> bool {
    let inside = text.trim_start_matches(['/', '*']);
    style
        .kept_comments
        .iter()
        .any(|start| inside.starts_with(&**start))
        || text.contains("clang-format o")
}

/// The comments that are too long, from the columns where they start now.
pub fn comments(pieces: &Pieces, columns: &[usize], style: &Style) -> Vec<(usize, Changes)> {
    let mut found = Vec::new();
    // Without a limit, nothing is too long.
    let most = if style.reflows_comments {
        style.columns
    } else {
        0
    };
    let text = |at: usize| String::from_utf8_lossy(pieces.get(at)).into_owned();
    let is_line = |at: usize| {
        let piece = pieces.list.get(at);
        piece.is_some_and(|piece| piece.kind == Kind::Comment) && pieces.get(at).starts_with(b"//")
    };
    let mut at = 0;
    while at < pieces.list.len() {
        let piece = &pieces.list[at];
        let first = at;
        at += 1;
        if piece.kind != Kind::Comment || is_kept(&text(first), style) {
            continue;
        }
        let column = columns[first];
        if is_line(first) {
            // Those that follow each other are one text.
            while is_line(at)
                && pieces.list[at].breaks == 1
                && columns[at] == column
                && !is_kept(&text(at), style)
            {
                at += 1;
            }
            let lines = (first..at).map(|at| {
                let text = text(at);
                let marks = text.len() - text.trim_start_matches('/').len();
                let inside = text[marks..].trim_start_matches(' ');
                // The spaces of a list, or of some code, are a part of it.
                let spaces = text.len() - marks - inside.len();
                let (before, inside) = text.split_at(marks + spaces);
                Line {
                    before: before.to_owned(),
                    text: inside.to_owned(),
                }
            });
            let mut lines: Vec<Line> = lines.collect();
            // `//a` becomes `// a`.
            let mut has_tight = false;
            for line in &mut lines {
                let is_word = line.text.starts_with(|one: char| one.is_alphanumeric());
                if line.before.ends_with('/') && is_word {
                    line.before.push(' ');
                    has_tight = true;
                }
            }
            let new = reflowed(&lines, column, most, 0);
            if let Some(new) = new.or(has_tight.then_some(lines)) {
                let indent = super::layout::indentation(style, column, column);
                let new: Vec<String> = new
                    .into_iter()
                    .map(|line| {
                        format!("{}{}", line.before, line.text)
                            .trim_end()
                            .to_owned()
                    })
                    .collect();
                let range = piece.range.start..pieces.list[at - 1].range.end;
                found.push((first, vec![(range, new.join(&format!("\n{indent}")))]));
            }
            continue;
        }
        let whole = text(first);
        let Some(inside) = whole.strip_suffix("*/") else {
            continue;
        };
        // Its lines start where the first one does.
        let shift = column as isize - piece.column as isize;
        let mut lines = Vec::new();
        for (number, line) in inside.split('\n').enumerate() {
            let line = line.trim_end_matches('\r');
            if number == 0 {
                let marks = line.len() - line.trim_start_matches(['/', '*']).len();
                let spaces = line[marks..].len() - line[marks..].trim_start_matches(' ').len();
                let (before, text) = line.split_at(marks + spaces);
                lines.push(Line {
                    before: before.to_owned(),
                    text: text.to_owned(),
                });
                continue;
            }
            let spaces = line.len() - line.trim_start().len();
            let own = column_after(&line.as_bytes()[..spaces], 0, style.tab) as isize + shift;
            // In front of the comment, or below its text.
            let own = (own - column as isize).max(0) as usize;
            let rest = &line[spaces..];
            let star = rest.starts_with('*').then(|| {
                let after = &rest[1..];
                1 + after.len() - after.trim_start_matches(' ').len()
            });
            let (mark, text) = rest.split_at(star.unwrap_or(0));
            lines.push(Line {
                before: format!("{}{mark}", " ".repeat(own)),
                text: text.to_owned(),
            });
        }
        // `*/` alone on its line stays there.
        let is_alone =
            lines.len() > 1 && lines.last().is_some_and(|line| line.text.trim().is_empty());
        let end = if is_alone { lines.pop() } else { None };
        let needed = if is_alone { 0 } else { 3 };
        let Some(new) = reflowed(&lines, column, most, needed) else {
            continue;
        };
        let count = new.len();
        let mut out = String::new();
        for (number, line) in new.into_iter().enumerate() {
            let is_last = number + 1 == count && !is_alone;
            let line = format!("{}{}", line.before, line.text);
            let line = if is_last {
                line
            } else {
                line.trim_end().to_owned()
            };
            if number > 0 {
                out.push('\n');
                out += &indented(&line, column, style);
            } else {
                out += &line;
            }
        }
        if let Some(end) = end {
            out.push('\n');
            let start = column + end.before.len();
            out += &super::layout::indentation(style, start, start);
        }
        out += "*/";
        found.push((first, vec![(piece.range.clone(), out)]));
    }
    found
}

/// A line after another one of the same comment, with the tabs of the style.
fn indented(line: &str, column: usize, style: &Style) -> String {
    let inside = line.trim_start_matches(' ');
    let start = column + line.len() - inside.len();
    match inside.is_empty() {
        true => String::new(),
        false => super::layout::indentation(style, start, start) + inside,
    }
}

/// The texts that are too long: `"a b"` becomes `"a "`, then `"b"` below it.
pub fn texts(pieces: &Pieces, columns: &[usize], style: &Style) -> Vec<(usize, Changes)> {
    let mut found = Vec::new();
    if style.columns == 0 || !style.cuts_texts {
        return found;
    }
    for (at, piece) in pieces.list.iter().enumerate() {
        let own = pieces.get(at);
        let column = columns[at];
        // What has to stay on its line.
        let after = match pieces.list.get(at + 1) {
            Some(next) if next.breaks == 0 && matches!(pieces.get(at + 1), b"," | b")" | b";") => 1,
            _ => 0,
        };
        let is_plain = piece.kind == Kind::Text && own.starts_with(b"\"") && own.is_ascii();
        let end = column + own.len() + after;
        if !is_plain || end <= style.columns || own.contains(&b'\n') {
            continue;
        }
        let Some(inside) = own.get(1..own.len() - 1) else {
            continue;
        };
        let indent = super::layout::indentation(style, column, column);
        // Without the two quotes.
        let most = style.columns.saturating_sub(column + 2);
        let mut start = 0;
        let mut parts = Vec::new();
        while inside.len() - start + after > most {
            let part = &inside[start..];
            let mut last = [None; 2];
            let mut next = 0;
            while next < part.len() && next < most {
                let length = if part[next] == b'\\' { 2 } else { 1 };
                match part[next] {
                    b' ' => last[0] = Some(next + 1),
                    b'/' => last[1] = Some(next + 1),
                    _ => {}
                }
                next += length;
            }
            let Some(cut) = last[0].or(last[1]).filter(|cut| *cut < part.len()) else {
                break;
            };
            parts.push(start..start + cut);
            start += cut;
        }
        if parts.is_empty() {
            continue;
        }
        let first = piece.range.start + 1;
        let changes = parts.into_iter().map(|part| {
            let at = first + part.end;
            (at..at, format!("\"\n{indent}\""))
        });
        found.push((at, changes.collect()));
    }
    found
}

/// A line of the preprocessor, with what is in it.
struct Define {
    /// The spaces before its value.
    gap: Range<usize>,
    /// The column after its name and its parameters.
    column: usize,
    /// The first word of the value.
    first: usize,
}

/// `#define NAME(a) value`. `None` without a value, or when it starts on another line.
fn define_at(pieces: &Pieces, at: usize) -> Option<Define> {
    let piece = &pieces.list[at];
    let text = std::str::from_utf8(pieces.get(at)).ok()?;
    if text.contains('\n') {
        return None;
    }
    let inside = text.strip_prefix('#')?.trim_start_matches([' ', '\t']);
    let rest = inside.strip_prefix("define")?;
    let name = rest.trim_start_matches([' ', '\t']);
    if name.len() == rest.len() {
        return None;
    }
    let is_letter = |one: char| one.is_alphanumeric() || one == '_';
    let mut end = name.find(|one| !is_letter(one))?;
    if name[end..].starts_with('(') {
        end += name[end..].find(')')? + 1;
    }
    let value = name[end..].trim_start_matches([' ', '\t']);
    if value.is_empty()
        || value.starts_with(['\\', '\n', '\r', '/'])
        || value.len() == name.len() - end
    {
        return None;
    }
    let start = text.len() - name.len() + end;
    let first = value
        .split([' ', '\t', '\n', '('])
        .next()
        .unwrap_or_default();
    Some(Define {
        gap: piece.range.start + start..piece.range.end - value.len(),
        column: piece.column + column_after(&text.as_bytes()[..start], 0, 8),
        first: width(first).max(1),
    })
}

/// The values of the macros that follow each other are below each other, and the `\` at the end of the lines too.
pub fn macros(pieces: &Pieces, style: &Style) -> Changes {
    let mut found = Changes::new();
    if style.aligns_macros {
        let mut group: Vec<Define> = Vec::new();
        let mut last: Option<usize> = None;
        for at in 0..pieces.list.len() {
            let piece = &pieces.list[at];
            if piece.kind == Kind::Comment {
                // At the end of a line, or alone on its own.
                let is_apart = piece.breaks > 0;
                if is_apart && !style.aligns_macros_across_comments {
                    align(&mut found, &mut group, style);
                }
                last = Some(at);
                continue;
            }
            let define = (piece.kind == Kind::Directive)
                .then(|| define_at(pieces, at))
                .flatten();
            let is_next = last.is_some_and(|last| last + 1 == at)
                && (piece.breaks == 1 || style.aligns_macros_across_lines);
            match define {
                Some(define) => {
                    let most = if style.columns > 0 {
                        style.columns
                    } else {
                        usize::MAX
                    };
                    let widest = group.iter().map(|one| one.column).max().unwrap_or(0);
                    let longest = group.iter().map(|one| one.first).max().unwrap_or(0);
                    let is_long = widest.max(define.column) + 1 + longest.max(define.first) > most;
                    if !is_next || is_long {
                        align(&mut found, &mut group, style);
                    }
                    group.push(define);
                }
                None => align(&mut found, &mut group, style),
            }
            last = Some(at);
        }
        align(&mut found, &mut group, style);
    }
    if style.aligns_escapes {
        for (at, piece) in pieces.list.iter().enumerate() {
            let text = pieces.get(at);
            if piece.kind == Kind::Directive && text.windows(2).any(|two| two == b"\\\n") {
                align_escapes(&mut found, piece.range.start, text, style);
            }
        }
        found.sort_by_key(|(range, _)| (range.start, range.end));
    }
    found
}

fn align(found: &mut Changes, group: &mut Vec<Define>, style: &Style) {
    let column = group.iter().map(|one| one.column + 1).max().unwrap_or(0);
    for one in group.drain(..) {
        let spaces = gap(one.column, column, style);
        found.push((one.gap, spaces));
    }
}

/// The spaces from a column to another one, with the tabs of the style.
fn gap(from: usize, to: usize, style: &Style) -> String {
    let count = to.saturating_sub(from).max(1);
    if style.tabs != super::style::Tabs::Always {
        return " ".repeat(count);
    }
    let (mut left, mut column, mut out) = (count, from, String::new());
    loop {
        let next = style.tab - column % style.tab;
        if left < next || left == 1 {
            return out + &" ".repeat(left);
        }
        out.push('\t');
        left -= next;
        column += next;
    }
}

/// The `\` go just after the longest line, as `AlignEscapedNewlines: Left` says it, or at the end of the lines.
fn align_escapes(found: &mut Changes, start: usize, text: &[u8], style: &Style) {
    let mut lines = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        let own = line.strip_suffix(b"\n").unwrap_or(line);
        let own = own.strip_suffix(b"\r").unwrap_or(own);
        if let Some(inside) = own.strip_suffix(b"\\") {
            let kept = inside.trim_ascii_end();
            let column = column_after(kept, 0, style.tab);
            lines.push((start + at + kept.len()..start + at + inside.len(), column));
        }
        at += line.len();
    }
    let widest = lines.iter().map(|(_, column)| *column).max().unwrap_or(0);
    let column = match style.escapes_at_the_end && style.columns > 0 {
        true => (style.columns - 1).max(widest + 1),
        false => widest + 1,
    };
    for (range, own) in lines {
        found.push((range, gap(own, column, style)));
    }
}

/// The `#include`s of each group, in the order of their names.
pub fn includes(path: &str, pieces: &Pieces, style: &Style) -> Changes {
    let mut found = Changes::new();
    if !style.sorts_includes {
        return found;
    }
    let include = |at: usize| -> Option<&str> {
        let piece = pieces
            .list
            .get(at)
            .filter(|piece| piece.kind == Kind::Directive)?;
        let text = std::str::from_utf8(&pieces.text[piece.range.clone()]).ok()?;
        let inside = text
            .strip_prefix('#')?
            .trim_start()
            .strip_prefix("include")?
            .trim();
        (inside.starts_with(['"', '<']) && !inside.contains(['\\', '\n'])).then_some(inside)
    };
    let stem = |path: &str| {
        let name = path.rsplit('/').next().unwrap_or(path);
        name.split('.').next().unwrap_or(name).to_owned()
    };
    let own = stem(path);
    let mut at = 0;
    let mut has_main = false;
    while at < pieces.list.len() {
        let first = at;
        while include(at).is_some() && (at == first || pieces.list[at].breaks == 1) {
            at += 1;
        }
        let count = at - first;
        at = at.max(first + 1);
        // A comment at the end of a line goes with it: these groups stay as they are.
        let has_comment = pieces
            .list
            .get(first + count)
            .is_some_and(|next| next.kind == Kind::Comment && next.breaks == 0);
        if count < 2 || has_comment {
            continue;
        }
        let is_main = |name: &str| {
            let inside = name.trim_matches(['"', '<', '>']);
            name.starts_with('"') && !path.ends_with(".h") && own.starts_with(&stem(inside))
        };
        let lines = (first..first + count).filter_map(|at| Some((at, include(at)?.to_owned())));
        let mut lines: Vec<(usize, String)> = lines.collect();
        // The header of the file itself is the first one.
        let main = lines.iter().find(|(_, name)| !has_main && is_main(name));
        let main = main.map(|(at, _)| *at);
        has_main |= main.is_some();
        // `"a.h"` is before `<a.h>`, as their first letters are.
        lines.sort_by_cached_key(|(at, name)| {
            let shown = match style.ignores_case {
                true => name.to_lowercase(),
                false => name.clone(),
            };
            (Some(*at) != main, name.starts_with('<'), shown)
        });
        for (place, (from, _)) in (first..first + count).zip(&lines) {
            if place != *from {
                let text = String::from_utf8_lossy(pieces.get(*from)).into_owned();
                found.push((pieces.list[place].range.clone(), text));
            }
        }
    }
    found
}
