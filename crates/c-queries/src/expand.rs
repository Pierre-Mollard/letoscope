//! What a macro becomes, as the preprocessor writes it.
//!
//! The parser also replaces macros, but it keeps what is easier to read as it is written. Here, the user wants to see all of
//! it. When a macro that is inside has several definitions, nothing says which one it is: it stays as it is.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use c_linker::{FileId, Kind, View};
use c_parser::{Source, TokenKind, UseKind};

use c_linker::words::word_around;

use crate::Code;
use crate::definition::{Sure, definition};
use crate::format::{Style, apply, format};
use crate::known::Known;
use crate::measure::{Kept, Target};
use c_linker::types::Spot;

/// A longer result is not shown.
const MOST: usize = 3000;
const DEEPEST: usize = 60;

/// The arguments of a call are not longer.
const LONGEST: usize = 20_000;

/// A macro, from its `#define`.
struct Definition {
    /// `None` without parentheses.
    parameters: Option<Vec<String>>,
    /// The last parameter takes all the arguments that are left.
    has_rest: bool,
    body: Vec<Piece>,
}

#[derive(Clone, Debug)]
pub(crate) struct Piece {
    pub text: String,
    pub kind: TokenKind,
    /// Its offset in the text, when it doesn't come from a macro.
    pub at: Option<usize>,
    /// When it does, the offset of the name of this macro.
    pub from: Option<usize>,
    has_space: bool,
    /// The macros that it comes from: they are not replaced again.
    hidden: Option<Rc<Hidden>>,
}

#[derive(Debug)]
struct Hidden {
    name: String,
    next: Option<Rc<Hidden>>,
}

/// Replaces macros, from what a file sees.
pub(crate) struct Expander<'k, 'p> {
    known: &'k Known<'p>,
    file: Spot,
    view: View<'p>,
    /// The macros that were already looked for.
    found: Kept<(String, usize), Option<Rc<Definition>>>,
    /// To choose between several definitions.
    target: Option<Target>,
    /// Where the code is, for the macros that the file removes later.
    place: Cell<usize>,
}

/// Whether a file sees another one. A header can also need what most of the files that include it have before.
pub(crate) fn is_given(view: &View, other: FileId) -> bool {
    const MOST: usize = 16;
    let project = view.project();
    if project.sees(view.id(), other) {
        return true;
    }
    let is_code = |user: &FileId| project.file(*user).path().ends_with(".c");
    let users = view.includers().filter(is_code).take(MOST);
    let (with, without): (Vec<_>, Vec<_>) = users.partition(|&user| project.sees(user, other));
    with.len() > without.len()
}

struct TooLong;

/// How the arguments of a macro go into its body.
#[derive(Clone, Copy)]
enum Given<'a> {
    /// Their own macros are replaced before, as the preprocessor does it. This is how deep it can still go, and the longest result.
    Replaced(usize, usize),
    /// As they are written: the next step replaces their macros. What comes from the body has this name hidden.
    AsWritten(&'a Piece),
}

pub(crate) fn pieces(text: &[u8]) -> Vec<Piece> {
    let source = Source::new(text);
    let mut found = Vec::new();
    let mut has_space = false;
    for token in &source.tokens() {
        if !token.kind.is_significant() {
            has_space = true;
            continue;
        }
        found.push(Piece {
            text: String::from_utf8_lossy(&source.text(token)).into_owned(),
            kind: token.kind,
            at: Some(token.start()),
            from: None,
            has_space,
            hidden: None,
        });
        has_space = false;
    }
    found
}

impl Piece {
    /// A word of the file, at its offset.
    pub fn written(text: &[u8], kind: TokenKind, at: usize) -> Self {
        Self {
            text: String::from_utf8_lossy(text).into_owned(),
            kind,
            at: Some(at),
            from: None,
            has_space: true,
            hidden: None,
        }
    }

    /// The same word, that is never replaced.
    pub fn kept(self) -> Self {
        let name = self.text.clone();
        hide(self, &name, None)
    }

    pub fn is(&self, text: &str) -> bool {
        self.text == text
    }
}

fn is_hidden(piece: &Piece) -> bool {
    let mut next = piece.hidden.as_ref();
    while let Some(one) = next {
        if one.name == piece.text {
            return true;
        }
        next = one.next.as_ref();
    }
    false
}

fn hide(piece: Piece, name: &str, before: Option<&Rc<Hidden>>) -> Piece {
    // What the piece already hides stays, then what the call hides.
    let mut hidden = before.cloned();
    let mut next = piece.hidden.clone();
    while let Some(one) = next {
        hidden = Some(Rc::new(Hidden {
            name: one.name.clone(),
            next: hidden,
        }));
        next = one.next.clone();
    }
    Piece {
        hidden: Some(Rc::new(Hidden {
            name: name.to_owned(),
            next: hidden,
        })),
        ..piece
    }
}

/// The arguments of a call, and the number of pieces with the parentheses. `input` starts after the name.
fn arguments(input: &[Piece]) -> Option<(Vec<Vec<Piece>>, usize)> {
    if input.first()?.text != "(" {
        return None;
    }
    let mut depth = 0;
    let mut all = vec![Vec::new()];
    for (at, piece) in input.iter().enumerate() {
        match piece.text.as_str() {
            "(" | "[" | "{" if piece.kind == TokenKind::Symbol => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            ")" | "]" | "}" if piece.kind == TokenKind::Symbol => {
                depth -= 1;
                if depth == 0 {
                    return Some((all, at + 1));
                }
            }
            "," if depth == 1 => {
                all.push(Vec::new());
                continue;
            }
            _ => {}
        }
        all.last_mut()?.push(piece.clone());
    }
    None
}

impl Definition {
    /// `text` starts at the name of the macro.
    fn read(text: &[u8]) -> Self {
        let mut all = pieces(text);
        all.remove(0);
        let mut found = Self {
            parameters: None,
            has_rest: false,
            body: Vec::new(),
        };
        let has_parameters = all
            .first()
            .is_some_and(|first| first.text == "(" && !first.has_space);
        if has_parameters && let Some(end) = all.iter().position(|piece| piece.text == ")") {
            let mut names: Vec<String> = Vec::new();
            for piece in all.drain(..=end) {
                match piece.text.as_str() {
                    // `args...`, or `...` alone.
                    "..." => {
                        found.has_rest = true;
                        if names.is_empty() || !piece_is_name(names.last()) {
                            names.push("__VA_ARGS__".into());
                        }
                    }
                    "," => names.push(String::new()),
                    _ if piece.kind == TokenKind::Word => match names.last_mut() {
                        Some(last) if last.is_empty() => *last = piece.text,
                        _ => names.push(piece.text),
                    },
                    _ => {}
                }
            }
            names.retain(|name| !name.is_empty());
            found.parameters = Some(names);
        }
        for piece in &mut all {
            piece.at = None;
        }
        found.body = all;
        if let Some(first) = found.body.first_mut() {
            first.has_space = false;
        }
        found
    }

    /// The arguments, one for each parameter. `None` when their number is wrong.
    fn fit(&self, mut given: Vec<Vec<Piece>>) -> Option<Vec<Vec<Piece>>> {
        let count = self.parameters.as_ref()?.len();
        if count == 0 {
            return (given.len() == 1 && given[0].is_empty()).then(Vec::new);
        }
        if self.has_rest && given.len() > count {
            let rest = given.split_off(count - 1);
            let mut joined: Vec<Piece> = Vec::new();
            for (number, one) in rest.into_iter().enumerate() {
                if number > 0 {
                    joined.push(symbol(","));
                }
                joined.extend(one);
            }
            given.push(joined);
        }
        if self.has_rest && given.len() + 1 == count {
            given.push(Vec::new());
        }
        (given.len() == count).then_some(given)
    }
}

fn piece_is_name(name: Option<&String>) -> bool {
    name.is_some_and(|name| !name.is_empty())
}

fn symbol(text: &str) -> Piece {
    Piece {
        text: text.to_owned(),
        kind: TokenKind::Symbol,
        at: None,
        from: None,
        has_space: false,
        hidden: None,
    }
}

/// `#a`
fn quoted(pieces: &[Piece]) -> Piece {
    let mut text = String::from("\"");
    for (number, piece) in pieces.iter().enumerate() {
        if number > 0 && piece.has_space {
            text.push(' ');
        }
        for letter in piece.text.chars() {
            let is_text = matches!(piece.kind, TokenKind::String | TokenKind::Character);
            if is_text && matches!(letter, '"' | '\\') {
                text.push('\\');
            }
            text.push(letter);
        }
    }
    text.push('"');
    Piece {
        kind: TokenKind::String,
        ..symbol(&text)
    }
}

/// `a ## b`
fn pasted(left: Option<Piece>, right: Option<Piece>) -> Vec<Piece> {
    match (left, right) {
        (Some(left), Some(right)) => {
            let text = format!("{}{}", left.text, right.text);
            let mut all = pieces(text.as_bytes());
            for piece in &mut all {
                piece.at = None;
            }
            if let Some(first) = all.first_mut() {
                first.has_space = left.has_space;
                first.hidden = left.hidden.or(right.hidden);
            }
            all
        }
        (left, right) => left.into_iter().chain(right).collect(),
    }
}

impl<'k, 'p> Expander<'k, 'p> {
    pub fn new(known: &'k Known<'p>, file: Spot) -> Self {
        Self {
            known,
            file,
            view: View::new(known.project_of(file), file.file),
            found: RefCell::default(),
            target: None,
            place: Cell::new(usize::MAX),
        }
    }

    /// For one processor.
    pub fn for_target(known: &'k Known<'p>, file: Spot, target: Target) -> Self {
        Self {
            target: Some(target),
            ..Self::new(known, file)
        }
    }

    /// Some code without its macros. `None` when it becomes too long.
    pub fn replaced(&self, code: Vec<Piece>) -> Option<Vec<Piece>> {
        let place = code.iter().find_map(|piece| piece.at);
        self.place.set(place.unwrap_or(usize::MAX));
        let most = MOST + 4 * code.len();
        self.replace(code, DEEPEST, &mut 0, most).ok()
    }

    pub fn view(&self) -> &View<'p> {
        &self.view
    }

    fn definition(&self, name: &str) -> Option<Rc<Definition>> {
        /// For the names that are the same in all the file.
        const ANYWHERE: usize = usize::MAX;
        let mut key = (name.to_owned(), ANYWHERE);
        if let Some(known) = self.found.borrow().get(&key) {
            return known.clone();
        }
        let id = self.view.project().find_name(name);
        if id.is_some_and(|id| self.view.changes(id)) {
            key.1 = self.place.get();
            if let Some(known) = self.found.borrow().get(&key) {
                return known.clone();
            }
        }
        let found = self.find(name).map(Rc::new);
        self.found.borrow_mut().insert(key, found.clone());
        found
    }

    /// The only definition of a macro. `None` when it isn't one, or when nothing says which one it is.
    fn find(&self, name: &str) -> Option<Definition> {
        let project = self.known.project_of(self.file);
        let own = project.find_name(name).map(|name| {
            let mut links = self.view.links_at(name, UseKind::Macro, self.place.get());
            if let Some(target) = self
                .target
                .filter(|_| self.file.is_system || links.list.len() > 1)
            {
                links.list.retain(|link| {
                    target.value(&link.condition, self.file.is_system) != Some(false)
                });
            }
            match self.known.code.in_build(|selected| selected.links(&links)) {
                Some(links) if !self.file.is_system => links,
                _ => links,
            }
        });
        let own = own.filter(|links| !links.list.is_empty());
        if let Some(links) = own {
            let same = links.list.iter().map(|link| link.place);
            let link = links
                .list
                .first()
                .filter(|_| self.are_same(self.file.is_system, same))?;
            // Another one that this file doesn't see says nothing: `spinlock_t` is a macro in the tests of Linux.
            let is_macro = project.declared(link.place).kind == Kind::Macro
                && is_given(&self.view, link.place.file);
            // The place can be on another side: `#ifndef A`, for what the system doesn't have.
            return is_macro
                .then(|| self.read(self.file.is_system, link.place))
                .flatten();
        }
        let found = self
            .known
            .in_system(self.file, name, UseKind::Macro, |kind| kind == Kind::Macro);
        let same = found.places.iter().map(|(place, _)| *place);
        match (&found.places[..], found.sure()) {
            ([(place, _), ..], Sure::Certain | Sure::DependsOnBuild | Sure::Outside)
                if self.are_same(true, same.clone()) =>
            {
                self.read(true, *place)
            }
            _ => None,
        }
    }

    /// Whether these definitions are written in the same way.
    fn are_same(&self, is_system: bool, places: impl Iterator<Item = c_linker::Place>) -> bool {
        const MOST: usize = 8;
        let mut places = places.peekable();
        let Some(first) = places.next() else {
            return false;
        };
        if places.peek().is_none() {
            return true;
        }
        let body = |place| {
            let definition = self.read(is_system, place)?;
            let words = definition.body.iter().map(|piece| piece.text.clone());
            Some((definition.parameters.clone(), words.collect::<Vec<_>>()))
        };
        let first = body(first);
        let mut count = 1;
        first.is_some()
            && places.all(|place| {
                count += 1;
                count <= MOST && body(place) == first
            })
    }

    fn read(&self, is_system: bool, place: c_linker::Place) -> Option<Definition> {
        let file = Spot {
            is_system,
            file: place.file,
        };
        let declared = self.known.project_of(file).declared(place);
        let text = self.known.text(file)?;
        Some(Definition::read(
            text.get(declared.start()..declared.range().end)?,
        ))
    }

    fn replace(
        &self,
        mut input: Vec<Piece>,
        depth: usize,
        count: &mut usize,
        most: usize,
    ) -> Result<Vec<Piece>, TooLong> {
        if depth == 0 {
            return Err(TooLong);
        }
        input.reverse();
        let mut out: Vec<Piece> = Vec::new();
        while let Some(piece) = input.pop() {
            *count += 1;
            if *count > most || input.len() > most {
                return Err(TooLong);
            }
            let is_field = out
                .last()
                .is_some_and(|last| matches!(&*last.text, "." | "->"));
            let can_be = piece.kind == TokenKind::Word
                && !is_field
                && !c_parser::is_keyword(&piece.text)
                && !is_hidden(&piece);
            let Some(definition) = can_be.then(|| self.definition(&piece.text)).flatten() else {
                out.push(piece);
                continue;
            };
            let mut given = Vec::new();
            if definition.parameters.is_some() {
                let after: Vec<Piece> = input.iter().rev().cloned().collect();
                let Some((all, length)) = arguments(&after) else {
                    out.push(piece);
                    continue;
                };
                let Some(all) = definition.fit(all) else {
                    out.push(piece);
                    continue;
                };
                given = all;
                input.truncate(input.len() - length);
            }
            let mut body =
                self.substitute(&definition, &given, Given::Replaced(depth, most), count)?;
            if let Some(first) = body.first_mut() {
                first.has_space = piece.has_space;
            }
            let from = piece.at.or(piece.from);
            let body = body.into_iter().rev().map(|one| Piece {
                from: one.at.or(one.from).or(from),
                ..one
            });
            input.extend(body.map(|one| hide(one, &piece.text, piece.hidden.as_ref())));
        }
        Ok(out)
    }

    /// The body of a macro, with its arguments.
    fn substitute(
        &self,
        definition: &Definition,
        given: &[Vec<Piece>],
        way: Given,
        count: &mut usize,
    ) -> Result<Vec<Piece>, TooLong> {
        let own = |piece: Piece| match way {
            Given::Replaced(..) => piece,
            Given::AsWritten(call) => hide(piece, &call.text, call.hidden.as_ref()),
        };
        let body = &definition.body;
        let argument = |piece: &Piece| {
            let names = definition.parameters.iter().flatten();
            let mut names = names.enumerate().filter(|_| piece.kind == TokenKind::Word);
            names
                .find(|(_, name)| **name == piece.text)
                .map(|(number, _)| number)
        };
        let is_paste = |at: usize| body.get(at).is_some_and(|piece| piece.text == "##");
        let mut out: Vec<Piece> = Vec::new();
        let mut at = 0;
        while let Some(piece) = body.get(at) {
            at += 1;
            if piece.text == "##" && at > 1 {
                let Some(right) = body.get(at) else {
                    break;
                };
                at += 1;
                let mut right = match argument(right) {
                    Some(number) => given[number].clone(),
                    None => vec![own(right.clone())],
                };
                // `, ## __VA_ARGS__` removes the comma when there is nothing after it.
                if out.last().is_some_and(|last| last.text == ",") {
                    if right.is_empty() {
                        out.pop();
                    }
                    out.append(&mut right);
                    continue;
                }
                let first = (!right.is_empty()).then(|| right.remove(0));
                let left = out.pop();
                out.extend(pasted(left, first));
                out.append(&mut right);
                continue;
            }
            if piece.text == "#"
                && definition.parameters.is_some()
                && let Some(number) = body.get(at).and_then(&argument)
            {
                at += 1;
                out.push(own(Piece {
                    has_space: piece.has_space,
                    ..quoted(&given[number])
                }));
                continue;
            }
            let Some(number) = argument(piece) else {
                out.push(own(piece.clone()));
                continue;
            };
            let mut value = given[number].clone();
            if !is_paste(at)
                && let Given::Replaced(depth, most) = way
            {
                value = self.replace(value, depth - 1, count, most)?;
            }
            if let Some(first) = value.first_mut() {
                first.has_space = piece.has_space;
            }
            out.append(&mut value);
        }
        Ok(out)
    }

    /// What one definition of a macro gives, for the call at an offset of a text. `None` when it doesn't take these
    /// arguments, or when it is too long.
    pub fn of_call(&self, definition: &[u8], text: &[u8], word: Range<usize>) -> Option<String> {
        let name = String::from_utf8_lossy(text.get(word.clone())?).into_owned();
        let definition = Definition::read(definition);
        let mut given = Vec::new();
        if definition.parameters.is_some() {
            let end = text.len().min(word.end + LONGEST);
            let (all, _) = arguments(&pieces(&text[word.end..end]))?;
            given = definition.fit(all)?;
        }
        let mut count = 0;
        let body = self
            .substitute(
                &definition,
                &given,
                Given::Replaced(DEEPEST, MOST),
                &mut count,
            )
            .ok()?;
        let body = body.into_iter().map(|piece| hide(piece, &name, None));
        let found = self
            .replace(body.collect(), DEEPEST, &mut count, MOST)
            .ok()?;
        Some(shown(&found))
    }

    /// The same, step by step: each one replaces once all the macros that are there. The first one is only the macro of the call.
    pub fn steps(&self, definition: &[u8], text: &[u8], word: Range<usize>) -> Vec<Step> {
        const MOST_STEPS: usize = 30;
        let Some(end) = self.of_call(definition, text, word.clone()) else {
            return Vec::new();
        };
        let mut steps = self.first_step(definition, text, word).unwrap_or_default();
        while steps.len() < MOST_STEPS
            && let Some((_, pieces)) = steps.last()
        {
            let mut names = Vec::new();
            let Ok(next) = self.replace_once(pieces, &mut names) else {
                break;
            };
            if names.is_empty() {
                break;
            }
            steps.push((names, next));
        }
        let steps = steps.into_iter().map(|(replaced, pieces)| Step {
            replaced,
            text: shown(&pieces),
        });
        let mut steps: Vec<Step> = steps.collect();
        // An argument that becomes several ones is not seen here: the end is always what the preprocessor gives.
        if steps.last().is_none_or(|last| last.text != end) {
            steps.push(Step {
                replaced: Vec::new(),
                text: end,
            });
        }
        steps
    }

    fn first_step(
        &self,
        definition: &[u8],
        text: &[u8],
        word: Range<usize>,
    ) -> Option<Vec<(Vec<String>, Vec<Piece>)>> {
        let call = pieces(text.get(word.clone())?).pop()?;
        let definition = Definition::read(definition);
        let mut given = Vec::new();
        if definition.parameters.is_some() {
            let end = text.len().min(word.end + LONGEST);
            given = definition.fit(arguments(&pieces(&text[word.end..end]))?.0)?;
        }
        let body = self
            .substitute(&definition, &given, Given::AsWritten(&call), &mut 0)
            .ok()?;
        Some(vec![(vec![call.text.clone()], body)])
    }

    /// Replaces once the macros of a text, but not those that come from them. `names` gets the ones that are replaced.
    fn replace_once(
        &self,
        input: &[Piece],
        names: &mut Vec<String>,
    ) -> Result<Vec<Piece>, TooLong> {
        let mut out: Vec<Piece> = Vec::new();
        let mut at = 0;
        while let Some(piece) = input.get(at) {
            at += 1;
            let is_field = out
                .last()
                .is_some_and(|last| matches!(&*last.text, "." | "->"));
            let can_be = piece.kind == TokenKind::Word
                && !is_field
                && !c_parser::is_keyword(&piece.text)
                && !is_hidden(piece);
            let definition = can_be.then(|| self.definition(&piece.text)).flatten();
            let call = definition.and_then(|definition| {
                if definition.parameters.is_none() {
                    return Some((definition, Vec::new(), 0));
                }
                let (all, length) = arguments(&input[at..])?;
                let given = definition.fit(all)?;
                Some((definition, given, length))
            });
            let Some((definition, given, length)) = call else {
                out.push(piece.clone());
                continue;
            };
            at += length;
            if !names.contains(&piece.text) {
                names.push(piece.text.clone());
            }
            let mut body = self.substitute(&definition, &given, Given::AsWritten(piece), &mut 0)?;
            if let Some(first) = body.first_mut() {
                first.has_space = piece.has_space;
            }
            out.append(&mut body);
            if out.len() > MOST {
                return Err(TooLong);
            }
        }
        Ok(out)
    }
}

/// One step of the replacement of a macro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The macros that it replaces. None for the last one, when it is all that is left.
    pub replaced: Vec<String>,
    pub text: String,
}

/// What a macro becomes step by step, for one of its definitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroSteps {
    pub path: String,
    /// Where its `#define` is.
    pub start: usize,
    pub when: Option<String>,
    pub steps: Vec<Step>,
}

/// The macro that is called at an offset of a file of the project, with each of its definitions. `None` when it isn't one.
pub fn macro_steps(
    code: &Code,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<(String, Vec<MacroSteps>)> {
    let project = code.project;
    let file = project.find_file(path)?;
    let found = definition(code, path, text, offset)?;
    let word = word_around(text, offset)?;
    let known = Known::new(*code);
    let expander = Expander::new(&known, Spot::own(file));
    let system = code.system.map(|system| system.project);
    let of_place = |place: &crate::Place| {
        let projects = [Some(project), system].into_iter().flatten();
        let mut all = projects.flat_map(|project| {
            let file = project.find_file(&place.path).into_iter();
            file.flat_map(|file| project.places(file))
                .map(|one| project.declared(one))
        });
        let one = all.find(|one| one.kind == Kind::Macro && one.word() == place.word)?;
        let definition = (code.read)(&place.path)?;
        let definition = definition.get(one.start()..one.range().end)?;
        let steps = expander.steps(definition, text, word.clone());
        (!steps.is_empty()).then(|| MacroSteps {
            path: place.path.clone(),
            start: one.start(),
            when: place.when.clone(),
            steps,
        })
    };
    let all: Vec<_> = found.places.iter().filter_map(of_place).collect();
    (!all.is_empty()).then_some((found.name, all))
}

/// The text of the macro at an offset, with its arguments: what the preprocessor writes first. `None` when it has several definitions.
/// Also the number of its arguments, with their parentheses.
pub(crate) fn macro_text(
    code: &Code,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<(usize, String)> {
    let project = code.project;
    let file = project
        .find_file(path)
        .filter(|&file| project.has_text(file, text))?;
    let found = definition(code, path, text, offset)?;
    let word = word_around(text, offset)?;
    let known = Known::new(*code);
    let expander = Expander::new(&known, Spot::own(file));
    let one = expander.definition(&found.name)?;
    let is_right = found.sure == Sure::Certain || found.places.len() == 1;
    if !is_right {
        return None;
    }
    let (mut given, mut length) = (Vec::new(), 0);
    if one.parameters.is_some() {
        let end = text.len().min(word.end + LONGEST);
        let (all, count) = arguments(&pieces(&text[word.end..end]))?;
        (given, length) = (one.fit(all)?, count);
    }
    let call = pieces(text.get(word)?).pop()?;
    let body = expander
        .substitute(&one, &given, Given::AsWritten(&call), &mut 0)
        .ok()?;
    Some((length, shown(&body)))
}

/// What a macro becomes, and its value when it is a constant. `None` when it says nothing more than its definition.
pub(crate) struct Becomes {
    pub text: String,
    pub value: Option<i64>,
}

/// For the use of a macro at an offset, or its own `#define`.
pub(crate) fn becomes(
    known: &Known,
    file: Spot,
    text: &[u8],
    word: Range<usize>,
    definition: &[u8],
) -> Option<Becomes> {
    let found = Expander::new(known, file).of_call(definition, text, word)?;
    let value = c_linker::constant(&found);
    let is_same = |one: &str, other: &[u8]| {
        let kept = |text: &[u8]| {
            text.iter()
                .copied()
                .filter(|byte| !byte.is_ascii_whitespace())
                .collect::<Vec<_>>()
        };
        kept(one.as_bytes()) == kept(other)
    };
    let body = Definition::read(definition)
        .body
        .iter()
        .map(|piece| piece.text.clone())
        .collect::<String>();
    let is_known = is_same(&found, body.as_bytes());
    let value = value.filter(|value| !is_same(&value.to_string(), body.as_bytes()));
    (!found.is_empty() && (!is_known || value.is_some())).then_some(Becomes { text: found, value })
}

/// The text of the pieces, on several lines when it is a block.
fn shown(pieces: &[Piece]) -> String {
    let mut text = String::new();
    let mut depth = 0;
    for (at, piece) in pieces.iter().enumerate() {
        let is = |one: &str| piece.kind == TokenKind::Symbol && piece.text == one;
        let before = at.checked_sub(1).map(|at| &pieces[at]);
        let are_words = before.is_some_and(|before| {
            let is_word = |piece: &Piece| matches!(piece.kind, TokenKind::Word | TokenKind::Number);
            is_word(before) && is_word(piece)
        });
        if (piece.has_space || are_words) && !text.is_empty() && !text.ends_with('\n') {
            text.push(' ');
        }
        if is("}") && !text.ends_with('\n') && depth == 0 {
            text.push('\n');
        }
        text += &piece.text;
        match piece.text.as_str() {
            _ if piece.kind != TokenKind::Symbol => {}
            "(" | "[" => depth += 1,
            ")" | "]" => depth -= 1,
            ";" | "{" | "}" if depth <= 0 => {
                let next = pieces.get(at + 1).map(|next| next.text.as_str());
                let goes_on = matches!(next, Some(";" | "," | ")" | "while" | "else") | None);
                if !(piece.text == "}" && goes_on) {
                    text.push('\n');
                }
            }
            _ => {}
        }
    }
    // Only the spaces: as the rest of the hover.
    let style = Style {
        indent: 4,
        ..Style::default()
    };
    // Inside a block: outside of the functions, `a * b` is a pointer.
    let block = format!("{{\n{text}\n}}");
    let changes = format("a.c", block.as_bytes(), 0..block.len(), &style, &|_| false);
    let Ok(changes) = changes else {
        return text.trim().to_owned();
    };
    let block = String::from_utf8_lossy(&apply(block.as_bytes(), &changes)).into_owned();
    let inside = block
        .trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .trim_matches('\n')
        .trim_end();
    let lines = inside
        .lines()
        .map(|line| line.strip_prefix("    ").unwrap_or(line));
    lines.collect::<Vec<_>>().join("\n").trim().to_owned()
}
