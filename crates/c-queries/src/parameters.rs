//! The parameters of a function changed: its calls and its declarations have to follow, on all the `#if` sides.
//!
//! The user changes the first line of the function, as usual. What was there before is the text that the file had when it was
//! opened.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use c_linker::arguments::{arguments, parameter_name};
use c_linker::words::words;
use c_linker::{Kind, Place};
use c_parser::{CFile, Condition, DeclarationKind, Macros, Source, Token};

use crate::Code;
use crate::uses::{Search, uses};

/// A parameter, as it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Parameter {
    /// On one line, with one space between the words.
    text: String,
    name: Option<String>,
    /// The text without the name.
    kind: String,
}

/// What a new list of parameters or of arguments has at one place.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    /// What had this number before.
    Kept(usize),
    /// A new parameter, from its number among the new ones.
    Added(usize),
}

/// A parameter that is new.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedParameter {
    pub name: String,
    /// `bool wait`
    pub text: String,
    /// What the calls can give without any other idea: `false`, `NULL` or `0`.
    pub default: String,
}

/// How the parameters of a function changed since its file was opened.
pub struct ParameterChange<'p> {
    code: Code<'p>,
    search: Search<'p>,
    name: String,
    own: Place,
    old: Vec<Parameter>,
    new: Vec<Parameter>,
    pieces: Vec<Piece>,
    /// Those that are gone, and that the function still uses.
    still_used: Vec<String>,
}

/// What to change in a file, for a change of parameters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangedLists {
    pub path: String,
    pub sure: Vec<(Range<usize>, String)>,
    /// The calls that can be the ones of something else, or that were maybe already changed.
    pub unsure: Vec<(Range<usize>, String)>,
    /// All of them together: one can be inside another one.
    pub all: Vec<(Range<usize>, String)>,
    /// How many there are, before they are joined when one is inside another one.
    pub calls: usize,
    pub declarations: usize,
    pub unsure_calls: usize,
    /// What nothing can change alone, and why.
    pub left: Vec<(usize, &'static str)>,
}

/// The words of some code, with one space between them.
fn words_of(text: &[u8]) -> Vec<String> {
    let source = Source::new(text);
    let tokens = source.tokens();
    let tokens = tokens.iter().filter(|token| token.kind.is_significant());
    tokens
        .map(|token| String::from_utf8_lossy(&source.text(token)).into_owned())
        .collect()
}

/// `struct queue *queue`, and not `struct queue * queue`.
fn written(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The parameters of a function, from its text and the end of its name. `None` when they are not clear.
fn parameters(text: &[u8], start: usize) -> Option<Vec<Parameter>> {
    if !text.get(start..)?.trim_ascii_start().starts_with(b"(") {
        return None;
    }
    let found = arguments(text, start).into_iter().enumerate();
    let found = found.map(|(number, range)| {
        let part = &text[range];
        let name = parameter_name(&text[start..], number);
        let all = words_of(part);
        let is_type = |name: &String| c_parser::is_keyword(name) || all.len() < 2;
        let name = name.filter(|name| !is_type(name));
        let mut kind = all.clone();
        if let Some(at) = name
            .as_ref()
            .and_then(|name| all.iter().rposition(|one| one == name))
        {
            kind.remove(at);
        }
        Parameter {
            text: written(part),
            name,
            kind: kind.join(" "),
        }
    });
    let mut found: Vec<Parameter> = found.collect();
    if found.len() == 1 && found[0].text == "void" {
        found.clear();
    }
    Some(found)
}

/// What each new parameter was before.
fn match_all(old: &[Parameter], new: &[Parameter]) -> Vec<Piece> {
    let mut left: Vec<usize> = (0..old.len()).collect();
    let mut found: Vec<Option<usize>> = vec![None; new.len()];
    let mut take = |found: &mut Option<usize>, is_it: &dyn Fn(&Parameter) -> bool| {
        if found.is_none()
            && let Some(at) = left.iter().position(|&number| is_it(&old[number]))
        {
            *found = Some(left.remove(at));
        }
    };
    for (one, found) in new.iter().zip(&mut found) {
        take(found, &|old| {
            old.name.is_some() && old.name == one.name || old.text == one.text
        });
    }
    // It only has another name.
    for (one, found) in new.iter().zip(&mut found) {
        take(found, &|old| old.kind == one.kind);
    }
    let pieces = found.into_iter().enumerate();
    pieces
        .map(|(number, found)| found.map_or(Piece::Added(number), Piece::Kept))
        .collect()
}

/// A value for a parameter that nobody thought of yet.
fn default_of(one: &Parameter) -> String {
    let words: Vec<&str> = one.kind.split(' ').collect();
    let has = |all: &[&str]| words.iter().any(|word| all.contains(word));
    if has(&["*", "["]) {
        "NULL".into()
    } else if has(&["bool", "_Bool"]) {
        "false".into()
    } else if has(&["struct", "union"]) {
        format!("({}){{ 0 }}", one.kind)
    } else {
        "0".into()
    }
}

/// Where a text defines a function, and when.
fn defined(path: &str, text: &[u8], macros: &Macros, name: &str) -> Vec<(Range<usize>, Condition)> {
    let file = CFile::read_with(&Source::of_file(path, text), path, macros);
    let functions = file.declarations.list.iter();
    let functions = functions.filter(|one| one.kind == DeclarationKind::Function && one.defined);
    let found = functions.filter_map(|one| {
        let word = one.name.as_ref()?;
        let word = word.start()..word.end();
        (text.get(word.clone())? == name.as_bytes()).then(|| (word, one.condition.clone()))
    });
    found.collect()
}

/// How the parameters of the function whose first lines are at an offset changed. `old` is the text that the file had
/// before. `None` when the calls and the declarations don't have to change.
pub fn changed_parameters<'p>(
    code: &Code<'p>,
    path: &str,
    text: &[u8],
    offset: usize,
    old: &[u8],
) -> Option<ParameterChange<'p>> {
    let project = code.project;
    let file = project
        .find_file(path)
        .filter(|&file| project.has_text(file, text))?;
    let mut places = project.places(file);
    let own = places.find(|&place| {
        let one = project.declared(place);
        let body = text[one.word().end..].iter().position(|byte| *byte == b'{');
        let head = one.range().start..body.map_or(one.word().end, |body| one.word().end + body + 1);
        one.kind == Kind::Function && one.is_defined() && head.contains(&offset)
    })?;
    let one = project.declared(own);
    let name = project.name(one.name()).to_owned();
    if text.get(one.word()) != Some(name.as_bytes()) {
        return None;
    }
    let defined = |text: &[u8]| defined(path, text, project.macros(), &name);
    let before = defined(old);
    let end_before = match &before[..] {
        [(before, _)] => before.end,
        // The one of the same side.
        _ => {
            let now = defined(text).into_iter();
            let mut now = now.filter(|(word, _)| word.start == one.word().start);
            let (_, when) = now.next()?;
            before.iter().find(|(_, before)| *before == when)?.0.end
        }
    };
    let old_parameters = parameters(old, end_before)?;
    let new_parameters = parameters(text, one.word().end)?;
    let pieces = match_all(&old_parameters, &new_parameters);
    if old_parameters == new_parameters {
        return None;
    }
    let gone = old_parameters.iter().enumerate();
    let gone = gone.filter(|(number, _)| !pieces.contains(&Piece::Kept(*number)));
    let body = text
        .get(one.word().end..one.range().end)
        .unwrap_or_default();
    let still_used = gone.filter_map(|(_, gone)| gone.name.clone());
    let still_used = still_used.filter(|name| words(body, name.as_bytes()).next().is_some());
    let mut search = uses(code, path, text, one.word().start)?;
    search.join();
    Some(ParameterChange {
        code: *code,
        still_used: still_used.collect(),
        search,
        name,
        own,
        old: old_parameters,
        new: new_parameters,
        pieces,
    })
}

/// Something between parentheses that changes.
struct List {
    /// The offset of its name.
    at: usize,
    /// What is between the parentheses.
    inside: Range<usize>,
    parts: Vec<Range<usize>>,
    /// Without it, it is a call.
    is_declaration: bool,
    is_sure: bool,
}

impl ParameterChange<'_> {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The parameters that need a value in the calls.
    pub fn added(&self) -> Vec<AddedParameter> {
        let added = self.pieces.iter().filter_map(|piece| match piece {
            Piece::Added(number) => Some(&self.new[*number]),
            Piece::Kept(_) => None,
        });
        let added = added.map(|one| AddedParameter {
            name: one.name.clone().unwrap_or_else(|| one.text.clone()),
            text: one.text.clone(),
            default: default_of(one),
        });
        added.collect()
    }

    /// The parameters that are gone, and that the function still uses.
    pub fn still_used(&self) -> &[String] {
        &self.still_used
    }

    /// Whether the calls have to change, and not only the declarations.
    fn changes_calls(&self) -> bool {
        let same = (0..self.old.len()).map(Piece::Kept);
        !self.pieces.iter().cloned().eq(same)
    }

    pub fn count(&self) -> usize {
        self.search.count()
    }

    /// What to change in one of the files. `values` is for the parameters that are new, and `before` gives the text that a file
    /// had before the change. The errors are sentences for the user.
    pub fn in_file(
        &self,
        number: usize,
        values: &[String],
        before: &dyn Fn(&str) -> Option<Arc<[u8]>>,
    ) -> Result<ChangedLists, String> {
        let project = self.code.project;
        let (path, found) = self.search.in_file(number);
        let mut changed = ChangedLists {
            path: path.to_owned(),
            ..ChangedLists::default()
        };
        if found.list.is_empty() {
            return Ok(changed);
        }
        let text = (self.code.read)(path).ok_or_else(|| format!("{path} can't be read"))?;
        if project.find_file(path).is_none() {
            let places = found.list.iter();
            changed.left = places
                .map(|one| (one.word.start, "it is not in C"))
                .collect();
            return Ok(changed);
        }
        let own = project.declared(self.own).word().start;
        let is_own_file = project.file(self.own.file).path() == path;
        // With as many parameters as before, nothing in a call says whether it was already changed.
        let is_same_count = self.old.len() == self.new.len();
        let before = (is_same_count && self.changes_calls()).then(|| before(path));
        let before = before.flatten().map(|text| self.calls_in(&text));
        let mut lists: Vec<List> = Vec::new();
        for one in found.list {
            let at = one.word.start;
            if is_own_file && at == own {
                continue;
            }
            let Some((inside, parts)) = list_after(&text, one.word.end) else {
                let is_name = text.get(one.word.clone()) == Some(self.name.as_bytes());
                if is_name && !one.is_declaration {
                    changed
                        .left
                        .push((at, "it is given or stored, and not called"));
                }
                continue;
            };
            if one.is_declaration {
                lists.push(List {
                    at,
                    inside,
                    parts,
                    is_declaration: true,
                    is_sure: one.is_sure,
                });
                continue;
            }
            if !self.changes_calls() {
                continue;
            }
            let has_any = parts
                .iter()
                .any(|part| words(&text[part.clone()], b"__VA_ARGS__").next().is_some());
            if has_any {
                changed.left.push((at, "its arguments come from a macro"));
                continue;
            }
            let has_more = self.old.last().is_some_and(|last| last.text == "...");
            let least = self.old.len() - usize::from(has_more);
            let is_old = parts.len() == least || has_more && parts.len() > least;
            if !is_old {
                // It has the new parameters already.
                if parts.len() != self.new.len() {
                    changed
                        .left
                        .push((at, "it doesn't have the number of arguments of before"));
                }
                continue;
            }
            let own_text = words_of(&text[one.word.start..inside.end + 1]).join(" ");
            let was_there = before
                .as_ref()
                .is_none_or(|before| before.contains(&own_text));
            lists.push(List {
                at,
                inside,
                parts,
                is_declaration: false,
                is_sure: one.is_sure && (!is_same_count || was_there),
            });
        }
        lists.sort_by_key(|list| list.at);
        lists.dedup_by_key(|list| list.at);
        let writer = |wanted| Writer {
            change: self,
            text: &text,
            values,
            lists: &lists,
            wanted,
        };
        changed.sure = writer(Some(true)).edits();
        changed.unsure = writer(Some(false)).edits();
        changed.all = writer(None).edits();
        // A declaration can be the right one already.
        let every = writer(None);
        let differs = |list: &&List| *every.list(list).as_bytes() != text[list.inside.clone()];
        for list in lists.iter().filter(differs) {
            match (list.is_sure, list.is_declaration) {
                (false, _) => changed.unsure_calls += 1,
                (true, true) => changed.declarations += 1,
                (true, false) => changed.calls += 1,
            }
        }
        self.check(path, &text, &changed.sure, values)?;
        self.check(path, &text, &changed.all, values)?;
        Ok(changed)
    }

    /// The calls of a text, as `push ( queue , 1 )`.
    fn calls_in(&self, text: &[u8]) -> HashSet<String> {
        let found = words(text, self.name.as_bytes()).filter_map(|word| {
            let (inside, _) = list_after(text, word.end)?;
            Some(words_of(&text[word.start..inside.end + 1]).join(" "))
        });
        found.collect()
    }

    /// Reads the file before and after: it must declare and use the same things, besides what is in the values and in the arguments
    /// that are gone.
    fn check(
        &self,
        path: &str,
        text: &[u8],
        edits: &[(Range<usize>, String)],
        values: &[String],
    ) -> Result<(), String> {
        if edits.is_empty() {
            return Ok(());
        }
        let new = applied(text, edits);
        let macros = self.code.project.macros();
        let summary = |bytes: &[u8]| {
            let source = Source::of_file(path, bytes);
            let file = CFile::read_with(&source, path, macros);
            let name = |token: &Token| String::from_utf8_lossy(&source.text(token)).into_owned();
            let declared = file.declarations.list.iter();
            let declared = declared
                .filter_map(|one| Some((format!("{:?}", one.kind), name(one.name.as_ref()?))));
            let used = file.uses.list.iter();
            let used = used.map(|one| (format!("{:?}", one.kind), name(&one.name)));
            declared.chain(used).collect::<HashSet<_>>()
        };
        let (before, after) = (summary(text), summary(&new));
        // The words that come or go with the lists.
        let mut free: HashSet<String> = values
            .iter()
            .flat_map(|value| words_of(value.as_bytes()))
            .collect();
        free.extend(
            self.new
                .iter()
                .chain(&self.old)
                .flat_map(|one| words_of(one.text.as_bytes())),
        );
        for (range, _) in edits {
            free.extend(words_of(&text[range.clone()]));
        }
        let mut changes = before.symmetric_difference(&after);
        match changes.find(|(_, name)| !free.contains(name)) {
            Some((_, name)) => Err(format!(
                "`{name}` would not mean the same thing any more in {path}"
            )),
            None => Ok(()),
        }
    }
}

/// A text after some changes, that are in order.
fn applied(text: &[u8], edits: &[(Range<usize>, String)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut last = 0;
    for (range, new) in edits {
        out.extend_from_slice(&text[last..range.start]);
        out.extend_from_slice(new.as_bytes());
        last = range.end;
    }
    out.extend_from_slice(&text[last..]);
    out
}

/// What is between the parentheses after a name, and its parts. `None` when no parenthesis follows.
fn list_after(text: &[u8], end: usize) -> Option<(Range<usize>, Vec<Range<usize>>)> {
    /// A longer call isn't read.
    const LONGEST: usize = 4000;
    let part = text.get(end..text.len().min(end + LONGEST))?;
    let source = Source::new(part);
    let tokens = source.tokens();
    let mut tokens = tokens.iter().filter(|token| token.kind.is_significant());
    let open = tokens.next().filter(|token| *source.text(token) == *b"(")?;
    let mut depth = 1;
    for token in tokens {
        match &*source.text(token) {
            b"(" | b"[" | b"{" => depth += 1,
            b")" | b"]" | b"}" => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some((end + open.end()..end + token.start(), arguments(text, end)));
        }
    }
    None
}

/// Writes the new lists of a file.
struct Writer<'w, 'p> {
    change: &'w ParameterChange<'p>,
    text: &'w [u8],
    values: &'w [String],
    lists: &'w [List],
    /// Only the sure ones, only the others, or all of them.
    wanted: Option<bool>,
}

impl<'w> Writer<'w, '_> {
    fn wanted(&self) -> impl Iterator<Item = &'w List> {
        let wanted = self.wanted;
        self.lists
            .iter()
            .filter(move |list| wanted.is_none_or(|is_sure| list.is_sure == is_sure))
    }

    /// The smallest changes. A call can be inside another one: they are then only one change.
    fn edits(&self) -> Vec<(Range<usize>, String)> {
        let mut found = Vec::new();
        let mut last = 0;
        for list in self.wanted() {
            if list.inside.start < last {
                continue;
            }
            last = list.inside.end;
            let (old, new) = (&self.text[list.inside.clone()], self.list(list));
            let new_bytes = new.as_bytes();
            if old == new_bytes {
                continue;
            }
            let same = |one: &[u8], other: &[u8]| {
                one.iter()
                    .zip(other)
                    .take_while(|(one, other)| one == other)
                    .count()
            };
            let mut start = same(old, new_bytes);
            while !new.is_char_boundary(start) {
                start -= 1;
            }
            let ends = old[start..]
                .iter()
                .rev()
                .zip(new_bytes[start..].iter().rev());
            let mut end = ends.take_while(|(one, other)| one == other).count();
            while !new.is_char_boundary(new.len() - end) {
                end -= 1;
            }
            let range = list.inside.start + start..list.inside.end - end;
            found.push((range, new[start..new.len() - end].to_owned()));
        }
        found
    }

    /// A part of the text, with the calls that are in it.
    fn part(&self, range: Range<usize>) -> String {
        let mut out = Vec::new();
        let mut last = range.start;
        for list in self.wanted() {
            if list.at < last || list.inside.end >= range.end {
                continue;
            }
            out.extend_from_slice(&self.text[last..list.inside.start]);
            out.extend_from_slice(self.list(list).as_bytes());
            last = list.inside.end;
        }
        out.extend_from_slice(&self.text[last..range.end]);
        String::from_utf8_lossy(&out).into_owned()
    }

    /// What goes between the parentheses.
    fn list(&self, list: &List) -> String {
        let old = &self.text[list.inside.clone()];
        let whole = || String::from_utf8_lossy(old).into_owned();
        if list.is_declaration {
            return self.declaration(list).unwrap_or_else(whole);
        }
        let mut added = self.values.iter();
        let mut pieces: Vec<(Option<usize>, String)> = Vec::new();
        for piece in &self.change.pieces {
            match piece {
                // `...` can be several arguments, or none.
                Piece::Kept(number) if self.change.old[*number].text == "..." => {
                    let rest = (*number..list.parts.len())
                        .map(|at| (Some(at), self.part(list.parts[at].clone())));
                    pieces.extend(rest);
                }
                Piece::Kept(number) => {
                    pieces.push((Some(*number), self.part(list.parts[*number].clone())))
                }
                Piece::Added(number) => {
                    let value = added.next().cloned();
                    if self.change.new[*number].text != "..." {
                        pieces.push((None, value.unwrap_or_else(|| "0".into())));
                    }
                }
            }
        }
        self.join(list, &pieces)
    }

    /// The new parameters of a declaration, or of the definition of another side. `None` when they are already right, or when
    /// they are not the ones of before.
    fn declaration(&self, list: &List) -> Option<String> {
        let change = self.change;
        let own = parameters(self.text, list.inside.start - 1)?;
        if own.len() != change.old.len() || own == change.new {
            return None;
        }
        let has_names = own.is_empty() || own.iter().any(|one| one.name.is_some());
        let without_name = |one: &Parameter| {
            if has_names {
                one.text.clone()
            } else {
                one.kind.clone()
            }
        };
        let pieces = change
            .pieces
            .iter()
            .enumerate()
            .map(|(at, piece)| match piece {
                Piece::Added(number) => (None, without_name(&change.new[*number])),
                Piece::Kept(number) => {
                    let (before, after) = (&change.old[*number], &change.new[at]);
                    let mine = &own[*number];
                    let is_same = before.kind == after.kind;
                    let was_mine = mine.kind == before.kind;
                    match (is_same, was_mine) {
                        // Only its name is another one, and this declaration can have its own.
                        (true, _) if mine.name != before.name || before.name == after.name => {
                            (Some(*number), self.part(list.parts[*number].clone()))
                        }
                        (_, true) => (None, without_name(after)),
                        _ => (Some(*number), self.part(list.parts[*number].clone())),
                    }
                }
            });
        let pieces: Vec<_> = pieces.collect();
        if pieces.is_empty() {
            return Some("void".into());
        }
        Some(self.join(list, &pieces))
    }

    /// The pieces with the commas and the spaces of before, where two of them still follow each other.
    fn join(&self, list: &List, pieces: &[(Option<usize>, String)]) -> String {
        let text = |range: Range<usize>| String::from_utf8_lossy(&self.text[range]).into_owned();
        let (Some(first), Some(last)) = (list.parts.first(), list.parts.last()) else {
            return pieces
                .iter()
                .map(|(_, text)| &**text)
                .collect::<Vec<_>>()
                .join(", ");
        };
        // `(void)`
        if self.text[first.clone()] == *b"void" && list.parts.len() == 1 && list.is_declaration {
            return pieces
                .iter()
                .map(|(_, text)| &**text)
                .collect::<Vec<_>>()
                .join(", ");
        }
        if pieces.is_empty() {
            return String::new();
        }
        let mut out = text(list.inside.start..first.start);
        for (at, (number, piece)) in pieces.iter().enumerate() {
            if let Some(before) = at.checked_sub(1).map(|before| pieces[before].0) {
                let is_next = number
                    .zip(before)
                    .filter(|(number, before)| *number == before + 1);
                out += &match is_next {
                    Some((number, before)) => {
                        text(list.parts[before].end..list.parts[number].start)
                    }
                    None => ", ".into(),
                };
            }
            out += piece;
        }
        out + &text(last.end..list.inside.end)
    }
}
