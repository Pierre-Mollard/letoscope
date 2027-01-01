//! Cuts a file into declarations, along all its compilation paths.
//!
//! An `#if` between two declarations is simple: each side is read on its own. An `#if` inside a
//! declaration gives several variants of it: each one is read to its end, then those that
//! declare the same thing are merged.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::Range;

use super::assumptions::Assumptions;
use super::classify::{Classifier, Found, Verdict};
use super::flow::{Flow, Fork, Place, Side, Step};
use super::node::Part;
use super::{Declaration, DeclarationKind, Declarations, Fragment};
use crate::code::{Bracket, Code, Shape};
use crate::condition::Condition;
use crate::directive::Directives;
use crate::hash::HashMap;
use crate::mark::Mark;
use crate::problem::{Problem, ProblemKind};
use crate::token::TokenKind;

/// Beyond this, the sides of the `#if` inside one declaration are not all followed.
const MAX_VARIANTS: usize = 64;

/// A declaration doesn't cross more `#if` than this, those between its braces excluded.
const MAX_CROSSED: usize = 200;

/// A list of hundreds of macros without any `;`, as a build can write it, is cut in declarations that all reach these limits.
/// After this number of them, the next ones have smaller limits: each `#if` would be crossed hundreds of times.
const MAX_TOO_LONG: usize = 20;
const FEW_VARIANTS: usize = 8;
const FEW_CROSSED: usize = 10;

/// Beyond this number of tests, the exact condition of a declaration is given up.
const MAX_CONDITION: usize = 200;

/// When a bracket is missing, the search for it goes to the end of the file. After this number of
/// failures, the file is not normal C, and the next searches stop after `SHORT_SEARCH` tokens.
const MAX_FAILED_SEARCHES: usize = 20;
const SHORT_SEARCH: usize = 1000;

pub(super) fn read(code: Code, directives: &Directives, flow: &Flow) -> Declarations {
    let mut reader = Reader {
        code,
        directives,
        flow,
        classifier: Classifier { code },
        found: Declarations::default(),
        arrivals: BTreeMap::new(),
        failed_searches: 0,
        too_long: 0,
    };
    reader.read();
    let mut found = reader.found;
    leave_out_other_paths(&mut found);
    found
        .list
        .sort_by_key(|declaration| (declaration.range.start, declaration.offset()));
    // Several variants can stop at the same place: only the longest skipped part is kept.
    found.problems.sort_by_key(|problem| {
        let end = problem.skipped.as_ref().map(|range| range.end);
        (problem.offset, problem.kind, Reverse(end))
    });
    found
        .problems
        .dedup_by_key(|problem| (problem.offset, problem.kind));
    found
}

/// `#ifdef A`, the head of a function, `#endif`, then its code: without `A`, nothing makes sense, and nobody compiles it. Once a
/// function is understood on one path, what the others see in its code says nothing.
fn leave_out_other_paths(found: &mut Declarations) {
    let has_wrong_end = |start: usize| {
        let mut problems = found.problems.iter();
        problems.any(|one| one.kind == ProblemKind::BraceNeverClosed && one.offset == start)
    };
    let with_code = found.list.iter().filter(|one| {
        use DeclarationKind::*;
        matches!(one.kind, Function | MacroUse)
    });
    let bodies = with_code.filter_map(|one| one.body.clone());
    let mut bodies: Vec<Range<usize>> = bodies.filter(|body| !has_wrong_end(body.start)).collect();
    bodies.sort_by_key(|body| (body.start, body.end));
    bodies.dedup();
    // They don't cross each other: the last one that starts before a place is the only one that can contain it.
    let around = |range: &Range<usize>| {
        let after = bodies.partition_point(|body| body.start <= range.start);
        let number = after.checked_sub(1)?;
        (range.end <= bodies[number].end).then_some(number)
    };
    let mut is_shared = vec![false; bodies.len()];
    found.problems.retain(|problem| {
        use ProblemKind::*;
        let is_other = matches!(
            problem.kind,
            NotUnderstood | StatementOutsideFunction | UnexpectedClosing
        );
        let body = problem.skipped.as_ref().filter(|_| is_other);
        let body = body.and_then(&around);
        if let Some(number) = body {
            is_shared[number] = true;
        }
        body.is_none()
    });
    if is_shared.contains(&true) {
        // `int a;` in this code is a variable of the function.
        found
            .list
            .retain(|one| around(&one.range).is_none_or(|number| !is_shared[number]));
    }
}

struct Reader<'s, 'a> {
    code: Code<'s, 'a>,
    directives: &'s Directives,
    flow: &'s Flow,
    classifier: Classifier<'s, 'a>,
    found: Declarations,
    /// The places left to read, in the order of the file: when a place is read, all the ways to
    /// reach it are known.
    arrivals: BTreeMap<(usize, Place), Arrival>,
    failed_searches: usize,
    /// How many declarations have too many `#if`.
    too_long: usize,
}

/// How the reading reached a place between two declarations.
#[derive(Default)]
struct Arrival {
    /// From the previous declaration, or from the start of a block: the condition that is not
    /// already given by the place itself.
    direct: Option<Condition>,
    /// From the end of the sides of an `#if`. A side is missing when a declaration starts in it
    /// and ends after it.
    sides: Vec<(usize, Condition)>,
}

/// A declaration being read, along one path.
#[derive(Clone)]
struct Variant {
    place: Place,
    parts: Vec<Part>,
    /// The number of parentheses and square brackets that are open.
    depth: usize,
    /// The number of those that were opened and closed.
    groups: usize,
    /// The number of `#if` inside the declaration.
    crossed: usize,
    /// The parentheses are known to be closed later.
    closes_later: bool,
    /// After the `=` of a variable.
    in_value: bool,
    /// The first place where another declaration seems to start: if this one can't be read, it
    /// may have swallowed the next ones.
    restart: Option<Place>,
    /// The sides chosen inside the declaration.
    choices: Vec<Condition>,
    assumptions: Assumptions,
}

/// The end of a variant.
struct Ending {
    /// Where the next declaration starts. `None` at the end of the file.
    after: Option<Place>,
    /// Offset of the end of the declaration.
    end: usize,
    found: Vec<Found>,
    choices: Condition,
}

struct ClosingBrace {
    index: usize,
    after: Place,
    /// False when it is only the most likely one.
    is_sure: bool,
}

impl<'s> Reader<'s, '_> {
    fn read(&mut self) {
        self.arrive(Place::START, Condition::Always);
        while let Some(((_, place), arrival)) = self.arrivals.pop_first() {
            let mut extra = self.extra_condition(place, arrival);
            if extra.size() > MAX_CONDITION {
                let offset = self.offset(place);
                self.problem(offset, ProblemKind::TooManyVariants, None);
                extra = Condition::Always;
            }
            match self.flow.step(place) {
                Some(Step::Token(_)) => self.declaration(place, extra),
                Some(Step::If(fork)) => {
                    // A side that the way here excludes can't be compiled after it.
                    let mut assumptions = Assumptions::default();
                    assumptions.add(&extra);
                    let blocks: Vec<_> = assumptions
                        .possible_sides(fork)
                        .iter()
                        .map(|side| side.block)
                        .collect();
                    for block in blocks {
                        self.arrive(Place::start_of(block), extra.clone());
                    }
                }
                None => {
                    if let Some((after, side)) = self.flow.exit(place) {
                        self.arrival(after).sides.push((side, extra));
                    }
                }
            }
        }
    }

    fn arrival(&mut self, place: Place) -> &mut Arrival {
        let key = (self.offset(place), place);
        self.arrivals.entry(key).or_default()
    }

    fn arrive(&mut self, place: Place, extra: Condition) {
        let arrival = self.arrival(place);
        arrival.direct = Some(match arrival.direct.take() {
            Some(other) => Condition::any([other, extra]),
            None => extra,
        });
    }

    /// The condition to add when only some of the sides of the previous `#if` lead here.
    fn extra_condition(&self, place: Place, arrival: Arrival) -> Condition {
        if arrival.sides.is_empty() || arrival.direct == Some(Condition::Always) {
            return arrival.direct.unwrap_or(Condition::Always);
        }
        let sides = self.flow.sides_before(place);
        let (_, first) = &arrival.sides[0];
        let is_complete = arrival.sides.len() == sides.len();
        if is_complete && arrival.sides.iter().all(|(_, extra)| extra == first) {
            return Condition::any([first.clone()].into_iter().chain(arrival.direct));
        }
        let from_sides = arrival
            .sides
            .into_iter()
            .map(|(side, extra)| Condition::all([sides[side].condition.clone(), extra]));
        Condition::any(from_sides.chain(arrival.direct))
    }

    /// Where a place is in the file. It always grows along a path.
    fn offset(&self, place: Place) -> usize {
        match self.flow.step(place) {
            Some(Step::Token(index)) => self.code.tokens[index].start(),
            Some(Step::If(fork)) => fork.start,
            None => self.flow.block_end(place.block),
        }
    }

    /// The offset of the end of the last code before a place.
    fn end_before(&self, place: Place) -> usize {
        let next = self.code.index_at(self.offset(place));
        let last = self.code.significant(0..next).next_back();
        last.map_or(0, |index| self.code.tokens[index].end())
    }

    /// `{ ... }`, when nothing is before it in the file: another one includes it after the head of a function, or in the values
    /// of a table. Gives what is after it, with its comma.
    fn fragment(&mut self, start: Place, base: &Condition) -> Option<Place> {
        let Some(Step::Token(open)) = self.flow.step(start) else {
            return None;
        };
        let is_first = self.found.list.is_empty()
            && self.found.problems.is_empty()
            && self.code.bracket(open) == Some(Bracket::Open(Shape::Curly));
        if !is_first {
            return None;
        }
        let mut assumptions = Assumptions::default();
        assumptions.add(base);
        let close = self.matching_brace(start, &assumptions)?;
        if !close.is_sure {
            return None;
        }
        // A statement ends with a semicolon, or has its own braces: `{ if (a) { b; } }`.
        let mut depth = 0;
        let inside = self.flow.first_path(start.after());
        let mut inside = inside.take_while(|&index| index != close.index);
        let is_code = inside.any(|index| {
            match self.code.bracket(index) {
                Some(Bracket::Open(Shape::Round | Shape::Square)) => depth += 1,
                Some(Bracket::Close(Shape::Round | Shape::Square)) => depth -= 1,
                _ => {}
            }
            depth == 0 && self.code.mark(index) == Mark::Semicolon
        });
        let tokens = self.code.tokens;
        self.found.fragments.push(Fragment {
            range: tokens[open].start()..tokens[close.index].end(),
            is_code,
        });
        let after = close.after;
        match self.flow.next(after) {
            Some((place, Step::Token(next))) if !is_code && self.code.is(next, ",") => {
                Some(place.after())
            }
            _ => Some(after),
        }
    }

    /// Reads one declaration along every path, and prepares the reading of what follows.
    fn declaration(&mut self, start: Place, extra: Condition) {
        let start_offset = self.offset(start);
        let base = Condition::all([self.directives.condition_at(start_offset), extra]);
        if let Some(after) = self.fragment(start, &base) {
            return self.arrive(after, Condition::Always);
        }
        let mut left = vec![Variant::new(start, &base)];
        let mut endings = Vec::new();
        let problems = self.found.problems.len();
        let (most, most_crossed) = match self.too_long < MAX_TOO_LONG {
            true => (MAX_VARIANTS, MAX_CROSSED),
            false => (FEW_VARIANTS, FEW_CROSSED),
        };
        while let Some(variant) = left.pop() {
            let can_fork = left.len() + endings.len() < most;
            endings.extend(self.follow(variant, &mut left, can_fork, most_crossed));
        }
        let mut problems = self.found.problems[problems..].iter();
        let is_too_long = problems.any(|one| one.kind == ProblemKind::TooManyVariants);
        self.too_long += usize::from(is_too_long);
        for ending in &endings {
            if let Some(after) = ending.after {
                self.arrive(after, Condition::Always);
            }
        }
        self.keep(start_offset, base, endings);
    }

    /// Reads until the end of the declaration, or until an `#if`: the variants for its sides are
    /// then added to `left`.
    fn follow(
        &mut self,
        mut now: Variant,
        left: &mut Vec<Variant>,
        can_fork: bool,
        most_crossed: usize,
    ) -> Option<Ending> {
        loop {
            match self.flow.next(now.place) {
                None => return Some(self.finish(&now, None)),
                Some((place, Step::If(fork))) if now.crossed >= most_crossed => {
                    let start = fork.start;
                    now.place = place;
                    return Some(self.give_up(&now, start, ProblemKind::TooManyVariants));
                }
                Some((_, Step::If(fork))) => {
                    let sides = self.possible_sides(&now, fork);
                    if let [side] = sides[..] {
                        now.enter(side, !side.is_absent);
                        continue;
                    }
                    if can_fork {
                        left.extend(sides.into_iter().rev().map(|side| {
                            let mut variant = now.clone();
                            variant.enter(side, true);
                            variant
                        }));
                        return None;
                    }
                    now.enter(sides[0], true);
                    let start = fork.start;
                    self.problem(start, ProblemKind::TooManyVariants, None);
                }
                Some((place, Step::Token(index))) => {
                    // The declaration is probably cut: what follows is not a part of it.
                    if now.restart.is_some() && now.parts.len() > self.search_limit() {
                        let start = self.start_of(&now, index);
                        return Some(self.give_up(&now, start, ProblemKind::NotUnderstood));
                    }
                    if self.ends_before(&now, place, index) {
                        return Some(self.finish(&now, Some(place)));
                    }
                    if now.restart.is_none() && self.seems_to_start(&now, index) {
                        now.restart = Some(place);
                    }
                    if let Some(ending) = self.token(&mut now, place, index) {
                        return Some(ending);
                    }
                }
            }
        }
    }

    /// Whether another declaration seems to start at this word: it is at the start of a line,
    /// after an empty line, a comment, a directive or a semicolon.
    fn seems_to_start(&self, now: &Variant, word: usize) -> bool {
        let tokens = self.code.tokens;
        let Some(last) = now.parts.last().map(|part| part.last()) else {
            return false;
        };
        let is_newline = |index: usize| tokens[index].kind == TokenKind::Newline;
        self.code.is_word(word)
            && is_newline(word - 1)
            && (self.code.is(last, ";")
                || (last..word - 1).filter(|&at| is_newline(at)).count() > 0)
    }

    /// The sides of an `#if` to follow in a declaration. There is always one.
    fn possible_sides<'f>(&self, now: &Variant, fork: &'f Fork) -> Vec<&'f Side> {
        let mut possible = now.assumptions.possible_sides(fork);
        // The value doesn't change what is declared: one side is enough.
        if now.in_value && !self.flow.has_semicolon(fork) {
            possible.truncate(1);
        }
        possible
    }

    /// Adds a token to the declaration. Gives the ending if it is the last one.
    fn token(&mut self, now: &mut Variant, place: Place, index: usize) -> Option<Ending> {
        use Bracket::*;
        now.place = place.after();
        match self.code.bracket(index) {
            Some(Open(Shape::Curly)) => return self.braces(now, place, index),
            Some(Open(_)) => now.depth += 1,
            Some(Close(shape)) => {
                if shape == Shape::Curly || now.depth == 0 {
                    let offset = self.code.tokens[index].start();
                    return Some(self.give_up(now, offset, ProblemKind::UnexpectedClosing));
                }
                now.depth -= 1;
                now.groups += usize::from(now.depth == 0);
            }
            None if self.code.mark(index) == Mark::Semicolon => return self.semicolon(now, index),
            None => now.in_value |= now.depth == 0 && self.code.is(index, "="),
        }
        now.parts.push(Part::Token(index));
        None
    }

    fn braces(&mut self, now: &mut Variant, place: Place, index: usize) -> Option<Ending> {
        let offset = self.code.tokens[index].start();
        if self.is_cpp_block(&now.parts) {
            return Some(self.give_up(now, offset, ProblemKind::NotUnderstood));
        }
        let Some(close) = self.matching_brace(place, &now.assumptions) else {
            now.place = self.flow.end();
            return Some(self.give_up(now, offset, ProblemKind::BraceNeverClosed));
        };
        if !close.is_sure {
            self.problem(offset, ProblemKind::BraceNeverClosed, None);
        }
        let braces = Part::Braces(index, close.index);
        let mut after = self.flow.first_path(close.after);
        // `int a[] { 1, 2 };`
        // Inside parentheses, all the parts would be read again for each brace: `M({1}, {2})`.
        let is_old_value = now.depth == 0
            && after
                .next()
                .is_some_and(|next| self.code.is_in(next, &[";", ","]))
            && self.classifier.is_old_value(&now.parts, braces);
        let is_last = now.depth == 0 && !is_old_value && self.classifier.is_last_brace(&now.parts);
        now.parts.push(braces);
        now.place = close.after;
        is_last.then(|| self.finish(now, Some(close.after)))
    }

    /// `extern "C"` belongs to C++, but it is sometimes left in C headers without any `#ifdef`.
    /// What it contains is normal C.
    fn is_cpp_block(&self, parts: &[Part]) -> bool {
        match parts {
            [Part::Token(word), Part::Token(string)] => {
                self.code.is(*word, "extern") && self.code.tokens[*string].kind == TokenKind::String
            }
            _ => false,
        }
    }

    fn semicolon(&mut self, now: &mut Variant, index: usize) -> Option<Ending> {
        if now.depth > 0 {
            // The arguments of a macro can be statements, but a parenthesis can also be missing:
            // it must not swallow the rest of the file.
            if !now.closes_later && !self.parentheses_close(now.place, now.depth) {
                let start = self.start_of(now, index);
                return Some(self.give_up(now, start, ProblemKind::NotUnderstood));
            }
            now.closes_later = true;
            now.parts.push(Part::Token(index));
            return None;
        }
        let is_old_style = now.groups > 0
            && self
                .classifier
                .old_style_head(&now.parts)
                .is_some_and(|head| {
                    head.names_are_typed && self.old_style_code_follows(now.place, &head.names)
                });
        now.parts.push(Part::Token(index));
        (!is_old_style).then(|| self.finish(now, Some(now.place)))
    }

    /// How many tokens to read before giving up.
    fn search_limit(&self) -> usize {
        if self.failed_searches < MAX_FAILED_SEARCHES {
            usize::MAX
        } else {
            SHORT_SEARCH
        }
    }

    /// Whether `depth` parentheses are closed after `place`, looking at the first side of each
    /// `#if` only.
    fn parentheses_close(&mut self, place: Place, depth: usize) -> bool {
        let is_closed = self.parentheses_close_within(self.search_limit(), place, depth);
        self.failed_searches += usize::from(!is_closed);
        is_closed
    }

    fn parentheses_close_within(&self, limit: usize, place: Place, mut depth: usize) -> bool {
        use Bracket::*;
        let mut braces = 0usize;
        for index in self.flow.first_path(place).take(limit) {
            match self.code.bracket(index) {
                Some(Open(Shape::Curly)) => braces += 1,
                Some(Close(Shape::Curly)) if braces == 0 => return false,
                Some(Close(Shape::Curly)) => braces -= 1,
                Some(Open(_)) => depth += 1,
                Some(Close(_)) if depth == 1 => return braces == 0,
                Some(Close(_)) => depth -= 1,
                None => {}
            }
        }
        false
    }

    /// Whether `FOO(a)`, written without a semicolon, ends before the word at `place`.
    fn ends_before(&self, now: &Variant, place: Place, word: usize) -> bool {
        if now.depth > 0 || now.groups != 1 || !self.code.is_word(word) {
            return false;
        }
        let Some(&Part::Token(close)) = now.parts.last() else {
            return false;
        };
        let line = |index: usize| {
            let start = self.code.tokens[index].start();
            self.code.source.position(start).line
        };
        if self.code.bracket(close) != Some(Bracket::Close(Shape::Round))
            || line(word) == line(close)
        {
            return false;
        }
        // `foo MACRO(a)`, then `static` on the next line.
        if self.code.is_in(word, &["static", "extern", "typedef"])
            && self.classifier.ends_with_macro(&now.parts)
        {
            return true;
        }
        if !self.classifier.is_lone_macro(&now.parts) {
            return false;
        }
        match self.classifier.old_style_head(&now.parts) {
            Some(head) => !self.old_style_code_follows(place, &head.names),
            None => true,
        }
    }

    /// Whether `place` has the types of the arguments of an old function, then its code:
    /// `int a; char *b; {`. Only the first side of each `#if` is looked at.
    fn old_style_code_follows(&self, place: Place, names: &[String]) -> bool {
        // Since the last semicolon.
        let mut has_name = false;
        let mut last = None;
        let mut is_empty = true;
        let is_upper = |word: Option<usize>| word.is_some_and(|word| self.code.is_upper(word));
        // `struct { int a; } *b;`
        let mut after_tag = false;
        let mut braces = 0usize;
        for index in self.flow.first_path(place).take(1000) {
            let text = self.code.text(index);
            if braces > 0 {
                match &*text {
                    b"{" => braces += 1,
                    b"}" => braces -= 1,
                    _ => {}
                }
                continue;
            }
            after_tag |= self.code.mark(index) == Mark::Tag;
            match &*text {
                b"{" if after_tag => braces = 1,
                b"{" => return is_empty,
                b"}" | b"=" => return false,
                // `NAME;`: a macro for some of the arguments.
                b";" if !has_name && !is_upper(last) => return false,
                b";" => {
                    has_name = false;
                    is_empty = true;
                    after_tag = false;
                    last = None;
                }
                _ => {
                    has_name |= names.iter().any(|name| *name.as_bytes() == *text);
                    last = is_empty.then_some(index);
                    is_empty = false;
                }
            }
        }
        false
    }

    /// Finds the end of the braces that open at `start`. Along one path only: the others are
    /// supposed to have the same braces in total. When it doesn't work, tries another path.
    fn matching_brace(&mut self, start: Place, assumptions: &Assumptions) -> Option<ClosingBrace> {
        let mut most_likely = None;
        for prefer_last in [false, true] {
            let mut assumptions = assumptions.clone();
            let mut place = start;
            let mut depth = 0usize;
            while let Some((here, step)) = self.flow.next(place) {
                place = here.after();
                let index = match step {
                    Step::Token(index) => index,
                    Step::If(fork) => {
                        let allowed = |side: &&Side| assumptions.allow(&side.condition);
                        let mut sides = fork.sides.iter();
                        let side = if prefer_last {
                            sides.rfind(allowed)
                        } else {
                            sides.find(allowed)
                        };
                        let side = side.unwrap_or(&fork.sides[0]);
                        place = Place::start_of(side.block);
                        assumptions.add(&side.condition);
                        continue;
                    }
                };
                match self.code.bracket(index) {
                    Some(Bracket::Open(Shape::Curly)) => depth += 1,
                    Some(Bracket::Close(Shape::Curly)) => {
                        depth -= 1;
                        let is_sure = depth == 0;
                        let brace = || ClosingBrace {
                            index,
                            after: place,
                            is_sure,
                        };
                        if is_sure {
                            return Some(brace());
                        }
                        // Outside the functions, a closing brace is nearly always at the start
                        // of its line.
                        if most_likely.is_none() && self.is_at_line_start(index) {
                            most_likely = Some(brace());
                            if self.failed_searches >= MAX_FAILED_SEARCHES {
                                return most_likely;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        self.failed_searches += 1;
        most_likely
    }

    fn is_at_line_start(&self, index: usize) -> bool {
        let start = self.code.tokens[index].start();
        self.code.source.position(start).column == 1
    }

    /// The offset of the first token of the declaration, `token` if there is nothing before it.
    fn start_of(&self, now: &Variant, token: usize) -> usize {
        let first = now.parts.first().map_or(token, |part| part.first());
        self.code.tokens[first].start()
    }

    fn problem(&mut self, offset: usize, kind: ProblemKind, skipped: Option<(usize, usize)>) {
        self.found.problems.push(Problem {
            offset,
            kind,
            skipped: skipped.map(|(start, end)| start..end),
        });
    }

    /// Reports a problem, and leaves out the declaration up to the current place, or up to the
    /// next declaration.
    fn give_up(&mut self, now: &Variant, offset: usize, kind: ProblemKind) -> Ending {
        let start = match now.parts.first() {
            Some(part) => self.code.tokens[part.first()].start().min(offset),
            None => offset,
        };
        let after = now.restart.unwrap_or(now.place);
        self.failed_searches += usize::from(now.depth > 0);
        self.problem(offset, kind, Some((start, self.end_before(after))));
        now.ending(Some(after))
    }

    /// The declaration is complete: finds what it declares.
    fn finish(&mut self, now: &Variant, after: Option<Place>) -> Ending {
        let mut ending = now.ending(after);
        let (Some(first), Some(last)) = (now.parts.first(), now.parts.last()) else {
            return ending;
        };
        let start = self.code.tokens[first.first()].start();
        ending.end = self.code.tokens[last.last()].end();
        let kind = match self.classifier.classify(&now.parts) {
            Verdict::Found(found) => {
                ending.found = found;
                return ending;
            }
            Verdict::Statement => ProblemKind::StatementOutsideFunction,
            Verdict::NotUnderstood => ProblemKind::NotUnderstood,
        };
        if let Some(restart) = now.restart {
            ending.after = Some(restart);
            ending.end = self.end_before(restart);
            self.failed_searches += usize::from(now.depth > 0);
        }
        self.problem(start, kind, Some((start, ending.end)));
        ending
    }

    /// Adds what the variants of a declaration declare, merged when it is the same.
    fn keep(&mut self, start: usize, base: Condition, endings: Vec<Ending>) {
        struct Merged {
            found: Found,
            end: usize,
            choices: Vec<Condition>,
        }
        let variants = endings.len();
        let mut merged: Vec<Merged> = Vec::new();
        for ending in endings {
            for found in ending.found {
                let choices = ending.choices.clone();
                match merged.iter_mut().find(|other| other.found == found) {
                    Some(same) => {
                        same.end = same.end.max(ending.end);
                        same.choices.push(choices);
                    }
                    None => merged.push(Merged {
                        found,
                        end: ending.end,
                        choices: vec![choices],
                    }),
                }
            }
        }
        let tokens = self.code.tokens;
        for Merged {
            found,
            end,
            choices,
        } in merged
        {
            let condition = if choices.len() == variants {
                base.clone()
            } else {
                Condition::all([base.clone(), Condition::any(choices)])
            };
            if let Some((open, close)) = found.body
                && matches!(found.kind, DeclarationKind::Struct | DeclarationKind::Union)
            {
                self.inner_types(open, close, &condition);
            }
            if let Some((open, close)) = found.body
                && matches!(
                    found.kind,
                    DeclarationKind::Struct | DeclarationKind::Union | DeclarationKind::Enum
                )
            {
                let is_enum = found.kind == DeclarationKind::Enum;
                for name in self.classifier.enum_values(open, close, is_enum) {
                    self.enum_value(name, open, &condition);
                }
            }
            self.found.list.push(Declaration {
                full_name: None,
                kind: found.kind,
                name: found.name.map(|index| tokens[index]),
                defined: found.defined,
                is_static: found.is_static,
                is_weak: found.attributes.is_weak,
                alias: found.attributes.alias,
                condition,
                range: start..end,
                body: found
                    .body
                    .map(|(open, close)| tokens[open].start()..tokens[close].end()),
                text: found.text,
            });
        }
    }

    /// In C, a type with a name defined inside a struct is visible everywhere.
    fn inner_types(&mut self, open: usize, close: usize, around: &Condition) {
        let tokens = self.code.tokens;
        let types = self.classifier.named_types(open + 1..close);
        if types.is_empty() {
            return;
        }
        let closings = self.closings(open + 1..close);
        for inner in types {
            let start = tokens[inner.keyword].start();
            let condition = self.inner_condition(start, open, around);
            let end = tokens[*closings.get(&inner.open).unwrap_or(&close)].end();
            self.found.list.push(Declaration {
                full_name: None,
                kind: self
                    .classifier
                    .type_kind(inner.keyword)
                    .expect("a type starts with its keyword"),
                name: Some(tokens[inner.name]),
                defined: true,
                is_static: false,
                is_weak: false,
                alias: None,
                condition,
                range: start..end,
                body: Some(tokens[inner.open].start()..end),
                text: vec![inner.keyword, inner.name],
            });
        }
    }

    fn enum_value(&mut self, name: usize, open: usize, around: &Condition) {
        let token = self.code.tokens[name];
        self.found.list.push(Declaration {
            full_name: None,
            kind: DeclarationKind::EnumValue,
            name: Some(token),
            defined: true,
            is_static: false,
            is_weak: false,
            alias: None,
            condition: self.inner_condition(token.start(), open, around),
            range: token.start()..token.end(),
            body: None,
            text: vec![name],
        });
    }

    /// The condition of something inside the braces of a type, which has the condition `around`.
    fn inner_condition(&self, offset: usize, open: usize, around: &Condition) -> Condition {
        let branch_at = |offset| self.directives.branch_at(offset);
        if branch_at(offset) == branch_at(self.code.tokens[open].start()) {
            around.clone()
        } else {
            self.directives.condition_at(offset)
        }
    }

    /// The brace that closes each one in a part of the file. The sides of each `#if` are not
    /// separated.
    fn closings(&self, range: Range<usize>) -> HashMap<usize, usize> {
        let mut open = Vec::new();
        let mut closings = HashMap::default();
        for index in range {
            match self.code.bracket(index) {
                Some(Bracket::Open(Shape::Curly)) => open.push(index),
                Some(Bracket::Close(Shape::Curly)) => {
                    if let Some(open) = open.pop() {
                        closings.insert(open, index);
                    }
                }
                _ => {}
            }
        }
        closings
    }
}

impl Variant {
    fn new(place: Place, condition: &Condition) -> Self {
        let mut assumptions = Assumptions::default();
        assumptions.add(condition);
        Self {
            place,
            parts: Vec::new(),
            depth: 0,
            groups: 0,
            crossed: 0,
            closes_later: false,
            in_value: false,
            restart: None,
            choices: Vec::new(),
            assumptions,
        }
    }

    /// Continues in one side of an `#if`.
    fn enter(&mut self, side: &Side, is_choice: bool) {
        self.place = Place::start_of(side.block);
        self.crossed += 1;
        if is_choice && !self.assumptions.include(&side.condition) {
            self.choices.push(side.condition.clone());
            self.assumptions.add(&side.condition);
        }
    }

    /// Its end, before anything is found in it.
    fn ending(&self, after: Option<Place>) -> Ending {
        Ending {
            after,
            end: 0,
            found: Vec::new(),
            choices: Condition::all(self.choices.iter().cloned()),
        }
    }
}
