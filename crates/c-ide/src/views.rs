//! More ways to look at a file: the names of the parameters in the calls, what can be folded, what can be selected step by
//! step, the files of the `#include`s, and the names that a simple coloring can't know.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use c_linker::{Kind, Place, View};
use c_parser::{DirectiveKind, Directives, Locals, Source, Token, TokenKind, UseKind};

use crate::Code;
use crate::known::Known;
use c_linker::arguments::{arguments, parameter_name};
use c_linker::types::Spot;

/// The name of a parameter, before its argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParameterName {
    /// The offset of the argument.
    pub start: usize,
    pub name: String,
}

/// The names of the parameters in the calls of a part of a file. An argument that says the same thing has none.
pub fn parameter_names(
    code: &Code,
    path: &str,
    text: &[u8],
    part: Range<usize>,
) -> Vec<ParameterName> {
    let Some(file) = code.project.find_file(path) else {
        return Vec::new();
    };
    // The offsets are those of the project.
    if !code.project.has_text(file, text) {
        return Vec::new();
    }
    let project = code.project;
    let known = Known::new(*code);
    let view = View::new(project, file);
    let mut names: HashMap<Place, Vec<Option<String>>> = HashMap::new();
    let mut found = Vec::new();
    let calls = view.file().uses().iter();
    let calls = calls.filter(|used| used.kind == UseKind::Call && part.contains(&used.start()));
    for used in calls.filter(|used| !used.is_local() && !used.is_in_macro()) {
        let Some(links) = view.links(used) else {
            continue;
        };
        // The one that is called, or else the prototype that the file sees.
        let mut places = links
            .list
            .iter()
            .map(|link| link.place)
            .chain(links.declared.iter().copied());
        let Some(place) = places.find(|&place| project.declared(place).kind == Kind::Function)
        else {
            continue;
        };
        for (number, argument) in arguments(text, used.word().end).into_iter().enumerate() {
            let names = names.entry(place).or_default();
            while names.len() <= number {
                let name = name_of_parameter(&known, place, names.len());
                names.push(name);
            }
            let Some(name) = &names[number] else {
                continue;
            };
            if !says(&text[argument.clone()], name) && !has_comment_before(text, argument.start) {
                found.push(ParameterName {
                    start: argument.start,
                    name: name.clone(),
                });
            }
        }
    }
    found.sort_by_key(|one| one.start);
    found.dedup_by_key(|one| one.start);
    found
}

fn name_of_parameter(known: &Known, place: Place, number: usize) -> Option<String> {
    let declared = known.code.project.declared(place);
    let text = known.text(Spot::own(place.file))?;
    let signature = text.get(declared.word().end..declared.range().end)?;
    // `int f(size_t);`: the last word is a type.
    let name = parameter_name(signature, number)?;
    let parts = arguments(signature, 0);
    let part = &signature[parts.get(number)?.clone()];
    let is_alone = part.trim_ascii() == name.as_bytes();
    let name = name.trim_start_matches('_').to_owned();
    (!is_alone && !name.is_empty() && !c_parser::is_keyword(&name)).then_some(name)
}

/// Whether an argument already says the name of its parameter: `size`, `a->size`, `&size`, `SIZE`.
fn says(argument: &[u8], name: &str) -> bool {
    let argument = String::from_utf8_lossy(argument);
    let is_letter = |one: char| one.is_alphanumeric() || one == '_';
    let last = argument
        .trim_end()
        .rsplit(|one: char| !is_letter(one))
        .next()
        .unwrap_or_default();
    let kept = |text: &str| text.replace('_', "").to_lowercase();
    let (last, name) = (kept(last), kept(name));
    !last.is_empty() && (last == name || last.ends_with(&name) && name.len() > 2)
}

/// `f(/* size */ 1)`
fn has_comment_before(text: &[u8], start: usize) -> bool {
    text[..start].trim_ascii_end().ends_with(b"*/")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoldKind {
    Code,
    Comment,
    Includes,
}

/// Some lines that can be folded, from their first offset to their last one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fold {
    pub range: Range<usize>,
    pub kind: FoldKind,
}

/// The tokens of a file, with what goes together.
struct Parts<'t> {
    text: &'t [u8],
    tokens: Vec<Token>,
    directives: Directives,
    /// Both offsets of each pair of brackets: the first one, and after the last one.
    brackets: Vec<Range<usize>>,
}

impl<'t> Parts<'t> {
    fn read(path: &str, text: &'t [u8]) -> Self {
        let source = Source::of_file(path, text);
        let tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let mut open: Vec<(u8, usize)> = Vec::new();
        let mut brackets = Vec::new();
        for token in tokens
            .iter()
            .filter(|token| token.kind == TokenKind::Symbol)
        {
            let one = text[token.start()];
            match one {
                _ if token.end() - token.start() != 1 => {}
                b'(' | b'[' | b'{' => open.push((one, token.start())),
                b')' | b']' | b'}' => {
                    let other = match one {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    // Another side of an `#if` can have opened it.
                    if let Some(&(last, start)) = open.last()
                        && last == other
                    {
                        open.pop();
                        brackets.push(start..token.end());
                    }
                }
                _ => {}
            }
        }
        Self {
            text,
            tokens,
            directives,
            brackets,
        }
    }

    fn line(&self, offset: usize) -> usize {
        self.text[..offset]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1)
    }

    /// The sides of the `#if`s: the lines between two directives.
    fn sides(&self) -> Vec<Range<usize>> {
        let mut open: Vec<usize> = Vec::new();
        let mut found = Vec::new();
        for directive in &self.directives.list {
            match directive.kind {
                DirectiveKind::Branch(id) => {
                    if !self.directives.branch(id).is_first
                        && let Some(start) = open.pop()
                    {
                        found.push(start..self.line(directive.start));
                    }
                    open.push(directive.end);
                }
                DirectiveKind::Endif => {
                    let start = open.pop();
                    found.extend(start.map(|start| start..self.line(directive.start)));
                }
                _ => {}
            }
        }
        found
    }
}

/// What can be folded in a file, in order. It only needs the text.
pub fn folds(path: &str, text: &[u8]) -> Vec<Fold> {
    let parts = Parts::read(path, text);
    let is_long = |range: &Range<usize>| text[range.clone()].contains(&b'\n');
    let code = parts
        .brackets
        .iter()
        .filter(|range| text[range.start] == b'{')
        .cloned();
    let sides = parts
        .sides()
        .into_iter()
        .map(|side| side.start..side.end.saturating_sub(1).max(side.start));
    let mut found: Vec<Fold> = code
        .chain(sides)
        .filter(is_long)
        .map(|range| Fold {
            range,
            kind: FoldKind::Code,
        })
        .collect();
    // The comments of several lines, and the ones that follow each other.
    let mut last: Option<Range<usize>> = None;
    let mut add = |range: Option<Range<usize>>, kind: FoldKind| {
        found.extend(range.filter(is_long).map(|range| Fold { range, kind }));
    };
    for token in parts
        .tokens
        .iter()
        .filter(|token| token.kind != TokenKind::Space)
    {
        let range = token.start()..token.end();
        match token.kind {
            TokenKind::BlockComment => add(Some(range), FoldKind::Comment),
            TokenKind::LineComment => match &mut last {
                Some(last)
                    if text[last.end..range.start]
                        .iter()
                        .filter(|byte| **byte == b'\n')
                        .count()
                        == 1 =>
                {
                    last.end = range.end;
                }
                _ => {
                    let is_alone = text[parts.line(range.start)..range.start]
                        .iter()
                        .all(u8::is_ascii_whitespace);
                    add(last.take(), FoldKind::Comment);
                    last = is_alone.then_some(range);
                }
            },
            TokenKind::Newline => {}
            _ => add(last.take(), FoldKind::Comment),
        }
    }
    add(last.take(), FoldKind::Comment);
    // The `#include`s without anything else between them.
    let mut group: Option<Range<usize>> = None;
    for directive in &parts.directives.list {
        let is_include = matches!(directive.kind, DirectiveKind::Include(_));
        let between = group
            .as_ref()
            .map(|group| &text[group.end..directive.start]);
        let is_next = between.is_some_and(|between| between.iter().all(u8::is_ascii_whitespace));
        match &mut group {
            Some(group) if is_include && is_next => group.end = directive.end,
            _ => {
                add(group.take(), FoldKind::Includes);
                group = is_include.then_some(directive.start..directive.end);
            }
        }
    }
    add(group.take(), FoldKind::Includes);
    found.sort_by_key(|one| (one.range.start, std::cmp::Reverse(one.range.end)));
    found
}

/// What is around an offset, from the smallest: the word, what is between two commas, the inside of the brackets, the
/// statement, the block, the side of an `#if`, and the file. Each one contains the one before.
pub fn around(path: &str, text: &[u8], offset: usize) -> Vec<Range<usize>> {
    let parts = Parts::read(path, text);
    let significant = |token: &&Token| token.kind.is_significant();
    let mut found: Vec<Range<usize>> = Vec::new();
    let is_there = |range: &Range<usize>| range.start <= offset && offset <= range.end;
    let token = parts.tokens.iter().find(|token| {
        let is_word = !matches!(
            token.kind,
            TokenKind::Space | TokenKind::Newline | TokenKind::Symbol
        );
        is_word && is_there(&(token.start()..token.end()))
    });
    if let Some(token) = token {
        let range = token.start()..token.end();
        if token.kind == TokenKind::String && range.len() > 1 {
            found.push(range.start + 1..range.end - 1);
        }
        found.push(range);
    }
    let mut brackets: Vec<&Range<usize>> = parts
        .brackets
        .iter()
        .filter(|range| range.start < offset && offset < range.end)
        .collect();
    brackets.sort_by_key(|range| range.len());
    let ends: HashMap<usize, usize> = parts
        .brackets
        .iter()
        .map(|range| (range.start, range.end))
        .collect();
    let whole = brackets.iter().map(|range| Some(*range)).chain([None]);
    for bracket in whole {
        let inside = bracket.map_or(0..text.len(), |range| range.start + 1..range.end - 1);
        let is_block = bracket.is_none_or(|range| text[range.start] == b'{');
        // The pieces at this level: what is in another pair of brackets is one of them.
        let mut skip = inside.start;
        let mut start = None;
        let mut last_end = inside.start;
        let mut part = None;
        let first = parts
            .tokens
            .partition_point(|token| token.start() < inside.start);
        let last = parts
            .tokens
            .partition_point(|token| token.start() < inside.end);
        for token in parts.tokens[first..last].iter().filter(significant) {
            if token.start() < skip {
                continue;
            }
            let all = &parts.directives.list;
            let after = all.partition_point(|one| one.start <= token.start());
            let directive = after.checked_sub(1).map(|at| &all[at]);
            if let Some(directive) = directive.filter(|one| token.start() < one.end) {
                skip = directive.end;
                if bracket.is_none() || is_block {
                    start = None;
                }
                continue;
            }
            let own = ends.get(&token.start()).copied();
            let end = own.unwrap_or(token.end());
            skip = end;
            let first = *start.get_or_insert(token.start());
            let one = text[token.start()];
            let is_end = match is_block {
                true => one == b';' || one == b'}' || own.is_some() && one == b'{',
                false => one == b',',
            };
            if one == b',' && !is_block {
                if (first..=last_end).contains(&offset) && last_end > first {
                    part = Some(first..last_end);
                }
                start = None;
                last_end = end;
                continue;
            }
            last_end = end;
            if is_end {
                // `} a;`, `} while (b);`
                if first <= offset && offset <= end {
                    part = Some(first..end);
                }
                start = None;
            }
        }
        if let Some(first) = start
            && (first..=last_end).contains(&offset)
        {
            part = Some(first..last_end);
        }
        found.extend(part);
        let trimmed = |range: Range<usize>| {
            let inside = &text[range.clone()];
            let before = inside.len() - inside.trim_ascii_start().len();
            range.start + before..range.start + before + inside.trim_ascii().len()
        };
        match bracket {
            Some(range) => {
                found.push(trimmed(inside));
                found.push((*range).clone());
            }
            None => found.push(0..text.len()),
        }
    }
    found.extend(parts.sides().into_iter().filter(is_there));
    // Each one contains the one before: a side of an `#if` can cut a block.
    found.retain(|range| is_there(range));
    found.sort_by_key(|range| (range.len(), range.start));
    let mut kept: Vec<Range<usize>> = Vec::new();
    for range in found {
        let is_around = kept
            .last()
            .is_none_or(|last| range.start <= last.start && last.end <= range.end);
        if is_around && kept.last() != Some(&range) && !range.is_empty() {
            kept.push(range);
        }
    }
    kept
}

/// The path of an `#include`, and the file that it opens. Only when there is one.
pub fn includes(code: &Code, path: &str, text: &[u8]) -> Vec<(Range<usize>, String)> {
    let Some(file) = code
        .project
        .find_file(path)
        .filter(|&file| code.project.has_text(file, text))
    else {
        return Vec::new();
    };
    let view = View::new(code.project, file);
    let includes = view.file().includes().iter();
    let found = includes.filter_map(|include| {
        let line = &text[include.start..];
        let line = &line[..line
            .iter()
            .position(|byte| *byte == b'\n')
            .unwrap_or(line.len())];
        let at = line
            .windows(include.path.len().max(1))
            .position(|part| part == include.path.as_bytes())?;
        let start = include.start + at;
        let target = match &view.include_at(include.start)?.1[..] {
            [(file, _)] => code.project.file(*file).path().to_owned(),
            [] => code.system?.header(&include.path)?.to_owned(),
            _ => return None,
        };
        Some((start..start + include.path.len(), target))
    });
    found.collect()
}

/// What a name is, when its form doesn't say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NameKind {
    Macro,
    EnumValue,
    Type,
    Parameter,
}

/// The names of a file whose kind is known only by reading the other files, in order.
pub fn kinds(code: &Code, path: &str, text: &[u8]) -> Vec<(Range<usize>, NameKind)> {
    let project = code.project;
    let Some(file) = project
        .find_file(path)
        .filter(|&file| project.has_text(file, text))
    else {
        return Vec::new();
    };
    let view = View::new(project, file);
    let mut found = Vec::new();
    for used in view.file().uses() {
        let kind = match used.kind {
            _ if used.is_local() => continue,
            UseKind::Value | UseKind::Call | UseKind::Macro | UseKind::Type => {
                let Some(links) = view.links(used) else {
                    continue;
                };
                let mut kinds = links
                    .list
                    .iter()
                    .map(|link| project.declared(link.place).kind);
                let Some(first) = kinds.next() else {
                    continue;
                };
                // A macro on one side, and a function on the other one.
                match first {
                    _ if kinds.any(|kind| kind != first) => continue,
                    Kind::Macro => NameKind::Macro,
                    Kind::EnumValue => NameKind::EnumValue,
                    Kind::Typedef => NameKind::Type,
                    _ => continue,
                }
            }
            _ => continue,
        };
        found.push((used.word(), kind));
    }
    let source = Source::of_file(path, text);
    let locals = Locals::read(&source, path, project.macros());
    let functions = project.places(file).map(|place| project.declared(place));
    let functions: Vec<_> = functions
        .filter(|one| one.kind == Kind::Function && one.is_defined())
        .collect();
    // Before its first brace, a local name is a parameter.
    let is_parameter = |at: usize| {
        functions.iter().any(|one| {
            let range = one.word().end..one.range().end;
            range.contains(&at) && !text[range.start..at].contains(&b'{')
        })
    };
    let mut known: HashMap<usize, bool> = HashMap::new();
    for one in &locals.names {
        let mut declared = one.declared.iter();
        if declared.all(|&at| *known.entry(at).or_insert_with(|| is_parameter(at))) {
            found.push((one.name.start()..one.name.end(), NameKind::Parameter));
        }
    }
    found.sort_by_key(|(range, kind)| (range.start, *kind));
    let mut seen = HashSet::new();
    found.retain(|(range, _)| seen.insert(range.start));
    found
}
