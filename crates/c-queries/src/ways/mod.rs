//! What is wrong in the statements of a function: an end without `return`, a `break` outside of a loop, a variable without a
//! value...
//!
//! Each function is read once for each build that sees something else in it. Nothing is said when a macro or something that
//! isn't declared could change the answer.

mod macros;
mod plain;
mod reach;
mod tree;
mod types;
mod values;
mod words;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use c_linker::system::value as in_system;
use c_linker::{Declared, FileId, Kind, Project};
use c_parser::{Condition, Directives, Locals, Source, Token, TokenKind, UseKind, is_header};

use crate::error::{Diagnostic, DiagnosticKind, Fix, with_condition};
use crate::known::Known;
use crate::late::is_late;
use macros::{Effect, Hidden, Macros};
use reach::{Reach, Test};
use tree::{Reader, Statement};
use values::Use;
use words::Words;

/// Something wrong in one build.
#[derive(Clone, Debug)]
struct Report {
    range: Range<usize>,
    kind: DiagnosticKind,
    message: String,
    other: Option<(Range<usize>, String)>,
    fix: Option<Fix>,
    /// Only when it is wrong in all the builds that have it.
    is_for_all: bool,
    /// It comes from a header of this computer: another one, with other options, can have something else.
    is_of_system: bool,
}

impl Report {
    fn new(range: Range<usize>, kind: DiagnosticKind, message: String) -> Self {
        Self {
            range,
            kind,
            message,
            other: None,
            fix: None,
            is_for_all: false,
            is_of_system: false,
        }
    }

    fn no_value(range: Range<usize>, name: &str) -> Self {
        let message = format!("`{name}` has no value yet");
        Self::new(range, DiagnosticKind::NoValue, message)
    }
}

/// A function in one build.
struct Function<'w, 't> {
    words: &'w Words<'t>,
    body: Statement,
    /// The words before its `{`.
    head: Range<usize>,
    /// The place of its name.
    name: usize,
    locals: &'w Locals,
    effect: &'w dyn Fn(&str) -> Effect,
    names_in: &'w dyn Fn(&str) -> Rc<Hidden>,
    /// Only this file calls it, and nothing keeps its address.
    is_only_called: bool,
}

/// The words of C that are neither a value nor a name.
const KEYWORDS: [&str; 12] = [
    "sizeof", "const", "volatile", "struct", "union", "enum", "unsigned", "signed", "int", "long",
    "short", "char",
];

/// The types whose values are always numbers.
const NUMBERS: [&str; 34] = [
    "int",
    "char",
    "short",
    "long",
    "unsigned",
    "signed",
    "float",
    "double",
    "_Bool",
    "bool",
    "size_t",
    "ssize_t",
    "ptrdiff_t",
    "intptr_t",
    "uintptr_t",
    "int8_t",
    "int16_t",
    "int32_t",
    "int64_t",
    "uint8_t",
    "uint16_t",
    "uint32_t",
    "uint64_t",
    "u8",
    "u16",
    "u32",
    "u64",
    "s8",
    "s16",
    "s32",
    "s64",
    "uint",
    "ulong",
    "off_t",
];

impl Function<'_, '_> {
    /// The place where the local variable that a word is was declared. `None` when a macro declares it.
    fn variable(&self, at: usize) -> Option<usize> {
        if !self.words.is_word(at) || self.words.is(at.wrapping_sub(1), &[".", "->", "goto"]) {
            return None;
        }
        let place = self.words.place(at);
        let one = self.locals.at(place.start)?;
        // `iso(a)`, a macro with the name of a variable.
        if self.words.is(at + 1, &["("]) && (self.effect)(&self.words.string(at)).is_macro {
            return None;
        }
        let is_there = |start: &&usize| {
            self.words
                .at(**start)
                .is_some_and(|other| self.words.raw(other) == self.words.raw(at))
        };
        let mut found = one.declared.iter().filter(is_there);
        let first = *found.next()?;
        // Another build declares it somewhere else.
        found.next().is_none().then_some(first)
    }

    fn effect_at(&self, at: usize) -> Effect {
        let is_field = self.words.is(at.wrapping_sub(1), &[".", "->"]);
        if !self.words.is_word(at) || is_field || self.is_local(at) {
            return Effect::default();
        }
        (self.effect)(&self.words.string(at))
    }

    /// The macros of a range, with what they use without having it in their arguments.
    fn macros_in(&self, range: Range<usize>) -> Vec<(usize, Rc<Hidden>)> {
        let macros = range.filter(|&at| self.effect_at(at).is_macro);
        macros
            .map(|at| (at, (self.names_in)(&self.words.string(at))))
            .collect()
    }

    /// Whether a macro that is written at a place can use a local variable.
    fn can_use(&self, (at, hidden): &(usize, Rc<Hidden>), name: &str) -> bool {
        const LEAST: usize = 3;
        let words = self.words;
        hidden.contains(name)
            || words.is(at + 1, &["("])
                && words.pair(at + 1).is_some_and(|close| {
                    (at + 2..close).filter(|&at| words.is_word(at)).any(|at| {
                        let word = words.raw(at);
                        let own = name.as_bytes();
                        // `GET(small, allocated)` can make `small_allocated`.
                        let is_part = hidden.is_joined && word.len() >= LEAST;
                        word == own || is_part && (own.starts_with(word) || own.ends_with(word))
                    })
                })
    }

    /// A name without small letters is the one of a macro.
    fn is_loud(&self, at: usize) -> bool {
        self.words.is_word(at) && !self.words.raw(at).iter().any(u8::is_ascii_lowercase)
    }

    /// Whether a macro that isn't known is there: it could use any name.
    fn is_hidden(&self, at: usize) -> bool {
        self.is_loud(at) && self.effect_at(at).is_unknown
    }

    fn has_hidden(&self) -> bool {
        (0..self.words.len()).any(|at| self.is_hidden(at))
    }

    /// Whether a statement is the last one: `exit(1)`, `BUG()`, `assert(0)`.
    fn is_last(&self, range: &Range<usize>) -> bool {
        if self.after_simple(range) == Reach::No {
            return true;
        }
        let words = self.words;
        let is_empty = match range.len() {
            3 => true,
            4 => words.is(range.start + 2, &["0", "false"]),
            _ => false,
        };
        is_empty && words.is(range.start + 1, &["("]) && self.effect_at(range.start).can_leave
    }

    fn is_local(&self, at: usize) -> bool {
        self.locals.at(self.words.place(at).start).is_some()
    }

    /// Whether what comes after an expression, or a declaration, is reached.
    fn after_simple(&self, range: &Range<usize>) -> Reach {
        let words = self.words;
        let mut found = Reach::Yes;
        for at in range.clone() {
            if !words.is_word(at) {
                continue;
            }
            if words.is(
                at,
                &["return", "goto", "break", "continue", "asm", "__asm__"],
            ) {
                found = found.min(Reach::Maybe);
                continue;
            }
            if KEYWORDS
                .iter()
                .chain(&NUMBERS)
                .any(|one| words.is(at, &[one]))
            {
                continue;
            }
            let effect = self.effect_at(at);
            let is_called = words.is(at + 1, &["("]);
            let is_alone = range.start == at && range.end == at + 1;
            if effect.never_returns && is_called {
                let is_whole = at == range.start && words.pair(at + 1) == Some(range.end - 1);
                found = found.min(if is_whole { Reach::No } else { Reach::Maybe });
            } else if effect.can_leave || effect.is_unknown && (is_called || is_alone) {
                found = found.min(Reach::Maybe);
            }
        }
        found
    }

    fn test(&self, range: &Range<usize>) -> Test {
        let words = self.words;
        if range.is_empty() {
            return Test::Constant;
        }
        let (mut range, mut is_opposite) = (range.clone(), false);
        loop {
            if words.is(range.start, &["!"]) && range.len() > 1 {
                is_opposite = !is_opposite;
                range.start += 1;
            } else if words.is(range.start, &["("])
                && words.pair(range.start) == Some(range.end - 1)
            {
                range = range.start + 1..range.end - 1;
                if range.is_empty() {
                    return Test::Constant;
                }
            } else {
                break;
            }
        }
        if range.len() == 1 {
            let value = match words.raw(range.start) {
                b"true" => Some(true),
                b"false" => Some(false),
                text if words.kind(range.start) == Some(TokenKind::Number) => {
                    Some(text.iter().any(|byte| matches!(byte, b'1'..=b'9')))
                }
                _ => None,
            };
            if let Some(value) = value {
                return if value != is_opposite {
                    Test::Always
                } else {
                    Test::Never
                };
            }
        }
        let is_constant = |at: usize| {
            if !words.is_word(at) || words.is(at.wrapping_sub(1), &[".", "->"]) {
                return !words.is(at, &["++", "--", "="]);
            }
            if self.is_local(at) {
                return false;
            }
            let effect = self.effect_at(at);
            effect.is_macro
                || effect.is_unknown
                || KEYWORDS.iter().any(|one| words.is(at, &[one]))
                || !words.raw(at).iter().any(u8::is_ascii_lowercase)
        };
        if range.clone().all(is_constant) {
            Test::Constant
        } else {
            Test::Unknown
        }
    }

    /// The three parts of a `for`.
    fn parts_of_for(&self, range: &Range<usize>) -> (Range<usize>, Range<usize>, Range<usize>) {
        let mut ends = Vec::new();
        let mut at = range.start;
        while at < range.end {
            if self.words.is(at, &["(", "[", "{"]) {
                at = self.words.pair(at).unwrap_or(at);
            } else if self.words.is(at, &[";"]) {
                ends.push(at);
            }
            at += 1;
        }
        match ends[..] {
            [first, second] => (range.start..first, first + 1..second, second + 1..range.end),
            // A macro gives them.
            _ => (range.clone(), range.end..range.end, range.end..range.end),
        }
    }

    fn test_of_for(&self, range: &Range<usize>) -> Test {
        let (first, test, _) = self.parts_of_for(range);
        if first == *range {
            return Test::Constant;
        }
        if test.is_empty() {
            return Test::Always;
        }
        self.test(&test)
    }

    fn has_computed_goto(&self) -> bool {
        let mut found = false;
        self.body
            .each(&mut |one| found |= matches!(one, Statement::Goto(_, None)));
        found
    }

    /// Whether a word is in no other bracket than those around a range.
    fn is_first_level(&self, at: usize, range: &Range<usize>) -> bool {
        self.end_of_brackets(range.start, at) == at
    }

    fn end_of_brackets(&self, from: usize, until: usize) -> usize {
        let mut at = from;
        while at < until {
            if self.words.is(at, &["(", "[", "{"]) {
                at = self.words.pair(at).unwrap_or(at);
            }
            at += 1;
        }
        at
    }

    /// Where a value that starts at a place ends: before a comma, or a bracket that was open before.
    fn end_of_value(&self, from: usize, end: usize) -> usize {
        let mut at = from;
        while at < end {
            if self.words.is(at, &["(", "[", "{"]) {
                at = self.words.pair(at).unwrap_or(at);
            } else if self.words.is(at, &[",", ")", "]", "}"]) {
                return at;
            }
            at += 1;
        }
        end
    }

    /// The variables that a declaration gives, when they are only a number or a pointer.
    fn plain_variables(&self, range: &Range<usize>) -> Vec<usize> {
        let words = self.words;
        const STRANGE: [&str; 9] = [
            "static",
            "extern",
            "typedef",
            "register",
            "asm",
            "__asm__",
            "volatile",
            "_Thread_local",
            "auto",
        ];
        if range.clone().any(|at| words.is(at, &STRANGE)) {
            return Vec::new();
        }
        let is_declared = |at: &usize| self.variable(*at) == Some(words.place(*at).start);
        let Some(first) = range.clone().find(is_declared) else {
            return Vec::new();
        };
        let is_number = (range.start..first)
            .filter(|&at| words.is_word(at) && !words.is(at, &["const"]))
            .all(|at| words.is(at, &NUMBERS))
            && !words.is(range.start, &["("]);
        let found = range.clone().filter(is_declared).filter(|&at| {
            let is_pointer = words.is(at - 1, &["*"]);
            let is_plain = is_number || is_pointer;
            is_plain
                && self.is_first_level(at, range)
                && !words.is(at + 1, &["[", "("])
                && !words.is(at + 1, &[")"])
                && !words.is_word(at + 1)
        });
        found.map(|at| words.place(at).start).collect()
    }

    /// What a word does with the variable that it is.
    fn use_at(&self, at: usize, range: &Range<usize>) -> Use {
        let words = self.words;
        // `(a) = 1`
        let (mut first, mut last) = (at, at);
        while first > range.start
            && words.is(first - 1, &["("])
            && words.pair(first - 1) == Some(last + 1)
            && (first < 2 || !words.is_word(first - 2) && !words.is(first - 2, &[")", "]"]))
        {
            first -= 1;
            last += 1;
        }
        let is_before = |texts: &[&str]| first > range.start && words.is(first - 1, texts);
        if is_before(&["sizeof", "typeof", "__typeof__", "_Alignof"]) {
            return Use::Nothing;
        }
        // What is around it.
        let mut depth = 0;
        for before in (range.start..first).rev() {
            if words.is(before, &[")", "]", "}"]) {
                depth += 1;
            } else if words.is(before, &["(", "[", "{"]) {
                if depth > 0 {
                    depth -= 1;
                    continue;
                }
                if words.is(before, &["{"]) && before > range.start && words.is(before - 1, &["("])
                {
                    return Use::Given;
                }
                if words.is(before, &["("]) && before > range.start && words.is_word(before - 1) {
                    if words.is(
                        before - 1,
                        &["sizeof", "typeof", "__typeof__", "_Alignof", "offsetof"],
                    ) {
                        return Use::Nothing;
                    }
                    // `a->FIELD(b)` too.
                    let effect = (self.effect)(&words.string(before - 1));
                    let is_field = before > 1 && words.is(before - 2, &[".", "->"]);
                    let is_loud = self.is_loud(before - 1);
                    if effect.is_macro || effect.is_unknown && (!is_field || is_loud) {
                        return Use::Given;
                    }
                }
            }
        }
        if is_before(&[")"])
            && let Some(open) = words.pair(first - 1)
            && words.is(open + 1, &["void"])
            && open + 2 == first - 1
        {
            return Use::Nothing;
        }
        if is_before(&["&"]) {
            // `b & a`
            let is_binary = first - 1 > range.start
                && (words.is_word(first - 2) && !words.is(first - 2, &["return"])
                    || words.kind(first - 2) == Some(TokenKind::Number)
                    || words.is(first - 2, &["]"]));
            // After a `)`, that can close a cast, nothing is sure.
            return if is_binary { Use::Read } else { Use::Given };
        }
        if is_before(&["*"]) && first >= 2 && words.is(first - 2, &["sizeof", "typeof"]) {
            return Use::Nothing;
        }
        if is_before(&["*"]) {
            return Use::Read;
        }
        if is_before(&["++", "--"]) || words.is(last + 1, &["++", "--"]) {
            return Use::Changed;
        }
        if words.is(last + 1, &["="]) {
            return Use::Written;
        }
        const CHANGES: [&str; 10] = ["+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>="];
        if words.is(last + 1, &CHANGES) {
            return Use::Changed;
        }
        // `int a = a;` says that it is wanted.
        if at >= range.start + 2 && words.is(at - 1, &["="]) && words.raw(at - 2) == words.raw(at) {
            return Use::Nothing;
        }
        Use::Read
    }
}

/// One way to choose the sides of the `#if`s of a function: for each zone, whether it is there.
struct Build {
    zones: Vec<bool>,
    values: HashMap<String, bool>,
}

/// The tests of a condition, as texts.
fn tests_in<'c>(when: &'c Condition, found: &mut Vec<&'c Condition>) {
    match when {
        Condition::Always | Condition::Never => {}
        Condition::Defined(_) | Condition::Test(_) => {
            if !found.contains(&when) {
                found.push(when);
            }
        }
        Condition::Not(one) => tests_in(one, found),
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter().for_each(|one| tests_in(one, found));
        }
    }
}

fn is_true(when: &Condition, values: &HashMap<String, bool>) -> bool {
    match when {
        Condition::Always => true,
        Condition::Never => false,
        Condition::Defined(_) | Condition::Test(_) => {
            values.get(&when.to_string()).copied().unwrap_or(false)
        }
        Condition::Not(one) => !is_true(one, values),
        Condition::All(parts) => parts.iter().all(|one| is_true(one, values)),
        Condition::Any(parts) => parts.iter().any(|one| is_true(one, values)),
    }
}

/// `#if defined(__arm__)`, `#elif defined(__mips__)`...: when none of them is there, it isn't compiled.
fn is_nobody(when: &Condition) -> bool {
    let is_not = |one: &&Condition| matches!(one, Condition::Not(_));
    matches!(when, Condition::All(parts) if parts.iter().filter(is_not).count() > 1)
}

/// The tests that are needed for a condition, with what they are worth.
fn needed<'c>(when: &'c Condition, found: &mut Vec<(&'c Condition, bool)>) {
    match when {
        Condition::Defined(_) | Condition::Test(_) => found.push((when, true)),
        Condition::Not(one) if matches!(**one, Condition::Defined(_) | Condition::Test(_)) => {
            found.push((one, false));
        }
        Condition::All(parts) => parts.iter().for_each(|one| needed(one, found)),
        _ => {}
    }
}

/// The builds that see something else in a function. `around` is the condition of the function.
fn builds(zones: &[Condition], around: &Condition) -> Vec<Build> {
    const MOST_TESTS: usize = 24;
    const MOST_ALL: usize = 9;
    const MOST_BUILDS: usize = 64;
    let mut tests = Vec::new();
    zones.iter().for_each(|one| tests_in(one, &mut tests));
    let mut fixed = Vec::new();
    needed(around, &mut fixed);
    tests.retain(|test| !fixed.iter().any(|(one, _)| one == test));
    if tests.len() > MOST_TESTS {
        return Vec::new();
    }
    let names: Vec<String> = tests.iter().map(|one| one.to_string()).collect();
    let choices: Vec<Vec<bool>> = if tests.len() <= MOST_ALL {
        (0..1usize << tests.len())
            .map(|bits| (0..tests.len()).map(|at| bits >> at & 1 == 1).collect())
            .collect()
    } else {
        // All of them, none of them, and each one changed alone.
        let both = [false, true].into_iter().flat_map(|base| {
            let alone = (0..tests.len()).map(Some);
            let all = [None].into_iter().chain(alone);
            all.map(move |other| (base, other))
        });
        let choice = |(base, other): (bool, Option<usize>)| {
            let all = 0..tests.len();
            all.map(|at| base != (Some(at) == other)).collect()
        };
        both.map(choice).collect()
    };
    let mut known = HashSet::new();
    let mut found = Vec::new();
    for values in choices {
        let mut values: HashMap<String, bool> = names.iter().cloned().zip(values).collect();
        values.extend(fixed.iter().map(|(one, value)| (one.to_string(), *value)));
        let there: Vec<bool> = zones.iter().map(|one| is_true(one, &values)).collect();
        if !is_true(around, &values) || !known.insert(there.clone()) {
            continue;
        }
        // `A > 3` without `A > 2` isn't possible.
        let mut sides: (Vec<&Condition>, Vec<&Condition>) = (vec![around], Vec::new());
        for (zone, is_there) in zones.iter().zip(&there) {
            match is_there {
                true => sides.0.push(zone),
                false => sides.1.push(zone),
            }
        }
        if c_linker::can_be_true(&sides.0, &sides.1) {
            found.push(Build {
                zones: there,
                values,
            });
        }
        if found.len() > MOST_BUILDS {
            return Vec::new();
        }
    }
    found
}

/// A header of C++ has the same name as one of C.
pub(crate) fn is_other_language(path: &str, text: &[u8]) -> bool {
    const STARTS: [&[u8]; 6] = [
        b"namespace ",
        b"template",
        b"class ",
        b"public:",
        b"private:",
        b"using ",
    ];
    const INSIDE: [&[u8]; 6] = [
        b"std::",
        b"enum class ",
        b" override",
        b"virtual ",
        b"_cast<",
        b" = nullptr",
    ];
    // `Shape::gen()`
    let is_letter = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let has_scope = |line: &[u8]| {
        let mut parts = line.windows(4);
        parts.any(|one| is_letter(one[0]) && one[1..3] == *b"::" && is_letter(one[3]))
    };
    let mut lines = text
        .split(|byte| *byte == b'\n')
        .map(<[u8]>::trim_ascii_start);
    is_header(path)
        && lines.any(|line| {
            let has = |part: &&[u8]| line.windows(part.len()).any(|one| one == *part);
            let is_comment = line.starts_with(b"*") || line.starts_with(b"/");
            STARTS.iter().any(|start| line.starts_with(start))
                || !is_comment && (INSIDE.iter().any(has) || has_scope(line))
        })
}

/// What is wrong in the functions of a file, without their types.
pub fn mistakes(known: &Known, file: FileId, text: &[u8]) -> Vec<Diagnostic> {
    let check = |function: &Function, reports: &mut Vec<Report>| {
        plain::check(function, reports);
        values::Values::new(function).read_too_early(reports);
    };
    in_functions(known, file, text, &check, (0, 1))
}

/// What is wrong in the types and the values. It takes longer: `part` is which functions to look at, such as `(0, 4)` for one
/// of four.
pub fn wrong_types(
    known: &Known,
    file: FileId,
    text: &[u8],
    part: (usize, usize),
) -> Vec<Diagnostic> {
    let types = types::Types::new(known, file, text);
    let check = |function: &Function, reports: &mut Vec<Report>| {
        types::check(&types, function, reports);
    };
    in_functions(known, file, text, &check, part)
}

/// The same for the first values of the global variables.
pub fn wrong_tables(known: &Known, file: FileId, text: &[u8]) -> Vec<Diagnostic> {
    let types = types::Types::new(known, file, text);
    let check = |table: &Function, reports: &mut Vec<Report>| {
        types::check_table(&types, table, reports);
    };
    in_code(known, file, text, &check, (0, 1), true)
}

/// The types that `auto` hides: the offset after the name of each variable, and its type. Only when all the builds agree.
pub fn guessed(known: &Known, file: FileId, text: &[u8]) -> Vec<(usize, String)> {
    if !text.windows(4).any(|part| part == b"auto") {
        return Vec::new();
    }
    let types = types::Types::new(known, file, text);
    let found: RefCell<BTreeMap<usize, Option<String>>> = RefCell::default();
    let check = |function: &Function, _: &mut Vec<Report>| {
        for (end, kind) in types::guessed(&types, function) {
            let mut found = found.borrow_mut();
            let one = found.entry(end).or_insert_with(|| Some(kind.clone()));
            one.take_if(|one| *one != kind);
        }
    };
    in_functions(known, file, text, &check, (0, 1));
    let found = found.into_inner().into_iter();
    found.filter_map(|(end, kind)| Some((end, kind?))).collect()
}

type Check<'c> = dyn Fn(&Function, &mut Vec<Report>) + 'c;

fn in_functions(
    known: &Known,
    file: FileId,
    text: &[u8],
    look: &Check,
    part: (usize, usize),
) -> Vec<Diagnostic> {
    in_code(known, file, text, look, part, false)
}

/// In the functions, or in the global variables that have a value.
fn in_code(
    known: &Known,
    file: FileId,
    text: &[u8],
    look: &Check,
    (part, parts): (usize, usize),
    is_table: bool,
) -> Vec<Diagnostic> {
    let project = known.code.project;
    let path = project.file(file).path();
    if is_other_language(path, text) {
        return Vec::new();
    }
    let source = Source::of_file(path, text);
    let mut tokens = source.tokens();
    let directives = Directives::read(&source, &tokens);
    let mut lines = directives.list.iter().peekable();
    tokens.retain(|token| {
        while lines.next_if(|line| line.end <= token.start()).is_some() {}
        let is_directive = lines.peek().is_some_and(|line| line.start <= token.start());
        token.kind.is_significant() && !is_directive
    });
    let locals = Locals::read(&source, path, project.macros());
    let macros = Macros::new(known, file);
    let zones: Vec<(Range<usize>, Condition)> = project
        .zones(file)
        .map(|(range, when)| (range, when.for_c()))
        .collect();
    let mut found = Vec::new();
    let functions = project.places(file).filter(|&place| {
        let declared = project.declared(place);
        if is_table {
            let code = text.get(declared.range()).unwrap_or_default();
            return declared.kind == Kind::Variable && code.contains(&b'=');
        }
        declared.kind == Kind::Function && declared.is_defined()
    });
    // `int a = 1, b = 2;` is read once.
    let mut last = None;
    let functions = functions.filter(move |&place| {
        let start = project.declared(place).range().start;
        !is_table || last.replace(start) != Some(start)
    });
    for place in functions.skip(part).step_by(parts) {
        if is_late() {
            break;
        }
        let declared = project.declared(place);
        let range = declared.range();
        let first = tokens.partition_point(|token| token.start() < range.start);
        let last = tokens.partition_point(|token| token.start() < range.end);
        let checker = Checker {
            project,
            file,
            text,
            tokens: &tokens[first..last],
            declared,
            locals: &locals,
            effect: &|name| macros.effect(name),
            names_in: &|name| macros.names_in(name),
            is_only_called: is_only_called(project, file, declared, (text, &tokens)),
            look,
            has_types: parts > 1 || is_table,
            is_table,
        };
        found.extend(checker.check(&zones));
    }
    // Two names for the same code.
    let mut known = HashSet::new();
    found.retain(|one: &Diagnostic| known.insert((one.range.start, one.kind)));
    found
}

/// Whether a function is only called, in its own file, and has only one version.
fn is_only_called(
    project: &Project,
    file: FileId,
    declared: &Declared,
    (text, tokens): (&[u8], &[Token]),
) -> bool {
    let name = declared.name();
    let is_ours = |one: &&Declared| one.name() == name && one.is_defined();
    let own = project.file(file).declared().iter().filter(is_ours).count();
    let mut uses = project
        .file(file)
        .uses()
        .iter()
        .filter(|used| used.name() == name);
    declared.is_static()
        && own == 1
        && !is_header(project.file(file).path())
        && uses.clone().next().is_some()
        && uses.all(|used| used.kind == UseKind::Call)
        // `U_BOOT_CMD(a, 1, 1, do_a, "")`: a macro can do anything with it.
        && tokens.iter().enumerate().all(|(at, token)| {
            let is_it = &text[token.start()..token.end()] == project.name(name).as_bytes();
            let next = tokens.get(at + 1).map(|next| &text[next.start()..next.end()]);
            !is_it || next == Some(b"(")
        })
}

struct Checker<'c, 't> {
    project: &'c Project,
    file: FileId,
    text: &'t [u8],
    /// Those of the function.
    tokens: &'c [Token],
    declared: &'c Declared,
    locals: &'c Locals,
    effect: &'c dyn Fn(&str) -> Effect,
    names_in: &'c dyn Fn(&str) -> Rc<Hidden>,
    is_only_called: bool,
    look: &'c Check<'c>,
    has_types: bool,
    /// It is a global variable, and not a function.
    is_table: bool,
}

impl Checker<'_, '_> {
    fn check(&self, zones: &[(Range<usize>, Condition)]) -> Vec<Diagnostic> {
        let range = self.declared.range();
        // Before the first zone, the code is always there.
        let mut own: Vec<(Range<usize>, Condition)> = Vec::new();
        let first = zones.first().map_or(usize::MAX, |(zone, _)| zone.start);
        if range.start < first {
            own.push((0..first, Condition::Always));
        }
        let inside = zones
            .iter()
            .filter(|(zone, _)| zone.start < range.end && zone.end > range.start);
        own.extend(inside.cloned());
        let zone_of = |at: usize| own.iter().position(|(zone, _)| zone.contains(&at));
        let Some(around) = zone_of(self.declared.start()) else {
            return Vec::new();
        };
        let conditions: Vec<Condition> = own.iter().map(|(_, when)| when.clone()).collect();
        let builds = match conditions.len() {
            1 => vec![Build {
                zones: vec![true],
                values: HashMap::new(),
            }],
            _ => builds(&conditions, &conditions[around]),
        };
        let mut found: Vec<(Report, Vec<usize>)> = Vec::new();
        for (number, build) in builds.iter().enumerate() {
            if is_late() {
                break;
            }
            let is_there =
                |token: &&Token| zone_of(token.start()).is_some_and(|zone| build.zones[zone]);
            let tokens = self.tokens.iter().filter(is_there).copied().collect();
            for one in self.in_build(tokens).unwrap_or_default() {
                let same = found.iter_mut().find(|(other, _)| {
                    other.range == one.range
                        && other.kind == one.kind
                        && other.message == one.message
                });
                match same {
                    Some((_, numbers)) => numbers.push(number),
                    None => found.push((one, vec![number])),
                }
            }
        }
        let found = found.into_iter().filter_map(|(one, numbers)| {
            let zone = zone_of(one.range.start)?;
            let is_there = |number: &usize| builds[*number].zones[zone];
            let seen: Vec<usize> = (0..builds.len()).filter(is_there).collect();
            let when = &conditions[zone];
            // `#ifdef __FreeBSD__`, then `#ifdef __NetBSD__`: nobody has both, and we don't know it.
            if one.kind == DiagnosticKind::Repeated
                && let Some((first, _)) = &one.other
                && let first = &conditions[zone_of(first.start)?]
                && first != when
                && *first != conditions[around]
                && *when != conditions[around]
            {
                return None;
            }
            let when = match seen == numbers {
                true if one.kind == DiagnosticKind::UnknownLabel && is_nobody(when) => return None,
                true => when.clone(),
                false if one.is_for_all => return None,
                // `when !defined(A)`: only one of the tests explains it.
                false => {
                    let mut names: Vec<&String> = builds[0].values.keys().collect();
                    names.sort();
                    let explains = |name: &&String, value: bool| {
                        let with = seen
                            .iter()
                            .filter(|&&number| builds[number].values.get(*name) == Some(&value));
                        with.eq(numbers.iter())
                    };
                    // The file decides itself what this one is worth.
                    names.retain(|name| !self.is_own_macro(name));
                    let all = names
                        .iter()
                        .flat_map(|name| [(*name, true), (*name, false)]);
                    let (name, value) = all
                        .into_iter()
                        .find(|(name, value)| explains(name, *value))?;
                    let mut tests = Vec::new();
                    conditions.iter().for_each(|one| tests_in(one, &mut tests));
                    let test = tests
                        .into_iter()
                        .find(|one| one.to_string() == *name)?
                        .clone();
                    let test = if value { test } else { test.negated() };
                    let when = Condition::all([when.clone(), test]);
                    if is_nobody(&when) {
                        return None;
                    }
                    when
                }
            };
            // `#ifdef __APPLE__`: the headers of this computer are not the ones that it needs.
            let is_elsewhere = self.has_types && in_system(&when) == Some(false);
            if is_elsewhere || one.is_of_system && when != Condition::Always {
                return None;
            }
            Some(Diagnostic {
                range: one.range,
                kind: one.kind,
                message: with_condition(one.message, &when),
                is_always: when == Condition::Always,
                other: one.other,
                fix: one.fix,
            })
        });
        found.collect()
    }

    /// Whether the file defines the macro of a test.
    fn is_own_macro(&self, test: &str) -> bool {
        let is_letter = |one: char| one.is_alphanumeric() || one == '_';
        let mut words = test
            .split(|one| !is_letter(one))
            .filter(|word| !word.is_empty());
        words.any(|word| {
            let id = self.project.find_name(word);
            let mut places = id.map_or(&[][..], |id| self.project.declared_as(id)).iter();
            places.any(|&place| {
                place.file == self.file && self.project.declared(place).kind == Kind::Macro
            })
        })
    }

    /// `None` when the function isn't understood in this build.
    fn in_build(&self, tokens: Vec<Token>) -> Option<Vec<Report>> {
        let words = Words::new(self.text, tokens)?;
        let name = words.at(self.declared.start())?;
        if self.is_table {
            // A table that a program made.
            const MOST: usize = 4000;
            let end = words
                .len()
                .checked_sub(1)
                .filter(|end| *end > 0 && *end <= MOST)?;
            let table = Function {
                words: &words,
                body: Statement::Simple(0..end),
                head: 0..0,
                name,
                locals: self.locals,
                effect: self.effect,
                names_in: self.names_in,
                is_only_called: false,
            };
            let mut reports = Vec::new();
            (self.look)(&table, &mut reports);
            return Some(reports);
        }
        let open = (name..words.len()).find(|&at| words.is(at, &["{"]))?;
        // What is before is something else, that isn't understood.
        let has_other = (0..name).any(|at| words.is(at, &["{", ";"]));
        if words.pair(open) != Some(words.len() - 1) || has_other {
            return None;
        }
        let reader = Reader {
            words: &words,
            effect: self.effect,
        };
        let function = Function {
            words: &words,
            body: reader.block(open)?,
            head: 0..open,
            name,
            locals: self.locals,
            effect: self.effect,
            names_in: self.names_in,
            is_only_called: self.is_only_called,
        };
        let mut reports = Vec::new();
        (self.look)(&function, &mut reports);
        Some(reports)
    }
}
