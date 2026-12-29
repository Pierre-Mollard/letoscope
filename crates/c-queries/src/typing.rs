//! Keeps the rest of a file while the user writes a part of it.
//!
//! After `/*` or `{`, everything that follows would be in the comment or in the function, until it is closed: its names
//! would disappear, then come back. For a header, all the files that use it would be read again twice.

use std::collections::HashSet;
use std::ops::Range;

use c_linker::Project;
use c_parser::{CFile, DeclarationKind, Macros, Source, Token, TokenKind, UseKind};

use c_linker::words::word_at;

/// How to read a text while the user changes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Written {
    /// What was changed is finished: this text can be the `old` one of the next time.
    Finished,
    /// Something is open, but it hides nothing.
    Open,
    Half(HalfWritten),
}

/// The lines that hide the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HalfWritten {
    /// The lines that are not finished.
    pub lines: Range<usize>,
    /// The text without them. All the rest is at the same place.
    pub rest: Vec<u8>,
}

/// Whether the lines that have changed since `old`, the last text that was finished, hide what is around them.
pub fn written(project: &Project, path: &str, old: &[u8], new: &[u8]) -> Written {
    let macros = project.macros();
    let source = Source::of_file(path, new);
    let tokens = source.tokens();
    let mut lines = changed_lines(old, new);
    let mut end = end_of(&source, &tokens, &lines);
    // Two functions can begin with the same lines: the new one is then also at another place.
    let mut other = lines.clone();
    while end != End::Sure
        && let Some(before) = line_above(new, &other)
    {
        other = before;
        let other_end = end_of(&source, &tokens, &other);
        if other_end < end {
            (lines, end) = (other.clone(), other_end);
        }
    }
    if end == End::Sure {
        return Written::Finished;
    }
    let mut rest = new.to_vec();
    let hidden = rest[lines.clone()].iter_mut();
    hidden
        .filter(|byte| !matches!(byte, b'\n' | b'\r'))
        .for_each(|byte| *byte = b' ');
    let (now, other) = (
        Content::read(path, new, macros),
        Content::read(path, &rest, macros),
    );
    if end == End::Unsure && now.problems <= other.problems {
        return Written::Open;
    }
    // The same names, at their new place, and those that were in the lines that changed.
    let old_end = old.len() - (new.len() - lines.end);
    let mut replaced = HashSet::new();
    let before = Content::read(path, old, macros).names.into_iter();
    let before = before.filter_map(|(offset, name)| match offset {
        offset if offset < lines.start => Some((offset, name)),
        offset if offset >= old_end => Some((offset - old_end + lines.end, name)),
        _ => {
            replaced.insert(&old[word_at(old, offset)]);
            None
        }
    });
    let before: Vec<_> = before.collect();
    let count_kept = |content: &Content| {
        let kept = before.iter().filter(|name| content.names.contains(name));
        kept.count()
    };
    // Leaving the lines out also loses the names that they still have.
    let is_same = |(offset, _): &&(usize, Named)| {
        lines.contains(offset) && replaced.contains(&new[word_at(new, *offset)])
    };
    let own = now.names.iter().filter(is_same).count();
    if count_kept(&other) > count_kept(&now) + own {
        Written::Half(HalfWritten { lines, rest })
    } else {
        Written::Open
    }
}

#[derive(PartialEq, Eq, Hash)]
enum Named {
    /// And whether it is defined there.
    Declared(DeclarationKind, bool),
    Used(UseKind),
}

struct Content {
    /// What the file declares and uses, each with its offset.
    names: HashSet<(usize, Named)>,
    problems: usize,
}

impl Content {
    fn read(path: &str, text: &[u8], macros: &Macros) -> Self {
        let file = CFile::read_with(&Source::of_file(path, text), path, macros);
        let declared = file.declarations.list.iter().filter_map(|one| {
            let name = one.name.as_ref()?;
            Some((name.start(), Named::Declared(one.kind, one.defined)))
        });
        let used = file.uses.list.iter();
        let used = used.map(|one| (one.name.start(), Named::Used(one.kind)));
        Self {
            names: declared.chain(used).collect(),
            problems: file.declarations.problems.len() + file.uses.problems.len(),
        }
    }
}

/// The lines of `new` that are not in `old`: from the first difference to the last one.
fn changed_lines(old: &[u8], new: &[u8]) -> Range<usize> {
    let lines = |text| <[u8]>::split_inclusive(text, |byte| *byte == b'\n');
    let same = |(one, other): &(&[u8], &[u8])| one == other;
    let length = |(line, _): (&[u8], &[u8])| line.len();
    let before: usize = lines(new)
        .zip(lines(old))
        .take_while(same)
        .map(length)
        .sum();
    let (old, left) = (&old[before..], &new[before..]);
    let ends = lines(left).rev().zip(lines(old).rev());
    let after: usize = ends.take_while(same).map(length).sum();
    before..new.len() - after
}

/// The same lines, one line higher, when the line above is also the last one: `b a` in `a b a c` can be `a b` too.
fn line_above(text: &[u8], lines: &Range<usize>) -> Option<Range<usize>> {
    let start_of_last = |end: usize| {
        let inside = &text[..end.checked_sub(1)?];
        let newline = inside.iter().rposition(|byte| *byte == b'\n');
        Some(newline.map_or(0, |newline| newline + 1))
    };
    let (above, last) = (start_of_last(lines.start)?, start_of_last(lines.end)?);
    let is_same = lines.start <= last && text[above..lines.start] == text[last..lines.end];
    is_same.then_some(above..last)
}

/// Whether some lines are finished.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum End {
    /// They can't hide what follows: what they open is closed, and the last statement ends.
    Sure,
    /// `static int run(int a)` isn't finished, but it can also be a macro, that needs nothing after it.
    Unsure,
    /// Something is open, or needs something after it: `(`, `/*`, `a->`.
    Never,
}

fn end_of(source: &Source, tokens: &[Token], lines: &Range<usize>) -> End {
    /// Where we are in a line.
    enum Line {
        Start,
        /// After the `#` of a directive, then after its name.
        Hash,
        Directive,
        Code,
    }
    const IF: u8 = b'#';
    let mut open = Vec::new();
    let mut last = None;
    let mut line = Line::Start;
    let first = tokens.partition_point(|token| token.end() <= lines.start);
    let tokens = tokens[first..].iter();
    for token in tokens.take_while(|token| token.start() < lines.end) {
        if token.kind == TokenKind::BlockComment && token.end() > lines.end {
            return End::Never;
        }
        if token.kind == TokenKind::Newline {
            line = Line::Start;
        }
        if !token.kind.is_significant() {
            continue;
        }
        let text = source.text(token);
        line = match (line, &*text) {
            (Line::Start, b"#") => Line::Hash,
            (Line::Hash, b"if" | b"ifdef" | b"ifndef") => {
                open.push(IF);
                Line::Directive
            }
            (Line::Hash, b"endif") if open.pop() != Some(IF) => return End::Never,
            (Line::Hash | Line::Directive, _) => Line::Directive,
            _ => Line::Code,
        };
        if !matches!(line, Line::Code) {
            continue;
        }
        match &*text {
            b"(" => open.push(b')'),
            b"[" => open.push(b']'),
            b"{" => open.push(b'}'),
            b")" | b"]" | b"}" if open.pop() != text.first().copied() => {
                return End::Never;
            }
            _ => {}
        }
        last = Some((token.kind, text));
    }
    match last {
        _ if !open.is_empty() => End::Never,
        None => End::Sure,
        Some((TokenKind::Symbol, text)) => match &*text {
            b";" | b"}" | b"," | b":" => End::Sure,
            b")" | b"]" => End::Unsure,
            _ => End::Never,
        },
        Some(_) => End::Unsure,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_that_changed() {
        let changed = |old: &str, new: &str| {
            let lines = changed_lines(old.as_bytes(), new.as_bytes());
            new[lines].to_owned()
        };
        assert_eq!(changed("a\nb\nc\n", "a\nb\nc\n"), "");
        assert_eq!(changed("a\nb\nc\n", "a\nnew\nb\nc\n"), "new\n");
        assert_eq!(changed("a\nb\nc\n", "a\nbd\nc\n"), "bd\n");
        assert_eq!(changed("a\nb\nc\n", "a\nb\nc"), "c");
        assert_eq!(changed("a\nb\nc\n", "ax\nb\ncx\n"), "ax\nb\ncx\n");
        assert_eq!(changed("", "a"), "a");
        assert_eq!(changed("a", ""), "");
        assert_eq!(changed(" a\n b\n", " a\n c\n b\n"), " c\n");
        // The same line twice.
        assert_eq!(changed("a\na\n", "a\na\na\n"), "a\n");
    }

    #[test]
    fn same_lines_at_another_place() {
        let text = b"a\nb\na\nb\na\nc\n";
        let mut lines = 4..8;
        let mut places = Vec::new();
        while let Some(above) = line_above(text, &lines) {
            places.push(above.clone());
            lines = above;
        }
        assert_eq!(places, [2..6, 0..4]);
        assert_eq!(line_above(text, &(8..12)), None);
        // A function that begins as the next one: only its first lines are at the end.
        let old = "void a(void)\n{\n    b();\n}\n";
        let new = format!("void a(void)\n{{\n    c();\n}}\n{old}");
        let project = Project::new(Macros::default(), Vec::new());
        assert_eq!(
            written(&project, "a.c", old.as_bytes(), new.as_bytes()),
            Written::Finished
        );
    }

    #[test]
    fn what_hides_the_rest() {
        let old =
            "int before;\nvoid run(void) {\n    step();\n}\nint after(void) { return before; }\n";
        let project = Project::new(Macros::default(), Vec::new());
        let hidden = |place: &str, line: &str| {
            let new = old.replacen(place, &format!("{line}\n{place}"), 1);
            let found = written(&project, "a.c", old.as_bytes(), new.as_bytes());
            let Written::Half(found) = found else {
                return None;
            };
            assert_eq!(found.rest.len(), new.len());
            Some(new[found.lines].to_owned())
        };
        let (inside, outside) = ("    step();", "void run");
        assert_eq!(hidden(inside, "/* é"), Some("/* é\n".into()));
        assert_eq!(hidden(inside, "}"), Some("}\n".into()));
        assert_eq!(
            hidden(outside, "int list[] = {"),
            Some("int list[] = {\n".into())
        );
        for line in [
            "/* a */",
            "if (before) {",
            "before = 1;",
            "#define step(a) {",
            "#if A",
        ] {
            assert_eq!(hidden(inside, line), None, "{line}");
        }
        assert_eq!(hidden(outside, "int other(void);"), None);
        assert_eq!(hidden(outside, "int other(void) { return 0; }"), None);
    }
}
