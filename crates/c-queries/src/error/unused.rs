//! The local variables and the labels that nothing uses.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use c_linker::{Kind, NameId, View};
use c_parser::{Condition, Directives, Locals, Source, Token, TokenKind, UseKind, is_header};

use super::{Diagnostic, DiagnosticKind, Fix, with_condition};
use crate::known::Known;
use c_linker::FileId;
use c_linker::arguments::parameter_number;
use c_linker::types::Spot;

/// The words and the signs of a file, without the comments. The directives have their own place.
struct Words<'s, 'a> {
    source: &'s Source<'a>,
    list: Vec<Token>,
    is_directive: Vec<bool>,
    /// The bracket around each place, before it.
    around: Vec<Option<usize>>,
    /// For each bracket, where it is closed.
    closed: HashMap<usize, usize>,
}

impl<'s, 'a> Words<'s, 'a> {
    fn new(source: &'s Source<'a>) -> Self {
        let all = source.tokens();
        let directives = Directives::read(source, &all);
        let list: Vec<Token> = all
            .into_iter()
            .filter(|token| token.kind.is_significant())
            .collect();
        let mut lines = directives.list.iter().peekable();
        let is_directive = list.iter().map(|token| {
            while lines.next_if(|line| line.end <= token.start()).is_some() {}
            lines.peek().is_some_and(|line| line.start <= token.start())
        });
        let mut words = Self {
            source,
            is_directive: is_directive.collect(),
            around: Vec::with_capacity(list.len()),
            closed: HashMap::new(),
            list,
        };
        let mut open = Vec::new();
        for at in 0..words.list.len() {
            let is_code = !words.is_directive[at];
            if is_code
                && words.is(at, &[")", "]", "}"])
                && let Some(open) = open.pop()
            {
                words.closed.insert(open, at);
            }
            words.around.push(open.last().copied());
            if is_code && words.is(at, &["(", "[", "{"]) {
                open.push(at);
            }
        }
        words
    }

    fn is(&self, at: usize, texts: &[&str]) -> bool {
        self.list.get(at).is_some_and(|token| {
            let text = self.source.text(token);
            texts.iter().any(|one| *one.as_bytes() == *text)
        })
    }

    /// The place after the statement that has this one: after its `;`.
    fn end_of(&self, at: usize) -> Option<usize> {
        let mut depth = 0;
        for at in at..self.list.len() {
            if self.is(at, &["(", "[", "{"]) {
                depth += 1;
            } else if self.is(at, &[")", "]", "}"]) {
                depth -= 1;
            } else if depth == 0 && self.is(at, &[";"]) {
                return Some(at + 1);
            }
            if depth < 0 {
                return None;
            }
        }
        None
    }

    fn start_of(&self, at: usize) -> usize {
        let mut depth = 0;
        for at in (0..at).rev() {
            if self.is(at, &[")", "]", "}"]) && !(depth == 0 && self.is(at, &["}"])) {
                depth += 1;
            } else if self.is(at, &["(", "["]) {
                depth -= 1;
            }
            let is_end = self.is(at, &[";", "{", "}", ":"]) || self.is_directive[at];
            if depth < 0 || depth == 0 && is_end {
                return at + 1;
            }
        }
        0
    }
}

/// The local variables and the labels that no side of the `#if`s uses. A parameter is left out: a callback often has some that
/// it doesn't need.
pub fn unused_locals(known: &Known, file: FileId, text: &[u8]) -> Vec<Diagnostic> {
    let project = known.code.project;
    let path = project.file(file).path();
    let view = View::new(project, file);
    // A part of another file, that can have macros for it: `cbs_av1_syntax_template.c`.
    if !is_header(path) && view.includers().next().is_some() {
        return Vec::new();
    }
    let source = Source::of_file(path, text);
    let locals = Locals::read(&source, path, project.macros());
    let is_declared = |at: usize, declared: &[usize]| declared.contains(&at);
    let is_used = locals
        .names
        .iter()
        .filter(|one| !is_declared(one.name.start(), &one.declared));
    let mut used: Vec<usize> = is_used
        .flat_map(|one| one.declared.iter().copied())
        .collect();
    used.sort();
    let unused = locals.names.iter().filter(|one| {
        let is_known = one.declared.iter().any(|at| used.binary_search(at).is_ok());
        one.declared == [one.name.start()] && !is_known
    });
    let unused: Vec<Token> = unused.map(|one| one.name).collect();
    if unused.is_empty() {
        return Vec::new();
    }
    let words = Words::new(&source);
    // Those of the macros, that several functions often use.
    let mut texts = HashMap::new();
    // `int a av_unused;`
    let is_macro = |name: &str| {
        let id = project.find_name(name);
        let mut places = id.map_or(&[][..], |id| project.declared_as(id)).iter();
        places.any(|&place| project.declared(place).kind == Kind::Macro)
    };
    let found = unused.into_iter().filter_map(|name| {
        let at = words
            .list
            .partition_point(|token| token.start() < name.start());
        if words.is_directive[at] {
            return None;
        }
        let word = name.start()..name.end();
        let shown = String::from_utf8_lossy(&text[word.clone()]).into_owned();
        // In a macro, in assembly, or in another block: something can use it without us knowing.
        let mut outer = words.around[at]?;
        if !words.is(outer, &["{"]) {
            return None;
        }
        let before = outer.checked_sub(1)?;
        while let Some(next) = words.around[outer] {
            // `__asm { ... }`
            let is_assembly = next > 0 && words.is(next - 1, &["asm", "__asm", "__asm__"]);
            outer = next;
            // Another language, in the arguments of a macro: `EM_ASM({ a = { audio: true }; })`.
            if is_assembly || !words.is(outer, &["{"]) {
                return None;
            }
        }
        let is_label =
            words.is(at + 1, &[":"]) && words.is(at.wrapping_sub(1), &[";", "{", "}", ":", ")"]);
        let close = words.closed.get(&outer).copied();
        let function = outer..close.unwrap_or(words.list.len());
        let is_same = |at: &usize| *source.text(&words.list[*at]) == *shown.as_bytes();
        let same = function.clone().filter(is_same).count();
        if same > 1
            || is_in_a_macro(
                known,
                file,
                (&words, function),
                (&shown, is_label),
                &mut texts,
            )
        {
            return None;
        }
        let when = project.condition_at(file, word.start);
        let mut diagnostic = Diagnostic {
            range: word,
            kind: DiagnosticKind::Unused,
            message: String::new(),
            is_always: *when == Condition::Always,
            other: None,
            fix: None,
        };
        if is_label {
            // `a::b` in C++, or a macro that has some `case`s.
            let is_other =
                words.is(at + 2, &[":"]) || !shown.contains(|one: char| one.is_ascii_lowercase());
            if is_other {
                return None;
            }
            diagnostic.message = with_condition(format!("nothing goes to `{shown}`"), when);
            let range = words.list[at].start()..words.list[at + 1].end();
            diagnostic.fix = Some(Fix {
                title: format!("remove the label `{shown}`"),
                edits: vec![(whole_line(text, range), String::new())],
            });
            return Some(diagnostic);
        }
        // `enum { A, B }`
        let mut head = (0..=before).rev().take(3);
        if head.any(|at| words.is(at, &["enum", "struct", "union"])) {
            return None;
        }
        let (start, end) = (words.start_of(at), words.end_of(at)?);
        let is_other = |at: usize| {
            let text = String::from_utf8_lossy(&source.text(&words.list[at])).to_lowercase();
            let marks = [
                "typedef",
                "unused",
                "cleanup",
                "guard",
                "attribute",
                "extern",
                "used",
            ];
            marks.iter().any(|mark| text.contains(mark))
        };
        // `struct a { ... };`, `int f(void);`, or what a macro declares: `DECLARE_BITMAP(map, 3);`
        let is_named = start < at && words.list[start].kind == TokenKind::Word;
        let is_tag = words.is(at - 1, &["struct", "union", "enum"]);
        if !is_named
            || is_tag
            || words.is(at + 1, &["("])
            || (start..end).any(|one| is_other(one) && (one != at || is_macro(&shown)))
        {
            return None;
        }
        diagnostic.message = with_condition(format!("nothing uses `{shown}`"), when);
        diagnostic.fix = without(&words, text, (start, at, end)).map(|edit| Fix {
            title: format!("remove `{shown}`"),
            edits: vec![(edit, String::new())],
        });
        Some(diagnostic)
    });
    found.collect()
}

/// Whether a macro that the function calls has the name in its own text: `goto fail`, or `dst[0] = 1`.
fn is_in_a_macro(
    known: &Known,
    file: FileId,
    (words, function): (&Words, Range<usize>),
    (name, is_label): (&str, bool),
    texts: &mut HashMap<FileId, Option<Arc<[u8]>>>,
) -> bool {
    const FEW: usize = 4;
    let project = known.code.project;
    // One that the function defines itself.
    let own = project.find_name(name);
    let mut uses = project.file(file).uses().iter();
    if uses.any(|used| Some(used.name()) == own && used.is_in_macro()) {
        return true;
    }
    let word_at =
        |at: usize| String::from_utf8_lossy(&words.source.text(&words.list[at])).into_owned();
    let mut left: Vec<String> = function
        .filter(|&at| words.list[at].kind == TokenKind::Word)
        .map(word_at)
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(word) = left.pop() {
        if !seen.insert(word.clone()) {
            continue;
        }
        let id = project.find_name(&word);
        let places = id.map_or(&[][..], |id| project.declared_as(id));
        // `TEST_ASSERT(a)`, from a library that isn't there. With a label, `VerifyOrExit(a)` too.
        let is_like_macro = word.len() > 1 && !word.contains(|one: char| one.is_ascii_lowercase());
        let system = known.code.system.map(|system| system.project);
        let in_system = system.is_some_and(|project| project.find_name(&word).is_some());
        if (is_label || is_like_macro)
            && places.is_empty()
            && !in_system
            && id.is_some_and(|id| is_called(known, file, id))
        {
            return true;
        }
        for &place in places {
            let declared = project.declared(place);
            // Without the build files, the right header isn't always known. In Linux, a hundred files can have this macro.
            let is_near = places.len() <= FEW || project.sees(file, place.file);
            if declared.kind != Kind::Macro || !is_near {
                continue;
            }
            let text = texts
                .entry(place.file)
                .or_insert_with(|| known.text(Spot::own(place.file)));
            let Some(text) = text else {
                continue;
            };
            let Some(body) = text.get(declared.word().end..declared.range().end) else {
                continue;
            };
            let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
            let inside = body
                .split(|byte| !is_letter(byte))
                .filter(|word| !word.is_empty());
            let inside: HashSet<&[u8]> = inside.collect();
            if inside.contains(name.as_bytes()) && parameter_number(body, name).is_none() {
                return true;
            }
            // `k_##type`
            let mut parts = body.windows(2).enumerate().filter(|(_, two)| *two == b"##");
            let is_pasted = parts.any(|(at, _)| {
                let word = |part: &mut dyn Iterator<Item = &u8>| -> Vec<u8> {
                    let part = part.skip_while(|byte| byte.is_ascii_whitespace());
                    part.take_while(|byte| is_letter(byte)).copied().collect()
                };
                let mut before = word(&mut body[..at].iter().rev());
                before.reverse();
                let after = word(&mut body[at + 2..].iter());
                before.len() > 1 && name.as_bytes().starts_with(&before)
                    || after.len() > 1 && name.as_bytes().ends_with(&after)
            });
            if is_pasted {
                return true;
            }
            let inside = inside.into_iter().filter(|word| !word[0].is_ascii_digit());
            left.extend(inside.map(|word| String::from_utf8_lossy(word).into_owned()));
        }
    }
    false
}

fn is_called(known: &Known, file: FileId, name: NameId) -> bool {
    let mut uses = known.code.project.file(file).uses().iter();
    uses.any(|used| used.name() == name && used.kind == UseKind::Call)
}

/// What to delete for a variable, when its value does nothing else.
fn without(
    words: &Words,
    text: &[u8],
    (start, at, end): (usize, usize, usize),
) -> Option<Range<usize>> {
    let mut depth = 0;
    let mut commas = Vec::new();
    for one in start..end - 1 {
        if words.is_directive[one] {
            return None;
        }
        if words.is(one, &["(", "[", "{"]) {
            depth += 1;
        } else if words.is(one, &[")", "]", "}"]) {
            depth -= 1;
        } else if depth == 0 && words.is(one, &[","]) {
            commas.push(one);
        }
    }
    let first = commas.iter().rev().find(|&&comma| comma < at).copied();
    let last = commas.iter().find(|&&comma| comma > at).copied();
    // `int a = next();` also calls a function.
    let own = first.map_or(at, |first| first + 1)..last.unwrap_or(end - 1);
    if (own.start..own.end)
        .any(|one| words.is(one, &["(", "++", "--", "*="]) || one > at + 1 && words.is(one, &["="]))
    {
        return None;
    }
    let offset = |at: usize| words.list[at].start();
    Some(match (first, last) {
        (None, None) => whole_line(text, offset(start)..words.list[end - 1].end()),
        (Some(first), _) => words.list[first - 1].end()..words.list[own.end - 1].end(),
        (None, Some(last)) => {
            let mut from = at;
            while from > start && words.is(from - 1, &["*"]) {
                from -= 1;
            }
            offset(from)..offset(last + 1)
        }
    })
}

/// With the spaces before and the end of the line, when nothing else is on it.
fn whole_line(text: &[u8], range: Range<usize>) -> Range<usize> {
    let is_space = |byte: &&u8| matches!(byte, b' ' | b'\t');
    let before = text[..range.start]
        .iter()
        .rev()
        .take_while(is_space)
        .count();
    let after = text[range.end..].iter().take_while(is_space).count();
    let (start, end) = (range.start - before, range.end + after);
    let is_alone = start == 0 || text[start - 1] == b'\n';
    match text.get(end) {
        Some(b'\n') if is_alone => start..end + 1,
        // `end: return 1;`
        _ => range.start..end,
    }
}
