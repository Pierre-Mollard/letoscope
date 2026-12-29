//! Cuts the code into declarations and expressions. It never fails: what it doesn't understand is `Unknown`.
//!
//! A place is the number of a token among those that matter: neither the spaces and the comments, nor the lines that
//! start with `#`.

use std::ops::Range;

use super::*;
use crate::code::{Bracket, Code, Shape};
use crate::directive::Macro;
use crate::hash::{HashMap, HashSet};
use crate::macros::CHOICE;
use crate::mark::Mark;
use crate::token::TokenKind;
use crate::uses::{UseKind, Uses};

const NOWHERE: u32 = u32::MAX;

/// Expressions and types inside each other: beyond this, it is given up.
const MOST_DEEP: usize = 60;

pub(crate) struct Reader<'s, 'a> {
    code: Code<'s, 'a>,
    /// The indexes of the tokens that matter.
    tokens: Vec<u32>,
    /// For a bracket, the place of the other one.
    pair: Vec<u32>,
    /// The bracket that contains each token.
    around: Vec<u32>,
    /// For each token, how many commas are before it in the bracket around it, on its side of the `#if`.
    rank: Vec<u32>,
    /// The offsets of the names that are types.
    types: HashSet<usize>,
    /// Where each local name is declared.
    locals: HashMap<usize, Vec<usize>>,
    /// The offset of the structure whose content starts at a place.
    structures: HashMap<usize, usize>,
    /// For a bracket, the ones on the other sides of an `#if` that are closed with it.
    twins: HashMap<u32, Vec<u32>>,
    /// The macros with several definitions, which are all there, by the place of the first one: where each one starts,
    /// then the end of the last one. Those inside another one are first.
    choices: HashMap<usize, Vec<Vec<usize>>>,
    /// The places where a side of an `#if` starts, and the ends of the last ones.
    sides: Vec<usize>,
    /// Inside a `#define`: its parameters.
    parameters: Option<Vec<Box<str>>>,
}

/// What the brackets are, while they are read in order.
#[derive(Clone, Default)]
struct Open {
    /// The open brackets, and the commas after each one.
    stack: Vec<(u32, u32)>,
}

impl<'s, 'a> Reader<'s, 'a> {
    /// `uses` says which names are types, and has the local names.
    pub fn new(
        source: &'s Source<'a>,
        tokens: &'s [Token],
        directives: &Directives,
        uses: &Uses,
    ) -> Self {
        let code = Code { source, tokens };
        let mut lines = directives.list.iter().peekable();
        let mut found = Self::empty(code);
        let mut open = Open::default();
        // What was open before each `#if`: all its sides start from there.
        let mut before: Vec<Open> = Vec::new();
        // What was open at the end of each side that is already read.
        let mut ends: Vec<Vec<Open>> = Vec::new();
        // The same `#if`s, when they are the ones of a macro with several definitions.
        let mut choices: Vec<Option<Vec<usize>>> = Vec::new();
        let mut index = 0;
        while index < tokens.len() {
            let start = tokens[index].start();
            if let Some(line) = lines.next_if(|line| line.start <= start) {
                let mut words = tokens[index..]
                    .iter()
                    .filter(|one| one.kind == TokenKind::Word);
                match &line.kind {
                    DirectiveKind::Branch(_) => {
                        found.sides.push(found.tokens.len());
                        let word = words.next().map(|word| source.text(word));
                        let place = found.tokens.len();
                        if word.is_some_and(|word| word.starts_with(b"if")) {
                            before.push(open.clone());
                            ends.push(Vec::new());
                            let is_choice = words
                                .map(|word| source.text(word))
                                .any(|word| word.starts_with(CHOICE.as_bytes()));
                            choices.push(is_choice.then(|| vec![place]));
                        } else {
                            if let (Some(before), Some(ends)) = (before.last(), ends.last_mut()) {
                                ends.push(std::mem::replace(&mut open, before.clone()));
                            }
                            if let Some(Some(sides)) = choices.last_mut() {
                                sides.push(place);
                            }
                        }
                    }
                    DirectiveKind::Endif => {
                        found.sides.push(found.tokens.len());
                        before.pop();
                        for end in ends.pop().unwrap_or_default() {
                            found.add_twins(&end, &open);
                        }
                        if let Some(Some(sides)) = choices.pop() {
                            found.add_choice(sides);
                        }
                    }
                    _ => {}
                }
                while index < tokens.len() && tokens[index].start() < line.end {
                    index += 1;
                }
                continue;
            }
            if tokens[index].kind.is_significant() {
                found.add(index, &mut open);
            }
            index += 1;
        }
        let types = uses.list.iter().filter(|one| one.kind == UseKind::Type);
        found.types = types.map(|one| one.name.start()).collect();
        for &(start, set) in &uses.locals.names {
            let known = found.locals.entry(start).or_default();
            known.extend(&uses.locals.sets[set as usize]);
        }
        for known in found.locals.values_mut() {
            known.sort();
            known.dedup();
        }
        for place in 0..found.tokens.len() {
            if let Some((name, open)) = found.structure_at(place) {
                let start = found.start(name.unwrap_or(place));
                found.structures.insert(open, start);
            }
        }
        found
    }

    fn empty(code: Code<'s, 'a>) -> Self {
        Self {
            code,
            tokens: Vec::new(),
            pair: Vec::new(),
            around: Vec::new(),
            rank: Vec::new(),
            types: HashSet::default(),
            locals: HashMap::default(),
            structures: HashMap::default(),
            twins: HashMap::default(),
            choices: HashMap::default(),
            sides: Vec::new(),
            parameters: None,
        }
    }

    /// `#if A`, `int f(int a) {`, `#else`, `int f(void) {`, `#endif`: both brackets are closed by the same one.
    fn add_twins(&mut self, one: &Open, last: &Open) {
        for (&(one, _), &(last, _)) in one.stack.iter().zip(&last.stack) {
            if one != last {
                self.twins.entry(last).or_default().push(one);
            }
        }
    }

    /// The sides of a choice that ends here.
    fn add_choice(&mut self, mut sides: Vec<usize>) {
        sides.push(self.tokens.len());
        self.choices.entry(sides[0]).or_default().push(sides);
    }

    /// A type can be a macro with several definitions: `#define Bytef Byte FAR`, or `Bytef` itself. Gives the place of the
    /// name to keep, and the place after all of them. `None` when they are not only names.
    fn chosen_type(&self, place: usize) -> Option<(usize, usize)> {
        let mut choices = self.choices.get(&place)?.iter().rev();
        choices.find_map(|sides| {
            // The last side is often the name itself.
            let [.., last, end] = sides[..] else {
                return None;
            };
            let mut names = place..end;
            (last < end && names.all(|place| self.is_name(place))).then_some((last, end))
        })
    }

    fn add(&mut self, index: usize, open: &mut Open) {
        let place = self.tokens.len() as u32;
        self.tokens.push(index as u32);
        self.pair.push(NOWHERE);
        let mark = self.code.mark(index);
        if let Some(Bracket::Close(shape)) = mark.bracket() {
            let is_same = |&(at, _): &(u32, u32)| self.mark(at as usize) == Mark::Open(shape);
            if let Some(at) = open.stack.iter().rposition(is_same) {
                let start = open.stack[at].0;
                open.stack.truncate(at);
                // The first side of an `#if` is kept.
                let mut same = vec![start];
                while let Some(one) = same.pop() {
                    if self.pair[one as usize] == NOWHERE {
                        self.pair[one as usize] = place;
                        same.extend(self.twins.get(&one).into_iter().flatten());
                    }
                }
                self.pair[place as usize] = start;
            }
        }
        let around = open.stack.last().map_or(NOWHERE, |&(at, _)| at);
        self.around.push(around);
        self.rank
            .push(open.stack.last().map_or(0, |&(_, commas)| commas));
        match mark {
            Mark::Open(_) => open.stack.push((place, 0)),
            Mark::Comma => {
                if let Some((_, commas)) = open.stack.last_mut() {
                    *commas += 1;
                }
            }
            _ => {}
        }
    }

    fn index(&self, place: usize) -> usize {
        self.tokens[place] as usize
    }

    fn start(&self, place: usize) -> usize {
        self.code.tokens[self.index(place)].start()
    }

    fn mark(&self, place: usize) -> Mark {
        match self.tokens.get(place) {
            Some(&index) => self.code.mark(index as usize),
            None => Mark::Semicolon,
        }
    }

    fn is(&self, place: usize, text: &str) -> bool {
        self.tokens
            .get(place)
            .is_some_and(|&index| self.code.is(index as usize, text))
    }

    fn is_open(&self, place: usize, shape: Shape) -> bool {
        self.mark(place) == Mark::Open(shape)
    }

    fn is_close(&self, place: usize, shape: Shape) -> bool {
        self.mark(place) == Mark::Close(shape)
    }

    fn is_word(&self, place: usize) -> bool {
        self.tokens
            .get(place)
            .is_some_and(|&index| self.code.is_word(index as usize))
    }

    /// A word that is not one of C.
    fn is_name(&self, place: usize) -> bool {
        self.is_word(place) && self.mark(place) == Mark::None
    }

    fn string(&self, place: usize) -> Box<str> {
        self.code.string(self.index(place)).into()
    }

    /// The other bracket.
    fn pair(&self, place: usize) -> Option<usize> {
        let pair = *self.pair.get(place)?;
        (pair != NOWHERE).then_some(pair as usize)
    }

    /// The end of what is inside a bracket.
    fn close(&self, open: usize, end: usize) -> usize {
        self.pair(open)
            .filter(|&close| close > open)
            .map_or(end, |close| close.min(end))
    }

    fn around(&self, place: usize) -> Option<usize> {
        let around = self.around[place];
        (around != NOWHERE).then_some(around as usize)
    }

    /// The place after a bracket and its content, or after a token.
    fn after(&self, place: usize, end: usize) -> usize {
        match self.mark(place) {
            Mark::Open(_) => (self.close(place, end) + 1).min(end.max(place + 1)),
            _ => place + 1,
        }
    }

    /// The first place with this mark, outside the brackets.
    fn find(&self, range: Range<usize>, mark: Mark) -> Option<usize> {
        let mut place = range.start;
        while place < range.end {
            if self.mark(place) == mark {
                return Some(place);
            }
            place = self.after(place, range.end);
        }
        None
    }

    /// `struct a {`: the place of its name, and of the bracket.
    fn structure_at(&self, place: usize) -> Option<(Option<usize>, usize)> {
        if self.mark(place) != Mark::Tag || self.is(place, "enum") {
            return None;
        }
        let mut next = self.after_attributes(place + 1);
        let name = self.is_word(next).then_some(next);
        if name.is_some() {
            next = self.after_attributes(next + 1);
        }
        self.is_open(next, Shape::Curly).then_some((name, next))
    }

    fn after_attributes(&self, mut place: usize) -> usize {
        loop {
            match self.mark(place) {
                Mark::Attribute | Mark::AlignAs => {
                    place += 1;
                    if self.is_open(place, Shape::Round) {
                        place = self.after(place, self.tokens.len());
                    }
                }
                Mark::LoneAttribute => place += 1,
                // `struct __packed a {` or `struct __packed a b;`, but not `struct SIZE a;`
                Mark::None
                    if self.is_word(place)
                        && self.code.is_macro_like(self.index(place))
                        && self.is_word(place + 1)
                        && (self.is_open(place + 2, Shape::Curly)
                            || self.is_name(place + 2)
                                && !self.code.is_macro_like(self.index(place + 2))) =>
                {
                    place += 1;
                }
                _ => return place,
            }
        }
    }

    // Declarations.

    pub fn definitions(&self) -> Definitions {
        let mut structures = Vec::new();
        let mut declared = Vec::new();
        for place in 0..self.tokens.len() {
            if let Some((name, open)) = self.structure_at(place) {
                structures.push(Structure {
                    at: self.structures[&open],
                    name: name.map(|name| self.string(name)),
                    fields: self.fields_of(open),
                });
            }
        }
        // The local names, then those outside the functions.
        let mut names: Vec<usize> = self.locals.values().flatten().copied().collect();
        names.sort();
        names.dedup();
        let offset = |place: usize| self.start(place);
        let place_of = |start: usize| {
            let mut places = 0..self.tokens.len();
            let place = self
                .tokens
                .partition_point(|&index| self.code.tokens[index as usize].start() < start);
            (places.contains(&place) && offset(place) == start).then(|| places.nth(place))
        };
        let locals = names
            .into_iter()
            .filter_map(|start| place_of(start).flatten());
        for place in locals {
            if let Some(kind) = self.declared_kind(place) {
                declared.push(self.typed_name(place, kind));
            }
        }
        self.outside(&mut declared);
        // `int f(a) int a; { }`: this is not outside the function.
        let mut known = HashSet::default();
        declared.retain(|one| known.insert(one.at));
        Definitions {
            structures,
            declared,
            placed: self.placed(),
        }
    }

    fn typed_name(&self, place: usize, kind: Type) -> TypedName {
        TypedName {
            name: self.string(place),
            at: self.start(place),
            kind,
        }
    }

    /// What is declared outside the functions.
    fn outside(&self, declared: &mut Vec<TypedName>) {
        let end = self.tokens.len();
        let mut place = 0;
        while place < end {
            if matches!(self.mark(place), Mark::Semicolon | Mark::Close(_)) {
                place += 1;
                continue;
            }
            // `extern "C" {` only contains other declarations.
            let is_language = self.is(place, "extern")
                && self.tokens.get(place + 1).is_some_and(|&index| {
                    self.code.tokens[index as usize].kind == TokenKind::String
                });
            if is_language {
                place += if self.is_open(place + 2, Shape::Curly) {
                    3
                } else {
                    2
                };
                continue;
            }
            let (stop, next) = self.end_of_declaration(place);
            let (base, first) = self.specifier(place..stop);
            if first > place {
                self.each_declarator(first..stop, &base, |name, kind| {
                    declared.push(self.typed_name(name, kind));
                });
            }
            place = next.max(place + 1);
        }
    }

    /// The end of a declaration outside the functions, and the place after it: at its semicolon, or after the code of a
    /// function.
    fn end_of_declaration(&self, first: usize) -> (usize, usize) {
        let end = self.tokens.len();
        let mut place = first;
        let mut has_value = false;
        while place < end {
            match self.mark(place) {
                Mark::Semicolon => return (place, place + 1),
                Mark::Open(Shape::Curly) if !has_value && !self.structures.contains_key(&place) => {
                    let before = place.checked_sub(1).filter(|&before| before >= first);
                    let is_enum = |place: usize| self.is(place, "enum");
                    let is_enum = before.is_some_and(|before| {
                        is_enum(before) || before > first && is_enum(before - 1)
                    });
                    if !is_enum {
                        return (place, self.after(place, end));
                    }
                }
                _ => has_value |= self.is(place, "="),
            }
            place = self.after(place, end);
        }
        (end, end)
    }

    /// Calls a function for each name of `*a, b[3] = c`.
    fn each_declarator(
        &self,
        range: Range<usize>,
        base: &Type,
        mut found: impl FnMut(usize, Type),
    ) {
        let mut place = range.start;
        while place < range.end {
            let (name, derived, next) = self.declarator(place..range.end, 0);
            if let Some(name) = name {
                found(name, base.with(derived));
            }
            let comma = self.find(next.max(place)..range.end, Mark::Comma);
            place = comma.map_or(range.end, |comma| comma + 1);
        }
    }

    /// The type of the name declared at a place: the variable of a statement, or a parameter.
    fn declared_kind(&self, name: usize) -> Option<Type> {
        let mut inside = name;
        let mut around = self.around(name);
        while let Some(open) = around.filter(|&open| self.is_in_declarator(open, name)) {
            inside = open;
            around = self.around(open);
        }
        let level = around.map_or(0, |open| open + 1);
        let is_round = around.is_some_and(|open| self.is_open(open, Shape::Round));
        let is_for = is_round && level >= 2 && self.is(level - 2, "for");
        let is_parameter = is_round && !is_for;
        let mut start = inside;
        while start > level {
            let before = start - 1;
            match self.mark(before) {
                Mark::Semicolon => break,
                Mark::Comma if is_parameter => break,
                Mark::Open(_) => break,
                Mark::Statement => break,
                Mark::Close(shape) => {
                    let Some(open) = self.pair(before).filter(|&open| open >= level) else {
                        break;
                    };
                    // The end of the statement before, but neither `struct { } a` nor `a = { 1 }, b`.
                    let is_value = open > level && self.is(open - 1, "=");
                    if shape == Shape::Curly && !is_value && !self.structures.contains_key(&open) {
                        break;
                    }
                    // There is already a type.
                    let is_call = open > level && self.is_name(open - 1);
                    let is_new = is_call && self.is_name(start) && start < inside
                        || matches!(
                            self.mark(start),
                            Mark::Type | Mark::Tag | Mark::Storage | Mark::Qualifier
                        );
                    let word = open.checked_sub(1).map(|word| self.mark(word));
                    let is_part =
                        matches!(word, Some(Mark::TypeOf | Mark::Attribute | Mark::AlignAs));
                    // `int f(a) int a; { }`, or a macro without a semicolon.
                    if shape == Shape::Round && is_new && !is_part {
                        break;
                    }
                    start = open;
                }
                _ if self.is(before, ":") => break,
                _ => start = before,
            }
        }
        // `struct a { } b`
        while start > level && matches!(self.mark(start), Mark::Open(_)) {
            start -= 1;
        }
        if self.is_word(start) && start > level && self.mark(start - 1) == Mark::Tag {
            start -= 1;
        }
        let end = self.find(inside..self.tokens.len(), Mark::Semicolon);
        let end = around
            .map_or(self.tokens.len(), |open| {
                self.close(open, self.tokens.len())
            })
            .min(end.unwrap_or(usize::MAX));
        let (base, first) = self.specifier(start..end);
        let mut found = None;
        self.each_declarator(first..end, &base, |own, kind| {
            if own == name {
                found = Some(kind);
            }
        });
        // `auto a = b;`
        if let Some(kind) = &mut found
            && matches!(kind.base, Base::Other)
            && (start..first).any(|place| self.is(place, "auto") || self.is(place, "__auto_type"))
            && self.is(name + 1, "=")
        {
            let stop = self.find(name + 2..end, Mark::Comma).unwrap_or(end);
            kind.base = Base::Of(Box::new(self.expression(name + 2..stop, 0)));
        }
        found
    }

    /// Whether some parentheses are around the name of a declaration, as in `int (*a)(void)`.
    fn is_in_declarator(&self, open: usize, name: usize) -> bool {
        if !self.is_open(open, Shape::Round) {
            return false;
        }
        let first = self.mark(open + 1);
        let before = open.checked_sub(1).map(|before| self.mark(before));
        first == Mark::Star
            || open + 1 == name && matches!(before, Some(Mark::Star | Mark::Type))
            // `int (WINAPI *a)(void)`
            || self.is_name(open + 1)
                && self.code.is_macro_like(self.index(open + 1))
                && self.mark(open + 2) == Mark::Star
                && self.pair(open).is_some_and(|close| self.is_open(close + 1, Shape::Round))
    }

    /// The start of a declaration: `static const struct a`. Gives the place after it.
    fn specifier(&self, range: Range<usize>) -> (Type, usize) {
        let mut found: Option<Type> = None;
        let mut place = range.start;
        while place < range.end {
            let next = place + 1;
            let is_call = self.is_open(next, Shape::Round) && next < range.end;
            let inside = || next + 1..self.close(next, range.end);
            match self.mark(place) {
                Mark::Qualifier if is_call && self.is(place, "_Atomic") => {
                    found = Some(self.kind_in(inside(), 0));
                    place = self.after(next, range.end);
                }
                Mark::Storage | Mark::Qualifier | Mark::LoneAttribute => place = next,
                Mark::Attribute | Mark::AlignAs | Mark::AsmInline => {
                    place = if is_call {
                        self.after(next, range.end)
                    } else {
                        next
                    };
                }
                Mark::Type => {
                    found.get_or_insert(Type::other());
                    place = next;
                }
                Mark::TypeOf => {
                    found = Some(self.kind_or_value(inside(), 0));
                    place = self.after(next, range.end);
                }
                Mark::Tag => {
                    let name = self.after_attributes(next);
                    let base = match self.structure_at(place) {
                        Some((_, open)) => {
                            place = self.after(open, range.end);
                            self.structures
                                .get(&open)
                                .map_or(Base::Other, |&one| Base::Structure(one))
                        }
                        None if self.is_word(name) && name < range.end => {
                            // `#define elfhdr elf64_hdr`, or `elf32_hdr` for another processor.
                            let several =
                                self.chosen_type(name).filter(|(_, end)| *end < range.end);
                            let (name, end) = several.unwrap_or((name, name + 1));
                            place = end;
                            // `enum a { }`
                            if self.is_open(place, Shape::Curly) {
                                place = self.after(place, range.end);
                            }
                            Base::Tag(self.written(name))
                        }
                        None => {
                            place = self.after(next, range.end);
                            if self.is_open(next, Shape::Curly) && place < self.tokens.len() {
                                Base::Enum(self.start(next)..self.start(place))
                            } else {
                                Base::Other
                            }
                        }
                    };
                    found = Some(Type::of(base));
                }
                // `auto a = b;` has no type.
                Mark::None if found.is_none() && next < range.end && self.is(next, "=") => break,
                Mark::None if self.is_word(place) && found.is_none() => {
                    let text = self.code.text(self.index(place));
                    if is_call {
                        // `__unqual_scalar_typeof(a) b`, or a macro that says nothing.
                        if text.windows(6).any(|part| part == b"typeof") {
                            found = Some(self.kind_or_value(inside(), 0));
                        } else if self.is_declarator_after(place, range.end) {
                            // `foo_t (*a)(int)`
                            found = Some(Type::of(Base::Name(self.written(place))));
                            place = next;
                            continue;
                        }
                        place = self.after(next, range.end);
                        continue;
                    }
                    if let Some((name, end)) =
                        self.chosen_type(place).filter(|(_, end)| *end < range.end)
                    {
                        found = Some(Type::of(Base::Name(self.written(name))));
                        place = end;
                        continue;
                    }
                    // `__init foo_t a`: the first word says nothing about the type.
                    let is_type = self.types.contains(&self.start(place));
                    let is_before_type = next < range.end
                        && (self.is_name(next)
                            && (self.is_name(next + 1) || self.mark(next + 1) == Mark::Star)
                            || matches!(self.mark(next), Mark::Type | Mark::Tag));
                    if !is_type && is_before_type && self.code.is_macro_like(self.index(place)) {
                        place = next;
                        continue;
                    }
                    found = Some(Type::of(Base::Name(self.written(place))));
                    place = next;
                }
                _ => break,
            }
        }
        (found.unwrap_or_else(Type::other), place)
    }

    /// `(*a)` or `(a)` after a type.
    fn is_declarator_after(&self, word: usize, end: usize) -> bool {
        let open = word + 1;
        self.mark(open + 1) == Mark::Star && self.is_open(self.close(open, end) + 1, Shape::Round)
    }

    /// `*a[3]`: the place of the name, what is around the type, and the place after it.
    fn declarator(
        &self,
        range: Range<usize>,
        depth: usize,
    ) -> (Option<usize>, Vec<Derived>, usize) {
        let end = range.end;
        let mut place = range.start;
        let mut stars = 0;
        while place < end {
            match self.mark(place) {
                Mark::Star => stars += 1,
                Mark::Qualifier | Mark::LoneAttribute | Mark::Storage => {}
                Mark::Attribute | Mark::AlignAs => {
                    if self.is_open(place + 1, Shape::Round) {
                        place = self.after(place + 1, end) - 1;
                    }
                }
                // `foo_t *RESTRICT a`, but not `foo_t *a UNUSED`
                Mark::None
                    if self.is_name(place)
                        && place + 1 < end
                        && (self.mark(place + 1) == Mark::Star
                            || self.is_name(place + 1)
                                && (self.code.is_macro_like(self.index(place))
                                    || !self.code.is_macro_like(self.index(place + 1)))) => {}
                _ => break,
            }
            place += 1;
        }
        let mut name = None;
        let mut derived = Vec::new();
        if place < end && self.is_open(place, Shape::Round) && depth < MOST_DEEP {
            let close = self.close(place, end);
            let first = place + 1;
            let is_around_name = self.mark(first) == Mark::Star
                || self.is_open(first, Shape::Round)
                || self.is_name(first)
                    && !self.types.contains(&self.start(first))
                    && (first + 1 == close || !self.is_name(first + 1));
            if is_around_name && first < close {
                (name, derived, _) = self.declarator(first..close, depth + 1);
                place = close + 1;
            }
        } else if place < end && self.is_word(place) && !self.mark(place).is_keyword() {
            name = Some(place);
            place += 1;
        }
        while place < end {
            match self.mark(place) {
                Mark::Open(Shape::Square) => derived.push(Derived::Array),
                Mark::Open(Shape::Round) => derived.push(Derived::Function),
                // `a __attribute__((unused))`
                Mark::Attribute | Mark::AlignAs => place = self.after_attributes(place) - 1,
                _ => break,
            }
            place = self.after(place, end);
        }
        derived.extend(std::iter::repeat_n(Derived::Pointer, stars));
        (name, derived, place)
    }

    /// `foo_t *` or `struct a (*)[3]`
    fn kind_in(&self, range: Range<usize>, depth: usize) -> Type {
        let end = range.end;
        let (base, place) = self.specifier(range);
        let (_, derived, _) = self.declarator(place..end, depth);
        base.with(derived)
    }

    /// What is inside `typeof(...)`.
    fn kind_or_value(&self, range: Range<usize>, depth: usize) -> Type {
        if self.is_kind(range.clone()) {
            return self.kind_in(range, depth);
        }
        Type::of(Base::Of(Box::new(self.expression(range, depth + 1))))
    }

    /// Whether this is a type and not a value.
    fn is_kind(&self, range: Range<usize>) -> bool {
        let Range { start, end } = range;
        if start >= end {
            return false;
        }
        match self.mark(start) {
            Mark::Type | Mark::Tag | Mark::Qualifier | Mark::TypeOf => true,
            Mark::None if self.is_word(start) => {
                if self.types.contains(&self.start(start)) {
                    return true;
                }
                // `(foo_t *)`, `(foo_t **)`
                let mut stars = start + 1..end;
                let is_star = |place| matches!(self.mark(place), Mark::Star | Mark::Qualifier);
                start + 1 < end && stars.all(is_star)
                    // `__unqual_scalar_typeof(a) *`
                    || self.is_open(start + 1, Shape::Round)
                        && self.code.text(self.index(start)).ends_with(b"typeof")
            }
            _ => false,
        }
    }

    fn fields_of(&self, open: usize) -> Vec<Field> {
        let mut fields = Vec::new();
        let close = self.close(open, self.tokens.len());
        let mut place = open + 1;
        while place < close {
            let end = self.find(place..close, Mark::Semicolon).unwrap_or(close);
            // `DECLARE_FLEX_ARRAY(int, a);` has a definition for C++ too: the last one is enough.
            let sides = self.choices.get(&place).into_iter().flatten().rev();
            let mut sides = sides.filter(|sides| sides.last() == Some(&end) && sides.len() > 2);
            if let Some(sides) = sides.next() {
                place = sides[sides.len() - 2];
            }
            let (base, first) = self.specifier(place..end);
            let count = fields.len();
            if first > place {
                self.each_declarator(first..end, &base, |name, kind| {
                    // `struct { int a; } __packed;`
                    let is_attribute = self.is_close(name - 1, Shape::Curly)
                        && self.code.is_reserved(self.index(name));
                    if !is_attribute {
                        fields.push(Field {
                            name: Some(self.string(name)),
                            at: self.start(name),
                            kind,
                        });
                    }
                });
                if fields.len() == count && matches!(base.base, Base::Structure(_) | Base::Tag(_)) {
                    fields.push(Field {
                        name: None,
                        at: self.start(place),
                        kind: base,
                    });
                }
            }
            place = end + 1;
        }
        fields
    }

    // Expressions.

    fn written(&self, place: usize) -> Written {
        let start = self.start(place);
        Written {
            name: self.string(place),
            at: Some(start),
            declared: self.locals.get(&start).cloned().unwrap_or_default(),
        }
    }

    /// The type of an expression is the one of its last operation.
    fn expression(&self, range: Range<usize>, depth: usize) -> Expression {
        let Range { start, end } = range;
        if start >= end || depth > MOST_DEEP {
            return Expression::Unknown;
        }
        let read = |range| self.expression(range, depth + 1);
        // Whether the last token ends a value: a `*` after it is a multiplication.
        let mut is_value = false;
        let (mut comma, mut set, mut question) = (None, None, None);
        let (mut sum, mut is_number) = (None, false);
        let mut place = start;
        while place < end {
            let next = self.after(place, end);
            match self.mark(place) {
                Mark::Open(Shape::Round) if !is_value && self.is_kind(place + 1..next - 1) => {}
                Mark::Open(_) | Mark::Close(_) => is_value = true,
                Mark::Comma => {
                    (comma, set, question, sum, is_number) = (Some(place), None, None, None, false);
                    is_value = false;
                }
                Mark::Star if is_value => (is_number, is_value) = (true, false),
                Mark::Star | Mark::LoneAttribute | Mark::Qualifier => {}
                Mark::Access => is_value = false,
                Mark::SizeOf | Mark::AlignOf => {
                    is_number |= !is_value && question.is_none() && set.is_none();
                    is_value = false;
                }
                _ if self.code.tokens[self.index(place)].kind != TokenKind::Symbol => {
                    is_value = true
                }
                _ => {
                    let text = self.code.text(self.index(place));
                    match &*text {
                        b"++" | b"--" => {}
                        b"?" => question = question.or(Some(place)),
                        b"+" | b"-" if is_value => sum = sum.or(Some(place)),
                        b"=" | b"+=" | b"-=" | b"*=" | b"/=" | b"%=" | b"&=" | b"|=" | b"^="
                        | b"<<=" | b">>=" => set = set.or(Some(place)),
                        b"&" | b"+" | b"-" | b"!" | b"~" | b"&&" if !is_value => {}
                        b":" => {}
                        _ if question.is_none() => is_number = true,
                        _ => {}
                    }
                    is_value &= matches!(&*text, b"++" | b"--");
                }
            }
            place = next;
        }
        if let Some(comma) = comma {
            return read(comma + 1..end);
        }
        if let Some(set) = set {
            return read(start..set);
        }
        if let Some(question) = question {
            let colon = self.colon(question + 1..end);
            // `a ?: b`
            let first = if colon == question + 1 {
                start..question
            } else {
                question + 1..colon
            };
            return match read(first) {
                Expression::Unknown => read(colon + 1..end),
                found => found,
            };
        }
        if is_number {
            return Expression::Unknown;
        }
        if let Some(sum) = sum {
            // `1 + a` is as good as `a + 1`.
            return match read(start..sum) {
                Expression::Unknown => read(sum + 1..end),
                found => found,
            };
        }
        self.before_value(start..end, depth)
    }

    /// The `:` of a `? :`.
    fn colon(&self, range: Range<usize>) -> usize {
        let mut place = range.start;
        let mut questions = 0;
        while place < range.end {
            if self.is(place, "?") {
                questions += 1;
            } else if self.is(place, ":") {
                if questions == 0 {
                    return place;
                }
                questions -= 1;
            }
            place = self.after(place, range.end);
        }
        range.end
    }

    /// `*a`, `&a`, `(foo_t *)a`...
    fn before_value(&self, range: Range<usize>, depth: usize) -> Expression {
        let Range { start, end } = range;
        let rest = |from: usize| self.expression(from..end, depth + 1);
        match self.mark(start) {
            Mark::Star => Expression::Target(Box::new(rest(start + 1))),
            Mark::LoneAttribute => rest(start + 1),
            Mark::Open(Shape::Round) => {
                let close = self.close(start, end);
                if !self.is_kind(start + 1..close) {
                    return self.value(start..end, depth);
                }
                let kind = Expression::Typed(self.kind_in(start + 1..close, depth));
                match self.is_open(close + 1, Shape::Curly) && close + 1 < end {
                    // `(foo_t){ 1 }.a`
                    true => self.after_value(kind, self.after(close + 1, end)..end, depth),
                    false => kind,
                }
            }
            Mark::None if self.is(start, "&") => Expression::Address(Box::new(rest(start + 1))),
            Mark::None if self.is(start, "++") || self.is(start, "--") => rest(start + 1),
            _ => self.value(start..end, depth),
        }
    }

    /// `a->b[1].c(d)`
    fn value(&self, range: Range<usize>, depth: usize) -> Expression {
        let Range { start, end } = range;
        let inside = |open: usize| open + 1..self.close(open, end);
        let first = match self.mark(start) {
            Mark::Open(Shape::Round) => {
                let inside = inside(start);
                if self.is_open(inside.start, Shape::Curly) {
                    self.last_statement(inside.start, depth)
                } else {
                    self.expression(inside, depth + 1)
                }
            }
            _ if !self.is_word(start) => return Expression::Unknown,
            Mark::Macro if self.is_open(start + 1, Shape::Round) => {
                // `va_arg(list, foo_t *)`
                let inside = inside(start + 1);
                let comma = self.find(inside.clone(), Mark::Comma);
                let kind = comma.map(|comma| self.kind_in(comma + 1..inside.end, depth));
                let found = match kind.filter(|_| self.is(start, "va_arg")) {
                    Some(kind) => Expression::Typed(kind),
                    None => Expression::Unknown,
                };
                return self.after_value(found, self.after(start + 1, end)..end, depth);
            }
            Mark::Value if self.is(start, "_Generic") && self.is_open(start + 1, Shape::Round) => {
                let found = self.generic(start + 1, end, depth);
                return self.after_value(found, self.after(start + 1, end)..end, depth);
            }
            Mark::None | Mark::Macro => self.name(start, depth),
            _ => return Expression::Unknown,
        };
        self.after_value(first, self.after(start, end)..end, depth)
    }

    fn after_value(&self, first: Expression, range: Range<usize>, depth: usize) -> Expression {
        let end = range.end;
        let mut found = first;
        let mut place = range.start;
        while place < end {
            match self.mark(place) {
                Mark::Open(Shape::Square) => found = Expression::Target(Box::new(found)),
                Mark::Open(Shape::Round) => found = self.call(found, place, end, depth),
                Mark::Access if self.is_word(place + 1) && place + 1 < end => {
                    if self.is(place, "->") {
                        found = Expression::Target(Box::new(found));
                    }
                    found = Expression::Field(Box::new(found), self.string(place + 1));
                    place += 1;
                }
                _ if self.is(place, "++") || self.is(place, "--") => {}
                _ => break,
            }
            place = self.after(place, end);
        }
        found
    }

    fn call(&self, function: Expression, open: usize, end: usize, depth: usize) -> Expression {
        let arguments = self.arguments(open, end, depth);
        // Hints for the compiler: they give their first argument.
        if let Expression::Name(name) = &function
            && matches!(
                &*name.name,
                "__builtin_expect" | "__builtin_expect_with_probability"
            )
            && let Some(first) = arguments.first()
        {
            return first.value.clone();
        }
        Expression::Call(Box::new(function), arguments)
    }

    /// `_Generic(a, const foo_t *: b, default: c)`: they often differ by a `const`, so any of them is good.
    fn generic(&self, open: usize, end: usize, depth: usize) -> Expression {
        let close = self.close(open, end);
        let first = self.find(open + 1..close, Mark::Comma).unwrap_or(close);
        let mut found = Expression::Unknown;
        let mut place = first + 1;
        while place < close {
            let stop = self.find(place..close, Mark::Comma).unwrap_or(close);
            if let Some(colon) = (place..stop).find(|&at| self.is(at, ":")) {
                found = self.expression(colon + 1..stop, depth + 1);
                if self.is(place, "default") {
                    break;
                }
            }
            place = stop + 1;
        }
        found
    }

    fn arguments(&self, open: usize, end: usize, depth: usize) -> Vec<Argument> {
        let close = self.close(open, end);
        let mut arguments = Vec::new();
        let mut place = open + 1;
        while place < close {
            let stop = self.find(place..close, Mark::Comma).unwrap_or(close);
            arguments.push(self.argument(place..stop, depth));
            place = stop + 1;
        }
        arguments
    }

    fn argument(&self, range: Range<usize>, depth: usize) -> Argument {
        let is_alone = range.len() == 1 && self.is_name(range.start);
        let can_be_kind = is_alone || self.is_kind(range.clone());
        Argument {
            value: self.expression(range.clone(), depth + 1),
            kind: can_be_kind.then(|| self.kind_in(range.clone(), depth + 1)),
            word: is_alone.then(|| self.string(range.start)),
        }
    }

    /// The value of `({ a; b; })` is the one of `b`.
    fn last_statement(&self, open: usize, depth: usize) -> Expression {
        let close = self.close(open, self.tokens.len());
        let mut end = close;
        while end > open + 1 && self.mark(end - 1) == Mark::Semicolon {
            end -= 1;
        }
        let mut start = open + 1;
        while let Some(next) = self.find(start..end, Mark::Semicolon) {
            start = next + 1;
        }
        self.expression(start..end, depth + 1)
    }

    fn name(&self, place: usize, depth: usize) -> Expression {
        let written = self.written(place);
        // A variable of a macro: `({ typeof(a) *b = &(a); *b; })`.
        if let Some(parameters) = &self.parameters
            && !parameters.contains(&written.name)
            && depth < MOST_DEEP
        {
            let mut before = (1..place).filter(|&other| {
                self.is(other, &written.name)
                    && (self.is(other + 1, "=") || self.mark(other + 1) == Mark::Semicolon)
                    && (self.mark(other - 1) == Mark::Star
                        || self.is_word(other - 1)
                        || self.is_close(other - 1, Shape::Round))
            });
            if let Some(kind) = before.next().and_then(|other| self.declared_kind(other)) {
                return Expression::Typed(kind);
            }
        }
        Expression::Name(written)
    }

    // Fields.

    pub fn fields(&self) -> (Vec<FieldUse>, Vec<Expression>) {
        let (fields, calls) = self.all_fields();
        let fields = fields.into_iter().map(|(place, of)| FieldUse {
            name: self.code.tokens[self.index(place)],
            of,
        });
        (fields.collect(), calls)
    }

    fn all_fields(&self) -> (Vec<(usize, FieldOf)>, Vec<Expression>) {
        let mut fields = Vec::new();
        let mut calls = Vec::new();
        for place in 0..self.tokens.len() {
            match self.mark(place) {
                Mark::Access if self.is_word(place + 1) => {
                    let of = self.structure_before(place);
                    fields.push((place + 1, FieldOf::Value(of)));
                }
                Mark::Open(Shape::Round) if place > 0 && self.is_word(place - 1) => {
                    self.fields_in_call(place, &mut fields, &mut calls);
                }
                _ => {}
            }
        }
        (fields, calls)
    }

    /// The names that are alone in a list of values, and those that a macro puts in a field. A constant, `SIZE`, is left out:
    /// tables have thousands of them.
    fn placed(&self) -> Vec<Placed> {
        let mut found = Vec::new();
        for open in 0..self.tokens.len() {
            match self.mark(open) {
                Mark::Access => found.extend(self.placed_in_field(open)),
                Mark::Open(Shape::Curly) if self.is_list(open) => self.in_list(open, &mut found),
                _ => {}
            }
        }
        found
    }

    fn in_list(&self, open: usize, found: &mut Vec<Placed>) {
        let close = self.close(open, self.tokens.len());
        let mut place = open + 1;
        let mut of = None;
        while place < close {
            let comma = self.find(place..close, Mark::Comma).unwrap_or(close);
            // `#if A`, `a, b`, `#else`, `c, d`, `#endif`: nothing is written between `b` and `c`.
            let side = self.sides.partition_point(|&side| side <= place);
            let side = self.sides.get(side).copied().unwrap_or(close);
            let stop = comma.min(side);
            // `.a = 1`, then what comes after `a`: nobody writes it.
            if self.mark(place) == Mark::Access {
                break;
            }
            let mut value = place;
            // `[A] = f`
            while self.is_open(value, Shape::Square) {
                value = self.close(value, stop) + 1;
            }
            value += usize::from(value > place && self.is(value, "="));
            if let Some(value) = self.lone_name(value, stop) {
                let of = of.get_or_insert_with(|| self.in_braces(open, 0)).clone();
                found.push(Placed {
                    name: self.code.tokens[self.index(value)],
                    full: None,
                    of,
                    field: PlacedIn::Number(self.rank[place] as usize),
                });
            }
            place = if stop == comma { stop + 1 } else { stop };
        }
    }

    /// `.a = f` or `a->b = f`, from its `.`
    fn placed_in_field(&self, access: usize) -> Option<Placed> {
        let field = access + 1;
        if !self.is_word(field) || !self.is(field + 1, "=") {
            return None;
        }
        let end = |place: &usize| {
            matches!(
                self.mark(*place),
                Mark::Comma | Mark::Semicolon | Mark::Close(_)
            )
        };
        let start = field + 2;
        let mut places = std::iter::successors(Some(start), |&place| {
            Some(self.after(place, self.tokens.len()))
        });
        let stop = places.find(end)?;
        let value = self.lone_name(start, stop)?;
        Some(Placed {
            name: self.code.tokens[self.index(value)],
            full: None,
            of: self.structure_before(access),
            field: PlacedIn::Field(Written {
                name: self.string(field),
                at: Some(self.start(field)),
                declared: Vec::new(),
            }),
        })
    }

    /// `f`, `&f`, `(f)` or `(handler_t)f`: the place of `f`.
    fn lone_name(&self, mut start: usize, mut end: usize) -> Option<usize> {
        while start < end {
            if self.is_open(start, Shape::Round) {
                let close = self.close(start, end);
                if close + 1 == end {
                    end = close;
                    start += 1;
                } else {
                    start = close + 1;
                }
            } else if self.is(start, "&") {
                start += 1;
            } else {
                break;
            }
        }
        (start + 1 == end && self.is_name(start) && !self.is_constant(start)).then_some(start)
    }

    /// Whether this brace starts a list of values, and not a block.
    fn is_list(&self, open: usize) -> bool {
        let Some(before) = open.checked_sub(1) else {
            return false;
        };
        match self.mark(before) {
            Mark::Comma | Mark::Open(Shape::Curly) => {
                let around = self.around(open);
                around.is_some_and(|around| {
                    self.is_open(around, Shape::Curly) && self.is_list(around)
                })
            }
            // `(foo_t){ 1, f }`, and not the body of a function.
            Mark::Close(Shape::Round) => {
                let first = self.pair(before).and_then(|first| first.checked_sub(1));
                first.is_some_and(|first| !self.is_word(first) || self.is(first, "return"))
            }
            _ => self.is(before, "="),
        }
    }

    fn is_constant(&self, place: usize) -> bool {
        !self
            .string(place)
            .bytes()
            .any(|byte| byte.is_ascii_lowercase())
    }

    /// The arguments that can be a field, for `offsetof` and for the macros that use it.
    fn fields_in_call(
        &self,
        open: usize,
        fields: &mut Vec<(usize, FieldOf)>,
        calls: &mut Vec<Expression>,
    ) {
        let close = self.close(open, self.tokens.len());
        if self.is(open - 1, "offsetof") || self.is(open - 1, "__builtin_offsetof") {
            if let Some(comma) = self.find(open + 1..close, Mark::Comma)
                && self.is_word(comma + 1)
            {
                let kind = self.kind_in(open + 1..comma, 0);
                fields.push((comma + 1, FieldOf::Value(Expression::Typed(kind))));
            }
            return;
        }
        if !self.is_name(open - 1) || self.locals.contains_key(&self.start(open - 1)) {
            return;
        }
        let mut place = open + 1;
        let mut number = 0;
        let call = calls.len();
        let count = fields.len();
        while place < close {
            let stop = self.find(place..close, Mark::Comma).unwrap_or(close);
            let is_alone = self.is_name(place)
                && (place + 1 == stop
                    || matches!(
                        self.mark(place + 1),
                        Mark::Access | Mark::Open(Shape::Square)
                    ));
            if is_alone && !self.locals.contains_key(&self.start(place)) {
                fields.push((place, FieldOf::Argument(call, number)));
            }
            number += 1;
            place = stop + 1;
        }
        if fields.len() > count {
            calls.push(self.call(self.name(open - 1, 0), open, self.tokens.len(), 0));
        }
    }

    /// The structure of the field after a `.` or a `->`.
    fn structure_before(&self, access: usize) -> Expression {
        if let Some(found) = self.designated(access) {
            return found;
        }
        let Some(start) = self.start_of_value(access) else {
            return Expression::Unknown;
        };
        // `offsetof(foo_t, a.b)`
        let offset_of = self.around(start).filter(|&open| {
            open > 0
                && (self.is(open - 1, "offsetof") || self.is(open - 1, "__builtin_offsetof"))
                && self.find(open + 1..start, Mark::Comma) == Some(start - 1)
        });
        let value = match offset_of {
            Some(open) => {
                let kind = Expression::Typed(self.kind_in(open + 1..start - 1, 0));
                let first = Expression::Field(Box::new(kind), self.string(start));
                self.after_value(first, start + 1..access, 0)
            }
            None => self.before_value(start..access, 0),
        };
        match self.is(access, "->") {
            true => Expression::Target(Box::new(value)),
            false => value,
        }
    }

    /// The start of `a->b[1]` or `f(a)`, from the token after it.
    fn start_of_value(&self, end: usize) -> Option<usize> {
        let mut place = end.checked_sub(1)?;
        loop {
            match self.mark(place) {
                Mark::Close(shape @ (Shape::Square | Shape::Round)) => {
                    let open = self.pair(place)?;
                    let before = open.checked_sub(1);
                    let is_after_value = before.is_some_and(|before| {
                        self.is_name(before)
                            || self.is(before, "_Generic")
                            || self.mark(before) == Mark::Macro
                            || self.is_close(before, Shape::Square)
                            || self.is_close(before, Shape::Round) && self.is_value_in(before)
                    });
                    if !is_after_value {
                        return (shape == Shape::Round).then_some(open);
                    }
                    place = open - 1;
                }
                // `(foo_t){ 1 }.a`
                Mark::Close(Shape::Curly) => {
                    let close = self.pair(place)?.checked_sub(1)?;
                    return self
                        .pair(close)
                        .filter(|_| self.is_close(close, Shape::Round));
                }
                _ if self.is_word(place) => {
                    let before = place.checked_sub(1);
                    match before.filter(|&before| self.mark(before) == Mark::Access) {
                        Some(access) => place = access.checked_sub(1)?,
                        None => return Some(place),
                    }
                }
                _ if self.is(place, "++") || self.is(place, "--") => {
                    place = place.checked_sub(1)?
                }
                _ => return None,
            }
        }
    }

    /// Whether some parentheses, given by their end, can be called: not in `(foo_t *)(a)->b`, nor `if (a) (b)->c`.
    fn is_value_in(&self, close: usize) -> bool {
        self.pair(close).is_none_or(|open| {
            let word = open.checked_sub(1).map(|word| self.mark(word));
            !self.is_kind(open + 1..close) && word != Some(Mark::Statement)
        })
    }

    /// The structure of `.b` in `{ .b = 1 }`. `None` when it is not one of these.
    fn designated(&self, access: usize) -> Option<Expression> {
        let mut steps = Vec::new();
        let mut place = access.checked_sub(1)?;
        loop {
            match self.mark(place) {
                Mark::Open(Shape::Curly) | Mark::Comma => break,
                Mark::Close(Shape::Square) => {
                    steps.push(None);
                    place = self.pair(place)?.checked_sub(1)?;
                }
                _ if self.is_word(place) && place > 0 && self.mark(place - 1) == Mark::Access => {
                    steps.push(Some(place));
                    place = place.checked_sub(2)?;
                }
                _ => return None,
            }
        }
        let open = self.around(access)?;
        if !self.is_open(open, Shape::Curly) {
            return Some(Expression::Unknown);
        }
        let start = self.in_braces(open, 0);
        Some(
            steps
                .into_iter()
                .rev()
                .fold(start, |found, step| match step {
                    Some(name) => Expression::Field(Box::new(found), self.string(name)),
                    None => Expression::Target(Box::new(found)),
                }),
        )
    }

    /// What gets the value that starts at a brace.
    fn in_braces(&self, open: usize, depth: usize) -> Expression {
        let Some(before) = open.checked_sub(1).filter(|_| depth < MOST_DEEP) else {
            return Expression::Unknown;
        };
        match self.mark(before) {
            // `(foo_t){ .a = 1 }`
            Mark::Close(Shape::Round) => match self.pair(before) {
                Some(first) => Expression::Typed(self.kind_in(first + 1..before, 0)),
                None => Expression::Unknown,
            },
            Mark::Open(Shape::Curly) | Mark::Comma => match self.around(open) {
                Some(around) if self.is_open(around, Shape::Curly) => {
                    let rank = self.rank[open] as usize;
                    Expression::Element(Box::new(self.in_braces(around, depth + 1)), rank)
                }
                _ => Expression::Unknown,
            },
            _ if self.is(before, "=") => {
                // `.a = {`, `[1] = {`: the `=` takes the place of a field.
                if let Some(found) = self.designated(before) {
                    return found;
                }
                let last = before.saturating_sub(1);
                let mut name = last;
                while let Mark::Close(_) = self.mark(name) {
                    let open = self.pair(name).and_then(|open| open.checked_sub(1));
                    let Some(next) = open else {
                        return Expression::Unknown;
                    };
                    name = next;
                    if self.mark(name) == Mark::Attribute {
                        name = name.saturating_sub(1);
                    }
                }
                if !self.is_word(name) {
                    return Expression::Unknown;
                }
                if let Some(kind) = self.declared_kind(name).filter(|kind| !kind.is_other()) {
                    return Expression::Typed(kind);
                }
                // `NAME(a) = {`: the macro declares something, that has a part of the name of its arguments.
                let is_call = self.is_open(name + 1, Shape::Round) && name < last;
                let words = (name..last).filter(|&place| self.is_word(place));
                match is_call {
                    true => Expression::Name(Written {
                        name: "".into(),
                        at: None,
                        declared: words.map(|place| self.start(place)).collect(),
                    }),
                    false => Expression::Unknown,
                }
            }
            _ => Expression::Unknown,
        }
    }

    // Macros.

    /// What a macro becomes. The names in it are not local. The fields written in it are added to the others: their
    /// structure can be known without the arguments.
    pub fn value_of(&self, defined: &Macro, written: &mut Vec<FieldUse>) -> MacroValue {
        let mut body = Reader::empty(self.code);
        let mut open = Open::default();
        for index in self.code.significant(defined.body.clone()) {
            body.add(index, &mut open);
        }
        let text = |token: &Token| {
            let text = self.code.source.text(token);
            String::from_utf8_lossy(&text).into_owned().into_boxed_str()
        };
        let parameters = defined.parameters.as_ref();
        let parameters: Option<Vec<_>> = parameters.map(|list| list.iter().map(text).collect());
        body.parameters = Some(parameters.clone().unwrap_or_default());
        let (fields, calls) = body.all_fields();
        let parameter = |name: &str| parameters.iter().flatten().any(|one| **one == *name);
        written.extend(fields.iter().filter_map(|(place, of)| {
            let is_written = matches!(of, FieldOf::Value(_)) && !parameter(&body.string(*place));
            is_written.then(|| FieldUse {
                name: self.code.tokens[body.index(*place)],
                of: of.clone(),
            })
        }));
        let fields = fields
            .into_iter()
            .map(|(place, of)| (body.string(place), of));
        MacroValue {
            at: defined.name.start(),
            parameters,
            value: body.argument(0..body.tokens.len(), 0),
            fields: fields.collect(),
            calls,
        }
    }
}

impl Type {
    fn other() -> Self {
        Self::of(Base::Other)
    }

    fn of(base: Base) -> Self {
        Self {
            base,
            derived: Vec::new(),
        }
    }

    fn is_other(&self) -> bool {
        matches!(self.base, Base::Other)
    }

    /// The type of the name in `*a[3]`, from the one before it.
    fn with(&self, mut derived: Vec<Derived>) -> Self {
        derived.extend(&self.derived);
        Self {
            base: self.base.clone(),
            derived,
        }
    }
}
