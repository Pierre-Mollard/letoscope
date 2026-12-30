//! What an editor can write in grey between the words: the names of the parameters and of the fields, before their values.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use c_linker::arguments::{arguments, parameter_name};
use c_linker::types::{FieldPlace, FileTypes, Follower, Spot};
use c_linker::{FileId, Kind, Place, View};
use c_parser::{Directives, Locals, Source, Token, TokenKind, UseKind};

use crate::Code;
use crate::definition::definition;
use crate::known::Known;
use crate::text::Text;

/// The name of a parameter before its argument, or the one of a field before its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParameterName {
    /// The offset of the argument, or of the value.
    pub start: usize,
    pub name: String,
}

/// The type of each variable of a part that is declared with `auto`, and the offset after its name.
pub fn types_of_auto(
    code: &Code,
    path: &str,
    text: &[u8],
    part: Range<usize>,
) -> Vec<(usize, String)> {
    let file = code.project.find_file(path);
    let Some(file) = file.filter(|&file| code.project.has_text(file, text)) else {
        return Vec::new();
    };
    let mut found = crate::ways::guessed(&Known::new(*code), file, text);
    found.retain(|(end, _)| part.contains(end));
    found
}

/// The names of the parameters in the calls of a part of a file, and those of the fields in the lists of values:
/// `struct point p = { 1, 2 }`. A value that says the same thing has none.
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
    let mut hints = Hints {
        known: Known::new(*code),
        path,
        file,
        text,
        part,
        names: HashMap::new(),
        found: Vec::new(),
    };
    hints.of_calls();
    hints.of_local_calls();
    hints.of_fields();
    let mut found = hints.found;
    found.sort_by_key(|one| one.start);
    found.dedup_by_key(|one| one.start);
    found
}

/// What is called: a file, and the offset after its name there.
type Called = (Spot, usize);

struct Hints<'p, 't> {
    known: Known<'p>,
    path: &'t str,
    file: FileId,
    text: &'t [u8],
    part: Range<usize>,
    /// The names of the parameters that are already known.
    names: HashMap<Called, Vec<Option<String>>>,
    found: Vec<ParameterName>,
}

impl Hints<'_, '_> {
    fn of_calls(&mut self) {
        let project = self.known.code.project;
        let view = View::new(project, self.file);
        let calls = view.file().uses().iter().filter(|used| {
            let is_there = self.part.contains(&used.start());
            used.kind == UseKind::Call && is_there && !used.is_in_macro() && !used.is_local()
        });
        let calls: Vec<_> = calls.collect();
        for used in calls {
            let end = used.word().end;
            let Some(links) = view.links(used) else {
                continue;
            };
            // The one that is called, or else the prototype that the file sees.
            let places = links.list.iter().map(|link| link.place);
            let places: Vec<Place> = places.chain(links.declared.iter().copied()).collect();
            let of_kind = |kind: Kind| {
                let mut places = places.iter();
                places.find(|&&place| project.declared(place).kind == kind)
            };
            if let Some(&place) = of_kind(Kind::Function).or_else(|| of_kind(Kind::Variable)) {
                let called = project.declared(place).word().end;
                self.call((Spot::own(place.file), called), end);
            }
        }
    }

    /// `void (*run)(int depth)`, then `run(1)`.
    fn of_local_calls(&mut self) {
        let source = Source::of_file(self.path, self.text);
        let locals = Locals::read(&source, self.path, self.known.code.project.macros());
        let is_in_macro = |start: usize| {
            let line = self.text[..start].rsplit(|byte| *byte == b'\n').next();
            line.is_some_and(|line| line.trim_ascii_start().starts_with(b"#"))
        };
        let names = locals
            .names
            .iter()
            .filter(|one| self.part.contains(&one.name.start()));
        let calls = names.filter_map(|one| {
            let word = one.name.start()..one.name.end();
            let rest = after_indexes(&self.text[word.end..])?;
            let start = *one.declared.first()?;
            let name = &self.text[word.clone()];
            // A macro can also declare it.
            let is_written = self.text[start..].starts_with(name) && !is_in_macro(start);
            let is_call = rest.starts_with(b"(") && start != word.start && is_written;
            let end = self.text.len() - rest.len();
            is_call.then_some((start + name.len(), end))
        });
        let calls: Vec<_> = calls.collect();
        for (called, end) in calls {
            self.call((Spot::own(self.file), called), end);
        }
    }

    /// Adds the names for a call. `end` is after the name that is called.
    fn call(&mut self, called: Called, end: usize) {
        for (number, argument) in arguments(self.text, end).into_iter().enumerate() {
            let known = self.names.entry(called).or_default();
            while known.len() <= number {
                known.push(name_of_parameter(&self.known, called, known.len()));
            }
            if let Some(name) = known[number].clone() {
                self.add(argument, name);
            }
        }
    }

    fn add(&mut self, value: Range<usize>, name: String) {
        if !says(&self.text[value.clone()], &name) && !has_comment_before(self.text, value.start) {
            self.found.push(ParameterName {
                start: value.start,
                name,
            });
        }
    }

    /// The calls of a field, `ops->run(1)`, and the lists of values.
    fn of_fields(&mut self) {
        let project = self.known.code.project;
        let source = Source::of_file(self.path, self.text);
        let values = values_in_lists(&source, &self.part);
        // The parser only keeps the names that are alone in a list, so each value becomes one.
        let mut text = self.text.to_vec();
        for value in &values {
            for byte in &mut text[value.clone()] {
                *byte = if *byte == b'\n' { b'\n' } else { b' ' };
            }
            text[value.start] = b'q';
        }
        let part = self.part.clone();
        let is_near = |range: &Range<usize>| range.start < part.end && part.start < range.end;
        let types = FileTypes::read_some(project, self.file, &text, |block| is_near(&block.range));
        let types = Arc::new(types);
        let own = Spot::own(self.file);
        let mut found: Vec<(Range<usize>, String)> = Vec::new();
        let mut called: Vec<(Called, usize)> = Vec::new();
        {
            let follower = Follower::new(&self.known, Some((own, types.clone())));
            for used in &types.types.fields {
                let word = used.name.start()..used.name.end();
                if !part.contains(&word.start) {
                    continue;
                }
                // `ops->run[1](2)`
                let rest = after_indexes(&self.text[word.end..]);
                let Some(end) = rest.filter(|rest| rest.starts_with(b"(")) else {
                    continue;
                };
                let end = self.text.len() - end.len();
                let name = String::from_utf8_lossy(&self.text[word.clone()]).into_owned();
                if let Some((place, _)) = follower.fields(own, &name, &used.of).first() {
                    called.push(((place.file, place.at + name.len()), end));
                }
            }
            for placed in &types.types.placed {
                let start = placed.name.start();
                let Some(value) = values.iter().find(|value| value.start == start) else {
                    continue;
                };
                if let Some((place, _)) = follower.field_of(own, placed).first()
                    && self.is_sure(place)
                    && let Some(name) = self.known.word_at(place)
                {
                    found.push((value.clone(), name));
                }
            }
        }
        for (called, end) in called {
            self.call(called, end);
        }
        for (value, name) in found {
            self.add(value, name);
        }
    }

    /// Whether the number of a field is always the same: an `#if` or a structure without a name can be before it.
    fn is_sure(&self, place: &FieldPlace) -> bool {
        let Some(types) = self.known.file(place.file) else {
            return false;
        };
        let mut all = types.types.structures.iter();
        let own = all.find(|one| one.fields.iter().any(|field| field.at == place.at));
        let project = self.known.project_of(place.file);
        let when = |at: usize| project.condition_at(place.file.file, at);
        own.is_some_and(|one| {
            let mut until = one.fields.iter().take_while(|field| field.at != place.at);
            until.all(|field| field.name.is_some() && when(field.at) == when(place.at))
        })
    }
}

/// Each value of the lists of a part of the file, `1` and `f(2)` in `{ 1, { f(2) } }`, without those that say their field.
fn values_in_lists(source: &Source, part: &Range<usize>) -> Vec<Range<usize>> {
    let all = source.tokens();
    let directives = Directives::read(source, &all);
    let mut lines = directives.list.iter().peekable();
    let tokens = all.iter().filter(|token| token.kind.is_significant());
    let tokens: Vec<&Token> = tokens
        .filter(|token| {
            while lines.next_if(|line| line.end <= token.start()).is_some() {}
            lines.peek().is_none_or(|line| token.start() < line.start)
        })
        .collect();
    let is = |at: usize, text: &str| *source.text(tokens[at]) == *text.as_bytes();
    // Each bracket that is open, whether it is a list, and where its value starts.
    let mut open: Vec<(bool, usize)> = Vec::new();
    let mut last_round = 0;
    let mut found = Vec::new();
    let mut add = |first: usize, end: usize| {
        if first < end && !["{", ".", "["].iter().any(|start| is(first, start)) {
            let value = tokens[first].start()..tokens[end - 1].end();
            if part.contains(&value.start) {
                found.push(value);
            }
        }
    };
    for at in 0..tokens.len() {
        if tokens[at].kind != TokenKind::Symbol {
            continue;
        }
        if is(at, "{") {
            let is_inside = open
                .last()
                .is_some_and(|(is_list, first)| *is_list && *first == at);
            let is_after = |text: &str| at > 0 && is(at - 1, text);
            // `(struct point){ 1, 2 }`, and not the body of a function.
            let is_cast = is_after(")") && last_round > 0 && {
                let before = tokens[last_round - 1];
                before.kind != TokenKind::Word || is(last_round - 1, "return")
            };
            open.push((is_inside || is_after("=") || is_cast, at + 1));
        } else if is(at, "(") || is(at, "[") {
            open.push((false, at));
        } else if is(at, ")") || is(at, "]") || is(at, "}") {
            let Some((is_list, first)) = open.pop() else {
                return Vec::new();
            };
            if is(at, ")") {
                last_round = first;
            }
            // `{ 0 }` only says that all of it is empty.
            let is_empty = at == first + 1 && at >= 2 && is(first, "0") && is(first - 1, "{");
            if is_list && !is_empty {
                add(first, at);
            }
        } else if is(at, ",")
            && let Some((true, first)) = open.last_mut()
        {
            add(*first, at);
            *first = at + 1;
        }
    }
    found
}

/// From the declaration of what is called: a function, or something that points to one.
fn name_of_parameter(known: &Known, called: Called, number: usize) -> Option<String> {
    let (file, end) = called;
    let text = known.text(file)?;
    if let Some(signature) = signature_after(&text, end) {
        return parameter_in(signature, number);
    }
    // `run_fn run;`
    let path = known.path(file);
    let mut words = Text::new(path, &text)
        .words_of_type(end.checked_sub(1)?)
        .into_iter();
    words.find_map(|word| {
        let found = definition(&known.code, path, &text, word)?;
        found.places.iter().find_map(|place| {
            let text = (known.code.read)(&place.path)?;
            parameter_in(signature_after(&text, place.word.end)?, number)
        })
    })
}

/// `(int depth)...` after the name of `void run(int depth)`, of `void (*run)(int depth)` or of `void (*run[2])(int depth)`.
fn signature_after(text: &[u8], end: usize) -> Option<&[u8]> {
    let rest = after_indexes(text.get(end..)?)?;
    let rest = rest.strip_prefix(b")").unwrap_or(rest).trim_ascii_start();
    rest.starts_with(b"(").then_some(rest)
}

/// What comes after `[1][2]`.
fn after_indexes(text: &[u8]) -> Option<&[u8]> {
    let mut rest = text.trim_ascii_start();
    while let Some(after) = rest.strip_prefix(b"[") {
        let close = after.iter().position(|byte| *byte == b']')?;
        rest = after[close + 1..].trim_ascii_start();
    }
    Some(rest)
}

fn parameter_in(signature: &[u8], number: usize) -> Option<String> {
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
