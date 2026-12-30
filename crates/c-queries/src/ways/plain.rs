//! What is wrong in a statement, without following the values.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::reach::{Reach, Reacher, each_case};
use super::tree::{LoopKind, Statement};
use super::values::Use;
use super::{Function, NUMBERS, Report};
use crate::error::{DiagnosticKind, Fix};

/// What a function gives back.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Result {
    Nothing,
    Value,
    /// Only a macro says it.
    Unknown,
}

pub fn check(function: &Function, reports: &mut Vec<Report>) {
    let mut checker = Checker { function, reports };
    checker.end();
    checker.places(&function.body, false, false);
    checker.labels();
    checker.tests();
    checker.cases();
    checker.indentation(&function.body);
    checker.useless();
    checker.declared_twice();
    checker.only_written();
    if function.is_only_called {
        checker.parameters();
    }
}

struct Checker<'f, 'w, 't, 'r> {
    function: &'f Function<'w, 't>,
    reports: &'r mut Vec<Report>,
}

impl Checker<'_, '_, '_, '_> {
    fn add(&mut self, range: Range<usize>, kind: DiagnosticKind, message: String) {
        self.reports.push(Report::new(range, kind, message));
    }

    fn result(&self) -> Result {
        let words = self.function.words;
        let before = self.function.head.start..self.function.name;
        // `__attribute__((...))`, or a macro that gives the type.
        let mut plain = Vec::new();
        let mut at = before.start;
        while at < before.end {
            if words.is(at, &["(", "[", "{"]) {
                let is_attribute = at > before.start
                    && words.is(at - 1, &["__attribute__", "__attribute", "__declspec", "["]);
                let is_first = at == before.start && words.is(at, &["["]);
                if !is_attribute && !is_first {
                    return Result::Unknown;
                }
                at = words.pair(at).unwrap_or(at);
            } else {
                plain.push(at);
            }
            at += 1;
        }
        let has = |texts: &[&str]| plain.iter().any(|&at| words.is(at, texts));
        if has(&["*"]) || has(&NUMBERS) || has(&["struct", "union", "enum"]) {
            Result::Value
        } else if has(&["void"]) {
            Result::Nothing
        } else {
            Result::Unknown
        }
    }

    /// The `return`s, and the last brace.
    fn end(&mut self) {
        let function = self.function;
        let words = function.words;
        let result = self.result();
        let mut bad = Vec::new();
        function.body.each(&mut |one| {
            let Statement::Return(at, value) = one else {
                return;
            };
            if value.is_empty() && result == Result::Value {
                bad.push((
                    words.place(*at),
                    "this function must give a value".to_owned(),
                ));
            }
            // `return stop();` is there in many projects.
            let is_plain = value
                .clone()
                .all(|at| !words.is_word(at) || function.is_local(at));
            if !value.is_empty() && result == Result::Nothing && is_plain {
                let message = "this function gives nothing".to_owned();
                bad.push((words.places(value), message));
            }
        });
        for (range, message) in bad {
            self.add(range, DiagnosticKind::ReturnValue, message);
        }
        let is_main = words.is(function.name, &["main"]);
        let own = (function.effect)(&words.string(function.name));
        if result == Result::Value
            && !is_main
            && !own.never_returns
            && Reacher::new(function).end() == Reach::Yes
        {
            let last = words.place(words.len() - 1);
            let message = "the end is reached without a `return`".to_owned();
            self.add(last, DiagnosticKind::MissingReturn, message);
        }
    }

    /// `break`, `continue` and `case` where they can't be.
    fn places(&mut self, one: &Statement, in_loop: bool, in_switch: bool) {
        let words = self.function.words;
        let mut add = |at: usize, what: &str| {
            let message = format!("this `{}` is outside of a {what}", words.string(at));
            self.reports.push(Report::new(
                words.place(at),
                DiagnosticKind::Misplaced,
                message,
            ));
        };
        match one {
            Statement::Break(at) if !in_loop && !in_switch => add(*at, "loop or a `switch`"),
            Statement::Continue(at) if !in_loop => add(*at, "loop"),
            Statement::Case { at, .. } | Statement::Default(at) if !in_switch => {
                add(*at, "`switch`");
            }
            Statement::Block { list, .. } => {
                for one in list {
                    self.places(one, in_loop, in_switch);
                }
            }
            Statement::If { then, other, .. } => {
                self.places(then, in_loop, in_switch);
                if let Some((_, other)) = other {
                    self.places(other, in_loop, in_switch);
                }
            }
            Statement::Loop { body, .. } => self.places(body, true, in_switch),
            Statement::Switch { body, .. } => self.places(body, in_loop, true),
            _ => {}
        }
    }

    fn labels(&mut self) {
        let words = self.function.words;
        let mut known: HashMap<String, usize> = HashMap::new();
        let mut wanted = Vec::new();
        let mut again = Vec::new();
        self.function.body.each(&mut |one| match one {
            Statement::Label(at) => {
                if let Some(first) = known.insert(words.string(*at), *at) {
                    again.push((*at, first));
                }
            }
            Statement::Goto(_, Some(at)) => wanted.push(*at),
            _ => {}
        });
        for (at, first) in again {
            let message = format!("the label `{}` is already there", words.string(at));
            self.twice(at, first, message);
        }
        let macros = match wanted.is_empty() {
            true => Vec::new(),
            false => self.function.macros_in(0..words.len()),
        };
        for at in wanted {
            let name = words.string(at);
            // A macro can make it: `goto LABEL(a)`, or `END_LABEL(out)`.
            let is_hidden = macros.iter().any(|one| self.function.can_use(one, &name));
            let is_written = is_hidden
                || (0..words.len()).any(|other| {
                    other != at
                        && words.raw(other) == name.as_bytes()
                        && !words.is(other - 1, &["goto"])
                });
            if !known.contains_key(&name) && !is_written && !(self.function.effect)(&name).is_macro
            {
                let message = format!("there is no label `{name}` in this function");
                self.add(words.place(at), DiagnosticKind::UnknownLabel, message);
            }
        }
    }

    fn twice(&mut self, at: usize, first: usize, message: String) {
        let words = self.function.words;
        let mut report = Report::new(words.place(at), DiagnosticKind::Repeated, message);
        report.other = Some((words.place(first), "the first one is here".to_owned()));
        self.reports.push(report);
    }

    /// `if (a = b)`, and `if (a);`.
    fn tests(&mut self) {
        let function = self.function;
        let words = function.words;
        let mut found = Vec::new();
        function.body.each(&mut |one| {
            let (test, body) = match one {
                Statement::If {
                    test, then, other, ..
                } => (test.clone(), then.as_ref().filter_empty(other.is_none())),
                Statement::Loop {
                    kind: LoopKind::For,
                    test,
                    body,
                    ..
                } => (function.parts_of_for(test).1, body.as_ref().filter_empty(true)),
                Statement::Loop {
                    kind: LoopKind::While,
                    test,
                    body,
                    ..
                } => (test.clone(), body.as_ref().filter_empty(true)),
                Statement::Loop {
                    kind: LoopKind::Do,
                    test,
                    ..
                } => (test.clone(), None),
                _ => return,
            };
            // `if (int a = f(); a > 1)`, or `if (int a = f())`: only what is after the declaration is a test.
            let is_new = |at: usize| function.variable(at) == Some(words.place(at).start);
            let is_end = |&at: &usize| words.is(at, &[";"]) && function.is_first_level(at, &test);
            let test = match test.clone().find(is_end) {
                Some(end) => end + 1..test.end,
                None if test.clone().any(is_new) => return,
                None => test,
            };
            let mut at = test.start;
            while at < test.end {
                if words.is(at, &["(", "[", "{"]) {
                    at = words.pair(at).unwrap_or(at);
                } else if words.is(at, &["="]) {
                    let range = words.places(&test);
                    let message = "this gives a value, and doesn't compare. With one more pair of parentheses, it is clear that it is wanted".to_owned();
                    let mut report = Report::new(range, DiagnosticKind::AssignedTest, message);
                    let place = words.place(at);
                    report.fix = Some(Fix {
                        title: "compare with `==`".into(),
                        edits: vec![(place, "==".into())],
                    });
                    // `if (a = b, a > c)`
                    if !test.clone().any(|at| words.is(at, &[","]) && function.is_first_level(at, &test)) {
                        found.push(report);
                    }
                    break;
                }
                at += 1;
            }
            // `while (a);` alone is often wanted.
            if let Some(end) = body
                && words.is_same_line(end - 1, end)
                && (matches!(one, Statement::If { .. }) || words.is(end + 1, &["{"]))
            {
                let message = "this `;` is all that depends on the test".to_owned();
                found.push(Report::new(
                    words.place(end),
                    DiagnosticKind::EmptyBody,
                    message,
                ));
            }
        });
        self.reports.append(&mut found);
    }

    fn cases(&mut self) {
        let words = self.function.words;
        let mut found = Vec::new();
        self.function.body.each(&mut |one| {
            let Statement::Switch { body, .. } = one else {
                return;
            };
            let mut known: HashMap<String, usize> = HashMap::new();
            each_case(body, &mut |one| {
                let (at, value) = match one {
                    Statement::Case { at, value } => (*at, value.clone()),
                    Statement::Default(at) => (*at, *at..*at + 1),
                    _ => return,
                };
                let number = Some(&value).filter(|value| value.len() == 1);
                let number = number.and_then(|value| number_of(words.raw(value.start)));
                let shown = words.joined(value);
                let key = number.map_or(shown.clone(), |number| number.to_string());
                if let Some(first) = known.insert(key, at) {
                    found.push((at, first, shown));
                }
            });
        });
        for (at, first, shown) in found {
            let message = format!("this `switch` already has `{shown}`");
            self.twice(at, first, message);
        }
    }

    /// The statement after the only one of an `if` looks as if it was in it too.
    fn indentation(&mut self, one: &Statement) {
        let words = self.function.words;
        let mut found = Vec::new();
        one.each(&mut |one| {
            let Statement::Block { list, .. } = one else {
                return;
            };
            for (one, next) in list.iter().zip(list.iter().skip(1)) {
                let (mut guard, mut last) = (one.start(), one);
                loop {
                    let (own, inside) = match last {
                        Statement::If {
                            other: Some((own, other)),
                            ..
                        } => (*own, other),
                        Statement::If { at, then, .. } => (*at, then),
                        Statement::Loop {
                            at,
                            kind: LoopKind::For | LoopKind::While,
                            body,
                            ..
                        } => (*at, body),
                        _ => break,
                    };
                    guard = own;
                    last = inside;
                }
                let is_plain = |one: &Statement| {
                    !matches!(
                        one,
                        Statement::Block { .. }
                            | Statement::Empty(_)
                            | Statement::Label(_)
                            | Statement::Case { .. }
                            | Statement::Default(_)
                    )
                };
                if last == one || !is_plain(last) || !is_plain(next) {
                    continue;
                }
                let place = |at: usize| words.place(at).start;
                // A comment, or an empty line, says that something else starts.
                let first = next.start();
                let before = words.place(first.saturating_sub(1)).end..words.place(first).start;
                let lines = words.text()[before]
                    .iter()
                    .filter(|byte| **byte == b'\n')
                    .count();
                if lines != 1 {
                    continue;
                }
                let (guard, body, next) = (place(guard), place(last.start()), place(next.start()));
                let text = words.text();
                let between = &text[guard..next];
                let has_directive = between
                    .split(|byte| *byte == b'\n')
                    .any(|line| line.trim_ascii_start().starts_with(b"#"));
                let (Some(own), Some(same)) = (indent(text, body), indent(text, next)) else {
                    continue;
                };
                let of_guard = line_indent(text, guard);
                if own == same
                    && own.len() > of_guard.len()
                    && own.starts_with(of_guard)
                    && !has_directive
                {
                    found.push((next, guard));
                }
            }
        });
        for (next, guard) in found {
            let word = |at: usize| {
                let word = words.at(at).unwrap_or_default();
                (words.place(word), words.string(word))
            };
            let (guard, name) = word(guard);
            let message = format!("this is not in the `{name}` above, that has no braces");
            let mut report = Report::new(word(next).0, DiagnosticKind::Indentation, message);
            report.other = Some((guard, "the one above".to_owned()));
            self.reports.push(report);
        }
    }

    /// `a == b;`
    fn useless(&mut self) {
        const OPERATORS: [&str; 14] = [
            "==", "!=", "<=", ">=", "<", ">", "+", "-", "/", "%", "|", "^", "<<", ">>",
        ];
        const ACTS: [&str; 17] = [
            "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "++", "--", "?",
            "&&", "||", ",",
        ];
        let function = self.function;
        let words = function.words;
        let mut found = Vec::new();
        function.body.each(&mut |one| {
            let Statement::Simple(range) = one else {
                return;
            };
            // `a;` alone is written for the parameters that nothing uses.
            let mut has_operator = false;
            let mut at = range.start;
            let mut before: Option<usize> = None;
            while at < range.end {
                if words.is(at, &ACTS) {
                    return;
                }
                if words.is(at, &["(", "[", "{"]) {
                    let close = words.pair(at).unwrap_or(at);
                    if (at..close).any(|at| words.is(at, &ACTS[..13])) {
                        return;
                    }
                    at = close;
                } else if words.is_word(at) {
                    let effect = function.effect_at(at);
                    // A declaration, or a macro.
                    let is_strange = effect.is_macro || effect.is_unknown && !function.is_local(at);
                    if is_strange || before.is_some_and(|before| words.is_word(before)) {
                        return;
                    }
                }
                has_operator |= words.is(at, &OPERATORS);
                before = Some(at);
                at += 1;
            }
            if has_operator {
                found.push(words.places(range));
            }
        });
        for range in found {
            let message = "this does nothing: its value goes nowhere".to_owned();
            self.add(range, DiagnosticKind::DoesNothing, message);
        }
    }

    /// The same local variable, twice in the same block.
    fn declared_twice(&mut self) {
        let function = self.function;
        let words = function.words;
        let declared: HashSet<usize> = function
            .locals
            .names
            .iter()
            .flat_map(|one| one.declared.iter().copied())
            .collect();
        let mut known: HashMap<(usize, &[u8]), usize> = HashMap::new();
        let mut open = Vec::new();
        let mut found = Vec::new();
        let body = function.head.end;
        // `#define push(a, b) push(a)`: some parameters are not there.
        let has_parameters = !(function.effect)(&words.string(function.name)).is_macro;
        for at in 0..words.len() {
            if words.is(at, &["(", "[", "{"]) {
                open.push(at);
            } else if words.is(at, &[")", "]", "}"]) {
                open.pop();
            }
            if !words.is_word(at) || !declared.contains(&words.place(at).start) {
                continue;
            }
            let Some(&around) = open.last() else { continue };
            let is_tag = words.is(at.wrapping_sub(1), &["struct", "union", "enum", "goto"]);
            // Its parameters are in the same block as its variables.
            let scope = if around < body && open.len() == 1 {
                body
            } else {
                around
            };
            let is_out = around < body && !has_parameters;
            if is_tag || is_out || words.is(at + 1, &[":", "("]) || !words.is(scope, &["{"]) {
                continue;
            }
            if let Some(first) = known.insert((scope, words.raw(at)), at) {
                found.push((at, first));
            }
        }
        for (at, first) in found {
            let message = format!("`{}` is already declared in this block", words.string(at));
            self.twice(at, first, message);
        }
    }

    /// The parameters that nothing uses. When the address of the function goes somewhere, what calls it decides them.
    fn parameters(&mut self) {
        let function = self.function;
        let words = function.words;
        let Statement::Block { range: body, list } = &function.body else {
            return;
        };
        // One that does nothing yet, or no more.
        let does_nothing = match &list[..] {
            [] => true,
            [Statement::Return(_, value)] => value.len() < 3,
            _ => false,
        };
        let open = function.name + 1;
        let Some(close) = words.pair(open).filter(|_| !does_nothing) else {
            return;
        };
        // `int f(a) int a; { }`
        if close + 1 != body.start || function.has_hidden() {
            return;
        }
        let macros = function.macros_in(body.clone());
        for at in open + 1..close {
            let is_declared = function.variable(at) == Some(words.place(at).start);
            // `int a UNUSED`
            let is_first_level = function.is_first_level(at, &(open + 1..close));
            if !is_declared || !is_first_level || !words.is(at + 1, &[",", ")", "["]) {
                continue;
            }
            let name = words.string(at);
            let is_used = (open + 1..words.len())
                .any(|other| other != at && words.raw(other) == name.as_bytes());
            let first = (open..at)
                .rev()
                .find(|&at| words.is(at, &[",", "("]))
                .unwrap_or(open);
            let is_marked = (first..at).any(|at| function.effect_at(at).is_macro);
            if !is_used && !is_marked && !macros.iter().any(|one| function.can_use(one, &name)) {
                let message = format!("nothing uses the parameter `{name}`");
                let mut report =
                    Report::new(words.place(at), DiagnosticKind::UnusedParameter, message);
                report.is_for_all = true;
                self.reports.push(report);
            }
        }
    }

    /// The variables that receive values, and that nothing reads.
    fn only_written(&mut self) {
        let function = self.function;
        let words = function.words;
        // What each variable of a plain declaration becomes.
        let mut variables: HashMap<usize, (usize, usize, bool)> = HashMap::new();
        let mut ranges: Vec<Range<usize>> = Vec::new();
        function.body.each(&mut |one| match one {
            Statement::Simple(range) => {
                for start in function.plain_variables(range) {
                    if let Some(at) = words.at(start) {
                        variables.insert(start, (at, 0, false));
                    }
                }
                ranges.push(range.clone());
            }
            Statement::Loop {
                kind: LoopKind::For,
                test,
                ..
            } => {
                let (first, _, step) = function.parts_of_for(test);
                ranges.extend([first, step]);
            }
            _ => {}
        });
        if variables.is_empty() || function.has_hidden() {
            return;
        }
        for at in 0..words.len() {
            let Some(start) = function.variable(at) else {
                continue;
            };
            let Some(variable) = variables.get_mut(&start) else {
                continue;
            };
            if variable.0 == at {
                continue;
            }
            let range = ranges.iter().find(|range| range.contains(&at));
            let is_written = range.is_some_and(|range| {
                // Its value isn't used by something around it.
                let is_first = at == range.start
                    || words.is(at - 1, &[","]) && function.is_first_level(at, range);
                let is_step = at + 2 == range.end;
                match function.use_at(at, range) {
                    Use::Written => is_first,
                    Use::Changed => is_first && !is_step || is_step && range.len() == 2,
                    _ => false,
                }
            });
            variable.1 += 1;
            variable.2 |= !is_written;
        }
        let mut found: Vec<usize> = variables
            .into_values()
            .filter(|(_, count, is_read)| *count > 0 && !is_read)
            .map(|(at, ..)| at)
            .collect();
        found.sort();
        let macros = match found.is_empty() {
            true => Vec::new(),
            false => function.macros_in(0..words.len()),
        };
        found.retain(|&at| {
            !macros
                .iter()
                .any(|one| function.can_use(one, &words.string(at)))
        });
        for at in found {
            let message = format!(
                "nothing reads `{}`: it only receives values",
                words.string(at)
            );
            let mut report = Report::new(words.place(at), DiagnosticKind::Unused, message);
            report.is_for_all = true;
            self.reports.push(report);
        }
    }
}

trait FilterEmpty {
    /// The place of a `;` that is alone.
    fn filter_empty(self, is_alone: bool) -> Option<usize>;
}

impl FilterEmpty for &Statement {
    fn filter_empty(self, is_alone: bool) -> Option<usize> {
        match self {
            Statement::Empty(at) if is_alone => Some(*at),
            _ => None,
        }
    }
}

/// The spaces before a place, when it is the first one of its line.
fn indent(text: &[u8], at: usize) -> Option<&[u8]> {
    let own = line_indent(text, at);
    let line = text[..at]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |end| end + 1);
    (line + own.len() == at).then_some(own)
}

/// The spaces at the start of the line of a place.
fn line_indent(text: &[u8], at: usize) -> &[u8] {
    let line = text[..at]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |end| end + 1);
    let count = text[line..]
        .iter()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    &text[line..line + count]
}

/// The value of `0x10`, `010`, `16u` or `'a'`.
fn number_of(text: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(text).ok()?;
    if let Some(inside) = text
        .strip_prefix('\'')
        .and_then(|text| text.strip_suffix('\''))
    {
        let mut letters = inside.chars();
        let first = letters.next()?;
        return (letters.next().is_none() && first.is_ascii()).then_some(u64::from(first));
    }
    let digits = text.trim_end_matches(['u', 'U', 'l', 'L']);
    if let Some(digits) = digits.strip_prefix("0x").or(digits.strip_prefix("0X")) {
        return u64::from_str_radix(digits, 16).ok();
    }
    match digits.strip_prefix('0').filter(|rest| !rest.is_empty()) {
        Some(digits) => u64::from_str_radix(digits, 8).ok(),
        None => digits.parse().ok(),
    }
}
