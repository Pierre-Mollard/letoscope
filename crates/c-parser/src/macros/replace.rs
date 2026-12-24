//! Replaces the macros in a file.

use std::cell::RefCell;
use std::ops::Range;

use super::Read;
use super::expand::Run;
use super::local::Local;
use super::lookup::Lookup;
use super::shape::Shape;
use super::text::{Context, Origin, Part, Piece, Text};
use crate::code::{Code, Shape as Bracket};
use crate::declaration::{DeclarationKind, Declarations};
use crate::directive::Directive;
use crate::hash::HashSet;
use crate::mark::Mark;
use crate::problem::Problem;
use crate::token::{Token, TokenKind};
use crate::uses::UseKind;

pub(super) struct Replacer<'l, 's, 'a> {
    code: Code<'s, 'a>,
    directives: &'s [Directive],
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
}

/// The file, once its macros are replaced.
#[derive(Default)]
pub(super) struct Replaced {
    pub text: Text,
    /// The offsets of each replaced macro, with its arguments.
    pub calls: Vec<Range<usize>>,
    /// The offsets of the macros that are not in the text, and how each one is used.
    pub names: Vec<(usize, UseKind)>,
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
            directives: &first.directives.list,
            local,
            lookup,
            declared,
            with_code,
            uses: uses
                .map(|used| (used.name.start(), used.kind, used.is_local))
                .collect(),
            too_long: RefCell::default(),
        }
    }

    pub fn is_too_long(&self, offset: usize) -> bool {
        self.too_long.borrow().contains(&offset)
    }

    /// Whether a macro has a definition.
    pub fn is_known(&self, name: &Token) -> bool {
        let text = self.code.source.text(name);
        let moment = self.local.moment(name.start());
        self.lookup.known(&text, Context::File, moment).is_some()
    }

    /// `None` when nothing has to be replaced. The macros at the `refused` offsets are kept.
    pub fn replace(&self, refused: &HashSet<usize>) -> Option<Replaced> {
        let code = self.code;
        let bytes = code.source.bytes();
        let mut replaced = Replaced::default();
        let mut directives = self.directives.iter().peekable();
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
            let is_candidate = token.kind == TokenKind::Word && !refused.contains(&token.start());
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
            || (self.declared.contains(&start) && !code.is_upper(index) && !is_tag)
            // A local variable.
            || used.is_some_and(|(_, _, is_local)| is_local)
        {
            return None;
        }
        let moment = self.local.moment(start);
        let known = self
            .lookup
            .known(&code.text(index), Context::File, moment)?;
        let shapes = || known.definitions.iter().map(|(_, summary)| summary.shape);
        let is_attribute = shapes().all(|shape| matches!(shape, Shape::Nothing | Shape::Attribute));
        let mut run = Run::new(&self.lookup, moment, None);
        run.has_content = self.with_code.contains(&start);
        let mut last = index;
        if known.has_parameters() {
            last = self.call_end(index)?;
            let mut input = self.pieces(index + 1..last + 1);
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
                None => code.is_macro_like(index),
            };
            if !can_be_attribute {
                return None;
            }
        } else if let Some(end) = self.call_end(index) {
            // `NAME(a)`, where `NAME` can be another name for a macro.
            last = end;
        }
        let pieces = self.pieces(index..last + 1);
        let Ok(mut items) = run.pieces(pieces, 0, 0) else {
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
        replaced.text.items(&items, call);
        let names = names.into_iter();
        replaced
            .names
            .extend(names.map(|(name, kind)| (code.tokens[name].start(), kind)));
        Some(last)
    }

    fn pieces(&self, range: Range<usize>) -> Vec<Piece<'l>> {
        let code = self.code;
        let pieces = code.significant(range).map(|index| Piece {
            kind: code.tokens[index].kind,
            mark: code.mark(index),
            text: code.text(index),
            origin: Origin::Original(index as u32),
            context: Context::File,
            hidden: 0,
        });
        pieces.collect()
    }

    /// The index of the parenthesis that closes the arguments after a name. `None` when there are
    /// no arguments, or a directive inside them.
    fn call_end(&self, name: usize) -> Option<usize> {
        let mut after = self.code.significant(name + 1..self.code.tokens.len());
        let close = self.closing[after.next()?] as usize;
        (close > 0).then_some(close)
    }
}

/// The index of the parenthesis that closes each open one, when no directive is between them.
fn closing(code: Code, directives: &[Directive]) -> Vec<u32> {
    let mut closing = vec![0; code.tokens.len()];
    let mut open = Vec::new();
    let mut directives = directives.iter().peekable();
    for index in code.significant(0..code.tokens.len()) {
        let start = code.tokens[index].start();
        while directives
            .next_if(|directive| directive.end <= start)
            .is_some()
        {
            open.clear();
        }
        if directives.peek().is_some_and(|next| next.start <= start) {
            continue;
        }
        if code.mark(index) == Mark::Open(Bracket::Round) {
            open.push(index);
        } else if code.mark(index) == Mark::Close(Bracket::Round)
            && let Some(start) = open.pop()
        {
            closing[start] = index as u32;
        }
    }
    closing
}

impl Replaced {
    /// The offsets of the macros that give new problems, compared to the first reading.
    pub fn calls_with_problems(&self, problems: &[Problem], first: &Declarations) -> Vec<usize> {
        let mut calls = Vec::new();
        for problem in problems {
            let (start, part) = self.text.part_at(problem.offset);
            if let Part::Same(original) = part {
                let offset = original + problem.offset - start;
                let is_known =
                    |known: &Problem| known.offset == offset && known.kind == problem.kind;
                if first.problems.iter().any(is_known) {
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
