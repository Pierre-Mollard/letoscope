//! Replaces the macros in a file.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::ops::Range;

use super::Read;
use super::expand::Run;
use super::local::{Local, starts_condition};
use super::lookup::Lookup;
use super::recent::{Answer, Asked as Question, Recent};
use super::shape::Shape;
use super::text::{Context, Origin, Part, Piece, Text};
use crate::code::{Code, Shape as Bracket};
use crate::condition::Condition;
use crate::declaration::DeclarationKind;
use crate::directive::{Directive, DirectiveKind, Directives};
use crate::file::Asked;
use crate::hash::HashSet;
use crate::mark::Mark;
use crate::problem::Problem;
use crate::token::{Token, TokenKind};
use crate::uses::UseKind;

pub(super) struct Replacer<'l, 's, 'a> {
    code: Code<'s, 'a>,
    directives: &'s Directives,
    local: &'l Local<'l>,
    lookup: Lookup<'l>,
    /// The offsets of the names that the file declares.
    declared: HashSet<usize>,
    /// The offsets of the macros that have code between braces, outside the functions.
    with_code: HashSet<usize>,
    /// The offset of each name, how it is used in the first reading, and whether it is local.
    uses: Vec<(usize, UseKind, bool)>,
    /// For each token, the parenthesis that closes it. 0 for the tokens that open nothing.
    closing: Vec<u32>,
    /// The offsets of the macros that become too long.
    too_long: RefCell<HashSet<usize>>,
    /// The number of tokens that were read to replace the macros.
    length: Cell<usize>,
    asked: Asked,
}

/// The file, once its macros are replaced.
#[derive(Clone, Debug, Default)]
pub(super) struct Replaced {
    pub text: Text,
    /// The offsets of each replaced macro, with its arguments.
    pub calls: Vec<Range<usize>>,
    /// The offsets of the macros that are not in the text, and how each one is used.
    pub names: Vec<(usize, UseKind)>,
    /// The offsets of what is not in the text either: when there is an `#if` inside the arguments
    /// of a macro, the macro gets only one side.
    pub other_sides: Vec<Range<usize>>,
    /// The offsets of the calls that depend on a definition that is only a guess.
    pub guesses: HashSet<usize>,
}

/// The offsets of the macros that made the code impossible to read.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Wrong {
    /// Without the definitions that are only a guess, they may be fine.
    pub guesses: HashSet<usize>,
    /// They stay as they are written.
    pub refused: HashSet<usize>,
}

impl<'l, 's, 'a: 'l> Replacer<'l, 's, 'a> {
    pub fn new(first: &Read<'s, 'a>, lookup: Lookup<'l>, local: &'l Local<'l>) -> Self {
        let mut declared = HashSet::default();
        let mut with_code = HashSet::default();
        for declaration in &first.declarations.list {
            let Some(name) = declaration.name else {
                continue;
            };
            if declaration.kind != DeclarationKind::MacroUse {
                // `f(int, int);` can also be a macro.
                if declaration.range.start != name.start() {
                    declared.insert(name.start());
                }
            } else if declaration.body.is_some() {
                with_code.insert(name.start());
            }
        }
        let uses = first.uses.list.iter();
        let code = Code {
            source: first.source,
            tokens: first.tokens,
        };
        Self {
            code,
            closing: closing(code, &first.directives.list),
            directives: first.directives,
            local,
            lookup,
            declared,
            with_code,
            uses: uses
                .map(|used| (used.name.start(), used.kind, used.is_local))
                .collect(),
            too_long: RefCell::default(),
            length: Cell::new(0),
            asked: first.asked,
        }
    }

    /// See [`Run::opens_stored`].
    fn opens_stored(&self) -> bool {
        self.asked == Asked::Types
    }

    pub fn is_too_long(&self, offset: usize) -> bool {
        self.too_long.borrow().contains(&offset)
    }

    /// Whether a macro has a definition.
    pub fn is_known(&self, name: &Token, wrong: &Wrong) -> bool {
        self.lookup.start(!wrong.guesses.contains(&name.start()));
        let text = self.code.source.text(name);
        let moment = self.local.moment(name.start());
        self.lookup.known(&text, Context::File, moment).is_some()
    }

    /// Whether the name at an offset is a macro that is only a value, or a call: the code around it is read as if it was
    /// one of them.
    pub fn is_value(&self, start: usize, is_after_value: bool) -> bool {
        let Ok(index) = self.code.tokens.binary_search_by_key(&start, Token::start) else {
            return false;
        };
        self.lookup.start(false);
        let (text, moment) = (self.code.text(index), self.local.moment(start));
        let known = self.lookup.known(&text, Context::File, moment);
        known.is_some_and(|known| {
            let mut all = known.definitions.iter();
            all.all(|(_, summary)| {
                let is_part = summary.has_end || summary.is_text;
                let continues = is_after_value && summary.has_operator;
                summary.shape == Shape::Value && !is_part && !continues
            })
        })
    }

    /// The same as [`Self::replace`], without doing again what was just done for another question about the same text.
    pub fn replace_once(&self, path: &str, wrong: &Wrong, recent: &Recent) -> Option<Replaced> {
        let question = Question {
            path: path.to_owned(),
            text: self.code.source.bytes().to_vec(),
            uses: self.uses.clone(),
            opens_stored: self.opens_stored(),
            wrong: wrong.clone(),
        };
        // For the mistakes, the macros are looked at again after that, and what was found here on the way counts: see [`Self::is_value`].
        let is_enough = self.asked != Asked::Mistakes;
        if let Some(known) = is_enough.then(|| recent.find(&question)).flatten() {
            self.too_long.borrow_mut().extend(known.too_long);
            return known.replaced;
        }
        self.length.set(0);
        let answer = Answer {
            replaced: self.replace(wrong),
            too_long: self.too_long.borrow().clone(),
        };
        recent.keep(self.length.get(), question, &answer);
        answer.replaced
    }

    /// `None` when nothing has to be replaced.
    fn replace(&self, wrong: &Wrong) -> Option<Replaced> {
        let code = self.code;
        let bytes = code.source.bytes();
        let mut replaced = Replaced::default();
        let mut directives = self.directives.list.iter().peekable();
        // The offset of what is not written yet.
        let mut left = 0;
        let mut index = 0;
        let mut previous = None;
        while index < code.tokens.len() {
            let token = &code.tokens[index];
            if let Some(directive) =
                directives.next_if(|directive| directive.start <= token.start())
            {
                while index < code.tokens.len() && code.tokens[index].start() < directive.end {
                    index += 1;
                }
                continue;
            }
            if !token.kind.is_significant() {
                index += 1;
                continue;
            }
            let is_candidate =
                token.kind == TokenKind::Word && !wrong.refused.contains(&token.start());
            if is_candidate {
                self.lookup.start(!wrong.guesses.contains(&token.start()));
            }
            let last = is_candidate
                .then(|| self.one(previous, index, &mut replaced, &mut left))
                .flatten()
                .unwrap_or(index);
            previous = Some(last);
            index = last + 1;
        }
        if replaced.calls.is_empty() {
            return None;
        }
        replaced.text.same(&bytes[left..], left);
        Some(replaced)
    }

    /// Writes what replaces the macro at a token, if it is one. Gives its last token.
    fn one(
        &self,
        previous: Option<usize>,
        index: usize,
        replaced: &mut Replaced,
        left: &mut usize,
    ) -> Option<usize> {
        let code = self.code;
        let start = code.tokens[index].start();
        let after = self.uses.partition_point(|used| used.0 <= start);
        let used = after.checked_sub(1).map(|at| self.uses[at]);
        let used = used.filter(|used| used.0 == start);
        let is_tag = previous.is_some_and(|previous| code.mark(previous) == Mark::Tag);
        if code.mark(index).is_keyword()
            || previous.is_some_and(|previous| code.mark(previous) == Mark::Access)
            // `int f(int a) { }`, when `f` is also a macro in another configuration.
            || (self.declared.contains(&start)
                && !code.is_upper(index)
                && !is_tag
                && !self.local.active(&code.text(index), self.local.moment(start)).are_sure)
            // A local variable.
            || used.is_some_and(|(_, _, is_local)| is_local)
        {
            return None;
        }
        let moment = self.local.moment(start);
        let known = self
            .lookup
            .known(&code.text(index), Context::File, moment)?;
        if self
            .local
            .is_on_another_side(&code.text(index), moment, self.directives, start)
        {
            return None;
        }
        // `static bool CHECK(bool a) { }`, when the macro only exists under another condition.
        if self.declared.contains(&start) && known.is_function {
            return None;
        }
        let shapes = || known.definitions.iter().map(|(_, summary)| summary.shape);
        let is_attribute = shapes().all(|shape| matches!(shape, Shape::Nothing | Shape::Attribute));
        let mut run = Run::new(&self.lookup, moment, None);
        run.has_content = self.with_code.contains(&start);
        run.opens_stored = self.opens_stored();
        let mut last = index;
        if known.has_parameters() {
            last = self.call_end(index)?;
            let mut input = self.pieces(index + 1..last + 1).0;
            input.reverse();
            let call = run.call(known.clone(), &input, 0).ok()??;
            if run.is_plain(&call) && !self.with_code.contains(&start) {
                return None;
            }
        } else if is_attribute {
            let next = code.significant(index + 1..code.tokens.len()).next();
            let is_before = |next| code.is_word(next) || code.is(next, "*");
            let can_be_attribute = match used {
                Some((_, UseKind::Macro | UseKind::Type, _)) => true,
                // `struct __packed a`
                _ if is_tag => next.is_some_and(|next| code.is_word(next)),
                // `(__stdcall *f)(int)`: nothing can't be a value.
                Some(_) => next.is_some_and(is_before),
                // `int f(char *__unused)`: a name, unless the macro is really known here.
                None => code.is_macro_like(index) && !known.is_guess,
            };
            if !can_be_attribute {
                return None;
            }
        } else if let Some(end) = self.call_end(index) {
            // `NAME(a)`, where `NAME` can be another name for a macro.
            last = end;
        }
        let (pieces, other_sides) = self.pieces(index..last + 1);
        let items = run.pieces(pieces, 0, 0);
        self.length.set(self.length.get() + run.length());
        let Ok(mut items) = items else {
            self.too_long.borrow_mut().insert(start);
            return None;
        };
        // `int (__stdcall *f)(int)`: easier to read without it.
        if is_attribute && previous.is_some_and(|previous| code.is(previous, "(")) {
            let next = code.significant(last + 1..code.tokens.len()).next();
            if next.is_some_and(|next| code.is(next, "*")) {
                items.clear();
            }
        }
        let names = run.replaced();
        // Nothing happened to the macro itself: its arguments are looked at one by one.
        if !known.has_parameters() && !names.iter().any(|&(name, _)| name == index) {
            return None;
        }

        replaced
            .text
            .same(&code.source.bytes()[*left..start], *left);
        let range = start..code.tokens[last].end();
        *left = range.end;
        let call = replaced.calls.len();
        replaced.calls.push(range);
        replaced.other_sides.extend(other_sides);
        if self.lookup.has_guessed() {
            replaced.guesses.insert(start);
        }
        replaced.text.items(&items, call);
        let names = names.into_iter();
        replaced
            .names
            .extend(names.map(|(name, kind)| (code.tokens[name].start(), kind)));
        Some(last)
    }

    /// The tokens in a range. When there is an `#if` in it, only one side, and the offsets of the
    /// others.
    fn pieces(&self, range: Range<usize>) -> (Vec<Piece<'l>>, Vec<Range<usize>>) {
        let code = self.code;
        let piece = |index: usize| Piece {
            kind: code.tokens[index].kind,
            mark: code.mark(index),
            text: code.text(index),
            origin: Origin::Original(index as u32),
            context: Context::File,
            hidden: 0,
        };
        let list = &self.directives.list;
        let place = |index: usize| {
            let start = code.tokens[index].start();
            list.partition_point(|directive| directive.start < start)
        };
        let directives = &list[place(range.start)..place(range.end - 1)];
        if directives.is_empty() {
            return (code.significant(range).map(piece).collect(), Vec::new());
        }
        let mut pieces = Vec::new();
        let mut other_sides = Vec::new();
        let mut index = range.start;
        // For each `#if` around: whether one of its sides was already taken.
        let mut open: Vec<bool> = Vec::new();
        // The number of `#if` around the one whose side is not taken, and where it starts.
        let mut other: Option<(usize, usize)> = None;
        for directive in directives {
            let start = code.index_at(directive.start);
            if other.is_none() {
                pieces.extend(code.significant(index..start).map(piece));
            }
            index = start;
            while index < range.end && code.tokens[index].start() < directive.end {
                index += 1;
            }
            let is_start = starts_condition(code, directive);
            if let Some((around, start)) = other
                && !is_start
                && around + 1 == open.len()
            {
                other_sides.push(start..directive.start);
                other = None;
            }
            match directive.kind {
                DirectiveKind::Branch(side) => {
                    if is_start {
                        open.push(false);
                    }
                    let is_never = self.directives.branch(side).condition == Condition::Never;
                    let around = open.len().saturating_sub(1);
                    if other.is_none()
                        && let Some(is_taken) = open.last_mut()
                    {
                        if *is_taken || is_never {
                            other = Some((around, directive.end));
                        } else {
                            *is_taken = true;
                        }
                    }
                }
                _ => _ = open.pop(),
            }
        }
        pieces.extend(code.significant(index..range.end).map(piece));
        (pieces, other_sides)
    }

    /// The index of the parenthesis that closes the arguments after a name. `None` when there are
    /// no arguments, or when a directive inside them makes them unclear.
    fn call_end(&self, name: usize) -> Option<usize> {
        let mut after = self.code.significant(name + 1..self.code.tokens.len());
        let close = self.closing[after.next()?] as usize;
        (close > 0).then_some(close)
    }
}

/// The index of the parenthesis that closes each open one. The only directives between them can
/// be whole `#if`, whose sides contain as many `(` as `)`.
fn closing(code: Code, directives: &[Directive]) -> Vec<u32> {
    let mut closing = vec![0; code.tokens.len()];
    let mut open = Vec::new();
    // The number of parentheses around each `#if`.
    let mut conditions: Vec<usize> = Vec::new();
    let mut directives = directives.iter().peekable();
    for index in code.significant(0..code.tokens.len()) {
        let start = code.tokens[index].start();
        while let Some(directive) = directives.next_if(|directive| directive.end <= start) {
            let is_whole = conditions.last().is_none_or(|&around| around <= open.len());
            match directive.kind {
                DirectiveKind::Branch(_) if starts_condition(code, directive) => {
                    conditions.push(open.len());
                }
                DirectiveKind::Branch(_) | DirectiveKind::Endif if is_whole => {
                    if let Some(&around) = conditions.last() {
                        open.truncate(around);
                    }
                }
                _ => {
                    open.clear();
                    conditions.fill(0);
                }
            }
            if matches!(directive.kind, DirectiveKind::Endif) {
                conditions.pop();
            }
        }
        if directives.peek().is_some_and(|next| next.start <= start) {
            continue;
        }
        if code.mark(index) == Mark::Open(Bracket::Round) {
            open.push(index);
        } else if code.mark(index) == Mark::Close(Bracket::Round)
            && let Some(start) = open.pop()
        {
            // `f(a` before an `#if`, and `, b)` in it: another side can close it too.
            if conditions.last().is_some_and(|&around| open.len() < around) {
                open.clear();
                conditions.fill(0);
            } else {
                closing[start] = index as u32;
            }
        }
    }
    closing
}

impl Replaced {
    /// The last call before these ones that depends on a guess.
    pub fn guess_before(&self, calls: &[usize]) -> Option<usize> {
        let first = calls.iter().min()?;
        let before = self.guesses.iter().filter(|guess| *guess < first);
        before.max().copied()
    }

    /// Adds the macros that probably have the same problem as these ones: those of the same
    /// function, or the same macro when it is not in a function.
    pub fn add_similar(&self, calls: &mut Vec<usize>, first: &Read) {
        let mut functions = Vec::new();
        let mut names = HashSet::default();
        for &call in calls.iter() {
            let mut declarations = first.declarations.list.iter();
            let function = declarations.find(|declaration| {
                declaration.body.is_some() && declaration.range.contains(&call)
            });
            match function {
                Some(function) => functions.push(function.range.clone()),
                None => names.extend(name_at(first, call)),
            }
        }
        let is_similar = |call: &usize| {
            functions.iter().any(|function| function.contains(call))
                || name_at(first, *call).is_some_and(|name| names.contains(&name))
        };
        let similar = self.calls.iter().map(|call| call.start).filter(is_similar);
        calls.extend(similar);
    }

    /// The offsets of the macros that give new problems, compared to the first reading.
    pub fn calls_with_problems(&self, problems: &[Problem], first: &[Problem]) -> Vec<usize> {
        let mut calls = Vec::new();
        for problem in problems {
            let (start, part) = self.text.part_at(problem.offset);
            if let Part::Same(original) = part {
                let offset = original + problem.offset - start;
                let is_known =
                    |known: &Problem| known.offset == offset && known.kind == problem.kind;
                if first.iter().any(is_known) {
                    continue;
                }
            }
            // The last macro before the problem, and all those in the skipped part.
            let end = problem.skipped.as_ref().map_or(start, |range| range.end);
            let (before, after) = self.text.split_at(problem.offset);
            let call = |part: &Part| match part {
                Part::Replaced { call, .. } => Some(self.calls[*call].start),
                Part::Same(_) => None,
            };
            calls.extend(before.iter().rev().find_map(|(_, part)| call(part)));
            let inside = after.iter().take_while(|&&(start, _)| start < end);
            calls.extend(inside.filter_map(|(_, part)| call(part)));
        }
        calls
    }
}

/// The word at an offset.
fn name_at<'s>(first: &Read<'s, '_>, offset: usize) -> Option<Cow<'s, [u8]>> {
    let tokens = first.tokens;
    let token = tokens.binary_search_by_key(&offset, Token::start).ok()?;
    Some(first.source.text(&tokens[token]))
}
