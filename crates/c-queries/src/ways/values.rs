//! The variables that are read before they have a value, and those that nobody reads.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::tree::{LoopKind, Statement};
use super::{Function, Report};
use crate::late::is_late;

/// The variables that can have a value. A place that nothing reaches has all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Nowhere,
    /// Where they are declared.
    Given(HashSet<usize>),
}

impl State {
    fn join(&mut self, other: &Self) {
        match (&mut *self, other) {
            (_, Self::Nowhere) => {}
            (Self::Nowhere, _) => *self = other.clone(),
            (Self::Given(own), Self::Given(other)) => own.extend(other),
        }
    }

    fn give(&mut self, variable: usize) {
        if let Self::Given(own) = self {
            own.insert(variable);
        }
    }
}

/// What a word does with a variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    Read,
    /// `a = 1`
    Written,
    /// `a += 1`, `a++`
    Changed,
    /// Its address is taken, it goes to a macro, or it isn't clear.
    Given,
    /// `sizeof(a)`, `(void)a`
    Nothing,
}

pub struct Values<'f, 'w, 't> {
    function: &'f Function<'w, 't>,
    /// The variables that are followed, by the place where they are declared.
    followed: HashSet<usize>,
    /// The same, with their words.
    names: Vec<(usize, usize)>,
    labels: HashMap<String, State>,
    breaks: Vec<State>,
    continues: Vec<State>,
    /// Each word that reads a variable without a value.
    found: HashSet<usize>,
    /// The first time in a loop only says what its end gives to its start.
    is_first_time: bool,
}

impl<'f, 'w, 't> Values<'f, 'w, 't> {
    pub fn new(function: &'f Function<'w, 't>) -> Self {
        let mut followed = HashSet::new();
        function.body.each(&mut |one| {
            if let Statement::Simple(range) = one {
                followed.extend(function.plain_variables(range));
            }
        });
        let words = function.words;
        let names = followed
            .iter()
            .filter_map(|&one| Some((one, words.at(one)?)));
        Self {
            function,
            names: names.collect(),
            followed,
            labels: HashMap::new(),
            breaks: Vec::new(),
            continues: Vec::new(),
            found: HashSet::new(),
            is_first_time: false,
        }
    }

    /// Reports the variables that no way gives a value to, before they are read.
    pub fn read_too_early(mut self, reports: &mut Vec<Report>) {
        /// Each `goto` that goes back can need one more time.
        const MOST: usize = 8;
        if self.followed.is_empty() || self.function.has_computed_goto() {
            return;
        }
        for _ in 0..MOST {
            let before = self.labels.clone();
            self.found.clear();
            let mut state = State::Given(HashSet::new());
            self.statement(&self.function.body.clone(), &mut state);
            if before == self.labels {
                let words = self.function.words;
                let mut found: Vec<_> = self.found.into_iter().collect();
                found.sort();
                let mut known = HashSet::new();
                for at in found {
                    let name = words.string(at);
                    if known.insert(name.clone()) {
                        reports.push(Report::no_value(words.place(at), &name));
                    }
                }
                return;
            }
        }
    }

    fn statement(&mut self, one: &Statement, state: &mut State) {
        if is_late() {
            return;
        }
        match one {
            Statement::Empty(_) | Statement::Case { .. } | Statement::Default(_) => {}
            Statement::Block { list, .. } => {
                for one in list {
                    self.statement(one, state);
                }
            }
            Statement::Simple(range) => {
                self.words(range, state);
                // A `break` or a `continue` in a macro.
                if range
                    .clone()
                    .any(|at| self.function.effect_at(at).can_leave)
                {
                    let both = [self.breaks.last_mut(), self.continues.last_mut()];
                    both.into_iter().flatten().for_each(|last| last.join(state));
                }
                if self.function.is_last(range) {
                    *state = State::Nowhere;
                }
            }
            Statement::Assembly(range) => self.words(range, state),
            Statement::Return(_, range) => {
                self.words(range, state);
                *state = State::Nowhere;
            }
            Statement::Goto(_, label) => {
                if let Some(label) = label {
                    let label = self.function.words.string(*label);
                    self.labels
                        .entry(label)
                        .or_insert(State::Nowhere)
                        .join(state);
                }
                *state = State::Nowhere;
            }
            Statement::Label(at) => {
                let label = self.function.words.string(*at);
                if let Some(other) = self.labels.get(&label) {
                    state.join(other);
                }
            }
            Statement::Break(_) => {
                if let Some(last) = self.breaks.last_mut() {
                    last.join(state);
                }
                *state = State::Nowhere;
            }
            Statement::Continue(_) => {
                if let Some(last) = self.continues.last_mut() {
                    last.join(state);
                }
                *state = State::Nowhere;
            }
            Statement::If {
                at,
                test,
                then,
                other,
            } => {
                if self.function.words.is(*at, &["if"]) {
                    self.words(test, state);
                } else {
                    self.given_to_macro(&(*at..test.end), state);
                }
                let mut second = state.clone();
                self.statement(then, state);
                if let Some((_, other)) = other {
                    self.statement(other, &mut second);
                }
                state.join(&second);
            }
            Statement::Switch { value, body, .. } => {
                self.words(value, state);
                self.breaks.push(State::Nowhere);
                let entry = state.clone();
                // Each `case` starts from there.
                let mut inside = State::Nowhere;
                self.switch(body, &entry, &mut inside);
                let mut has_default = false;
                super::reach::each_case(body, &mut |one| {
                    has_default |= matches!(one, Statement::Default(_));
                });
                if has_default {
                    *state = State::Nowhere;
                }
                state.join(&inside);
                if let Some(last) = self.breaks.pop() {
                    state.join(&last);
                }
            }
            Statement::Loop {
                at,
                kind,
                test,
                body,
            } => {
                if *kind == LoopKind::Macro {
                    self.given_to_macro(&(*at..test.end), state);
                }
                let (first, test, step) = match kind {
                    LoopKind::Macro => (0..0, 0..0, 0..0),
                    LoopKind::For => self.function.parts_of_for(test),
                    _ => (0..0, test.clone(), 0..0),
                };
                self.words(&first, state);
                // What the end of the loop gives is there at its start too, from the second time.
                let was_first = self.is_first_time;
                // In the first time of a loop around it, nothing is said yet: once is enough, since what the end gives is
                // already in what comes after the loop. Twice would double the time for each loop that is inside another.
                let times = if was_first { 1 } else { 2 };
                for time in 0..times {
                    self.is_first_time = was_first || time == 0;
                    if *kind != LoopKind::Do {
                        // The first test is always done, at least its first part.
                        let words = self.function.words;
                        let is_whole = !test.clone().any(|at| words.is(at, &["&&", "||", "?"]));
                        self.is_first_time &= was_first || !is_whole;
                        self.words(&test, state);
                        self.is_first_time = was_first || time == 0;
                    }
                    let entry = state.clone();
                    self.breaks.push(State::Nowhere);
                    self.continues.push(State::Nowhere);
                    self.statement(body, state);
                    let breaks = self.breaks.pop().unwrap_or(State::Nowhere);
                    let continues = self.continues.pop().unwrap_or(State::Nowhere);
                    state.join(&continues);
                    if *kind == LoopKind::Do {
                        self.words(&test, state);
                    }
                    self.words(&step, state);
                    state.join(&entry);
                    state.join(&breaks);
                }
                self.is_first_time = was_first;
            }
        }
    }

    /// The body of a `switch`: `entry` is what is known at each `case`.
    fn switch(&mut self, body: &Statement, entry: &State, state: &mut State) {
        match body {
            Statement::Case { .. } | Statement::Default(_) => state.join(entry),
            Statement::Block { list, .. } => {
                for one in list {
                    self.switch(one, entry, state);
                }
            }
            // A `case` in another block: this is rare.
            Statement::If { .. } | Statement::Loop { .. } => {
                let mut has_case = false;
                super::reach::each_case(body, &mut |_| has_case = true);
                if has_case {
                    *state = State::Nowhere;
                }
                self.statement(body, state);
            }
            _ => self.statement(body, state),
        }
    }

    /// A macro can do anything with its arguments.
    fn given_to_macro(&mut self, range: &Range<usize>, state: &mut State) {
        for variable in range.clone().filter_map(|at| self.function.variable(at)) {
            state.give(variable);
        }
        for at in range.clone() {
            self.hidden_in(at, state);
        }
    }

    /// `CHECKPOINT(2)`, whose text has `op = ...`.
    fn hidden_in(&self, at: usize, state: &mut State) {
        let words = self.function.words;
        if self.function.is_hidden(at) {
            self.names.iter().for_each(|&(one, _)| state.give(one));
        }
        for one in self.function.macros_in(at..at + 1) {
            for &(variable, word) in &self.names {
                if self.function.can_use(&one, &words.string(word)) {
                    state.give(variable);
                }
            }
        }
    }

    fn words(&mut self, range: &Range<usize>, state: &mut State) {
        // `a = b + a`: `a` only has its value after the rest.
        let mut waiting: Vec<(usize, usize)> = Vec::new();
        for at in range.clone() {
            waiting.retain(|&(end, variable)| {
                if at >= end {
                    state.give(variable);
                }
                at < end
            });
            let Some(variable) = self.function.variable(at) else {
                self.hidden_in(at, state);
                continue;
            };
            if !self.followed.contains(&variable) {
                continue;
            }
            let is_declared = self.function.words.place(at).start == variable;
            if is_declared {
                if let State::Given(known) = state {
                    known.remove(&variable);
                }
                if self.function.words.is(at + 1, &["="]) {
                    waiting.push((self.function.end_of_value(at + 2, range.end), variable));
                }
                continue;
            }
            match self.function.use_at(at, range) {
                Use::Nothing => {}
                Use::Given => state.give(variable),
                Use::Written => {
                    waiting.push((self.function.end_of_value(at + 2, range.end), variable));
                }
                Use::Read | Use::Changed => {
                    if let State::Given(known) = state
                        && !self.is_first_time
                        && !known.contains(&variable)
                    {
                        self.found.insert(at);
                        // Once is enough.
                        state.give(variable);
                    }
                }
            }
        }
        for (_, variable) in waiting {
            state.give(variable);
        }
    }
}
