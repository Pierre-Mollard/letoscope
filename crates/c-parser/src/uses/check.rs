//! What no compiler accepts, whatever the names mean. It is only looked for when it is asked, for the file that someone is
//! writing.

use super::state::*;
use super::walker::{Walker, Word};
use crate::code::{Bracket, Shape};
use crate::condition::Condition;
use crate::declaration::flow::Place;
use crate::mark::Mark;
use crate::mistake::{Mistake, MistakeKind};
use crate::token::TokenKind;

#[derive(Default)]
pub(super) struct Checker {
    /// Something is wrong in the statement being read: the rest of it says nothing.
    is_quiet: bool,
}

/// The most mistakes in a file.
const MOST: usize = 200;

/// How far the start of a call is searched.
const FAR: usize = 5000;

/// They need a value after them. `*` can also be the one of a type, and `:` the one of a label.
const OPERATORS: [&str; 30] = [
    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "+", "-", "/", "%", "==",
    "!=", "<=", ">=", "<", ">", "&&", "||", "|", "^", "<<", ">>", "!", "~", "?",
];

/// They need a value before them.
const AFTER_VALUE: [&str; 25] = [
    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "/", "%", "==", "!=", "<=",
    ">=", "<", ">", "||", "|", "^", "<<", ">>", "?",
];

impl Walker<'_, '_> {
    /// Looks at a token before it is read.
    pub fn check(&mut self, state: &mut State, place: Place, index: usize) {
        let mark = self.code.mark(index);
        let is_curly = matches!(mark, Mark::Open(Shape::Curly) | Mark::Close(Shape::Curly));
        let is_end = mark == Mark::Semicolon || is_curly;
        let Some(checker) = &mut self.checker else {
            return;
        };
        if checker.is_quiet {
            checker.is_quiet = !is_end;
            return;
        }
        if matches!(state.kind(), Kind::Ignored(_) | Kind::Assembly) || state.previous.is_none() {
            return;
        }
        if let Some(kind) = self.mistake(state, place, index)
            && !self.is_in_other_assembly(index)
        {
            self.add_mistake(state, index, kind);
            self.recover(state, index, kind);
            let is_quiet = !is_end || kind == MistakeKind::MissingValue && is_curly;
            // This file isn't in C.
            let is_enough = self.found.mistakes.len() >= MOST;
            self.checker = (!is_enough).then_some(Checker { is_quiet });
        }
    }

    fn mistake(&self, state: &State, place: Place, index: usize) -> Option<MistakeKind> {
        use Mode::*;
        let code = self.code;
        let previous = state.previous?;
        let (kind, mode) = (state.kind(), state.mode());
        let token = code.tokens[index].kind;
        let is_statement = token == TokenKind::Word && self.word(index) == Word::Statement;
        let is_in_code = state.block().is_some();
        // `f(a;`, and `if (a {`.
        let is_open = match kind {
            Kind::Condition | Kind::Group { .. } | Kind::Cast | Kind::SizeOf => is_in_code,
            Kind::Arguments(_) => is_in_code && self.region_has_code(state),
            _ => false,
        };
        let is_choice = kind == Kind::Arguments(Callee::Generic);
        if is_open
            && !is_choice
            && (code.is(index, ";")
                || is_statement && !code.is(index, "asm")
                || code.is(index, "}"))
        {
            return Some(MistakeKind::MissingRound);
        }
        if kind == Kind::Condition && code.is(index, "{") && state.after_value {
            return Some(MistakeKind::MissingRound);
        }
        if kind == Kind::Index && is_in_code && code.is_in(index, &[";", "}", ")"]) {
            return Some(MistakeKind::MissingSquare);
        }
        if code.is(index, ")") && kind == Kind::Block && self.region_has_code(state) {
            return Some(MistakeKind::ExtraRound);
        }
        let is_value = matches!(mode, Expression | DeclaredValue);
        let is_after_operator =
            !state.after_value && !state.after_cast && code.is_in(previous, &OPERATORS);
        if is_value && is_after_operator && state.expected == Expected::Nothing {
            let is_ending =
                code.is_in(index, &[";", ")", "]", ",", "}"]) || code.is_in(index, &AFTER_VALUE);
            // `a ?: b`, and `{ [0] = , }` doesn't exist.
            if is_ending {
                return Some(MistakeKind::MissingValue);
            }
        }
        // `f(a, )`, `f(, a)`. What `f()` needs is another question.
        let is_call = kind == Kind::Arguments(Callee::Any) && is_in_code;
        let is_hole = code.is(previous, ",") && code.is_in(index, &[",", ")"])
            || code.is(previous, "(") && code.is(index, ",");
        if is_call && is_hole {
            return Some(MistakeKind::MissingValue);
        }
        if kind == Kind::Block && code.is(index, "}") {
            // `void (*a[])(void) = { b, c }`
            let open = self.open_before(index);
            let before = open.and_then(|open| code.significant(0..open).next_back());
            // `(foo_t){ .a = b }`
            let first = open.and_then(|open| code.significant(open + 1..index).next());
            let is_list = before
                .is_some_and(|before| code.is_in(before, &["=", ",", "{", "(", "return"]))
                || first.is_some_and(|first| code.is_in(first, &[".", "["]))
                || code.is(previous, ",");
            return (mode != Start && !is_list).then_some(MistakeKind::MissingSemicolon);
        }
        let starts_value = match token {
            TokenKind::Word => match self.word(index) {
                Word::Attribute | Word::LoneAttribute | Word::Qualifier | Word::AlignAs => false,
                // `do a; while (b)`
                _ => true,
            },
            TokenKind::Number | TokenKind::Character => true,
            TokenKind::String => code.tokens[previous].kind != TokenKind::String,
            _ => false,
        };
        if !starts_value || state.expected != Expected::Nothing {
            return None;
        }
        // `(foo_t)++a`
        if code.is_in(previous, &["++", "--"]) {
            return None;
        }
        // `(u64 NAME) a`, `(foo_t)(char *)a`: a type that isn't known.
        if code.is(previous, ")") && self.looks_like_type(previous) {
            return None;
        }
        // `"a" NAME`: a macro can be a text.
        let is_text = |index: usize| code.tokens[index].kind == TokenKind::String;
        let is_name = |index: usize| self.unknown_name(state, index).is_some();
        let is_joined = is_text(previous) && is_name(index)
            || is_text(index)
                && (is_name(previous) || self.name_of_value(state, previous).is_some());
        if is_value && state.after_value && !state.after_cast && !is_joined {
            return match kind {
                Kind::Block if self.is_in_case(index) => Some(MistakeKind::MissingColon),
                Kind::Block | Kind::ForHead => Some(MistakeKind::MissingSemicolon),
                Kind::Group { .. } | Kind::Condition | Kind::Index | Kind::Arguments(_) => {
                    Some(MistakeKind::MissingOperator)
                }
                Kind::Values => Some(MistakeKind::MissingOperator),
                _ => None,
            };
        }
        // `count f(a)`: a variable is not a type.
        if mode == BeforeName
            && kind == Kind::Block
            && token == TokenKind::Word
            && code.is_word(previous)
        {
            let local = self.local(state, &code.text(previous));
            // `struct msg msg;`
            let before = self.code.significant(0..previous).next_back();
            let is_tag = before.is_some_and(|before| code.mark(before) == Mark::Tag);
            if local.is_some_and(|local| !local.is_type()) && !is_tag {
                return Some(MistakeKind::MissingOperator);
            }
        }
        // `int a`, then `b = 1;` on the next line: a word can be a macro before the name that is declared, but not there.
        if mode == BeforeName
            && kind == Kind::Block
            && self.is_next_statement(state, previous, index)
        {
            return Some(MistakeKind::MissingSemicolon);
        }
        // `int a` and the next line.
        let is_declared = mode == AfterName
            && !state.has_code
            && matches!(kind, Kind::Block | Kind::Fields)
            // `int f(a) int a; { }`, inside a function.
            && !code.is(previous, ")");
        let is_word = token == TokenKind::Word;
        if is_declared && is_word && !state.is_old_style && !self.is_macro_like(state, place, index)
        {
            return Some(MistakeKind::MissingSemicolon);
        }
        // `return` and the next statement.
        if is_statement
            && kind == Kind::Block
            && mode == Expression
            && code.is_in(previous, &["return", "break", "continue"])
        {
            return Some(MistakeKind::MissingSemicolon);
        }
        None
    }

    /// Whether two words follow each other between parentheses, or a `*` is before a `)`. `last` is the one that closes them.
    fn looks_like_type(&self, last: usize) -> bool {
        let Some(open) = self.open_before(last) else {
            return false;
        };
        let inside: Vec<usize> = self.code.significant(open + 1..last).collect();
        let is_word = |index: usize| self.code.is_word(index);
        let is_known = |index: usize| is_word(index) && self.word(index) != Word::Name;
        let mut pairs = inside.windows(2);
        // `(foo_t *(*)(int))f`: nothing can follow a `*` in a value.
        let is_pair = |two: &[usize]| {
            is_word(two[0]) && is_word(two[1])
                || self.code.is(two[0], "*") && self.code.is(two[1], ")")
        };
        pairs.any(is_pair)
            || inside.last().is_some_and(|&last| self.code.is(last, "*"))
            || matches!(inside[..], [only] if is_known(only))
    }

    /// Whether a name on another line is a variable of the function, or the one that was just declared.
    fn is_next_statement(&self, state: &State, previous: usize, index: usize) -> bool {
        let tokens = self.code.tokens;
        let between = tokens[previous].end()..tokens[index].start();
        let is_name = |at: usize| self.code.is_word(at) && self.word(at) == Word::Name;
        let text = self.code.text(index);
        let is_known = || {
            let local = self.local(state, &text);
            local.is_some_and(|local| !local.is_type()) || *text == *self.code.text(previous)
        };
        self.code.source.bytes()[between].contains(&b'\n')
            && is_name(previous)
            && is_name(index)
            && is_known()
    }

    /// `__asm mov a, b`: what Microsoft accepts has no end.
    fn is_in_other_assembly(&self, index: usize) -> bool {
        let statement = self.code.significant(0..index).rev();
        let mut statement = statement.take_while(|&index| !self.code.is_in(index, &[";", "}"]));
        statement.any(|index| self.code.is_in(index, &["__asm", "_asm"]))
    }

    /// `int a __unused;`: a word that nobody declares.
    fn is_macro_like(&self, state: &State, place: Place, index: usize) -> bool {
        let is_name = self.unknown_name(state, index).is_some();
        is_name && self.next_is(place, &[";", ",", "="])
    }

    /// Whether the statement being read is `case A`.
    fn is_in_case(&self, index: usize) -> bool {
        let mut before = self.code.significant(0..index).rev();
        let first = before.find(|&index| {
            self.code
                .is_in(index, &["case", "default", ";", "{", "}", ":", "?"])
        });
        first.is_some_and(|first| self.code.is_in(first, &["case", "default"]))
    }

    fn add_mistake(&mut self, state: &State, index: usize, kind: MistakeKind) {
        let code = self.code;
        let previous = state.previous.unwrap_or(index);
        let mut names = Vec::new();
        let is_missing_between = matches!(
            kind,
            MistakeKind::MissingSemicolon
                | MistakeKind::MissingColon
                | MistakeKind::MissingOperator
        );
        let mut open = None;
        let around = self.open_before(index);
        if is_missing_between && state.mode() != Mode::BeforeName {
            names.extend(self.name_of_value(state, previous));
            names.extend(self.unknown_name(state, index));
        }
        match kind {
            MistakeKind::MissingRound | MistakeKind::MissingSquare => open = around,
            _ => {}
        }
        // What is called around it can be a macro, that does anything with its arguments.
        let called = self.open_around(index, state.frames.len());
        let called = called.into_iter().filter_map(|open| self.word_before(open));
        names.extend(called.filter_map(|name| self.unknown_name(state, name)));
        let is_here = kind == MistakeKind::ExtraRound;
        let shown = if is_here { index } else { previous };
        self.found.mistakes.push(Mistake {
            range: code.tokens[shown].start()..code.tokens[shown].end(),
            kind,
            at: code.tokens[index].start(),
            open: open.map(|open| code.tokens[open].start()),
            names: names
                .iter()
                .map(|&name| code.tokens[name].start())
                .collect(),
            when: Condition::Always,
            is_in_fields: state.kind() == Kind::Fields,
        });
    }

    /// Continues as if the mistake wasn't there: only one is found for each.
    fn recover(&self, state: &mut State, index: usize, kind: MistakeKind) {
        let is_curly =
            |frame: &Frame| matches!(frame.kind, Kind::Block | Kind::Values | Kind::Fields);
        match kind {
            MistakeKind::MissingRound | MistakeKind::MissingSquare => {
                let around = state.frames.iter().rposition(is_curly).unwrap_or(0);
                state.close_to(around + 1);
                state.after_value = true;
                state.expected = Expected::Nothing;
                if !self.code.is(index, ";") {
                    state.restart();
                }
            }
            MistakeKind::MissingSemicolon if state.kind() == Kind::Block => state.restart(),
            _ => {}
        }
    }

    /// The bracket that is open before a token.
    fn open_before(&self, index: usize) -> Option<usize> {
        self.open_around(index, 1).first().copied()
    }

    /// The last brackets that are open before a token, up to a number of them.
    fn open_around(&self, index: usize, count: usize) -> Vec<usize> {
        let mut depth = 0;
        let before = self
            .code
            .significant(index.saturating_sub(FAR)..index)
            .rev();
        let open = before.filter(|&index| match self.code.bracket(index) {
            Some(Bracket::Close(_)) => {
                depth += 1;
                false
            }
            Some(Bracket::Open(_)) if depth > 0 => {
                depth -= 1;
                false
            }
            bracket => bracket.is_some(),
        });
        open.take(count).collect()
    }

    fn word_before(&self, index: usize) -> Option<usize> {
        let before = self.code.significant(0..index).next_back()?;
        self.code.is_word(before).then_some(before)
    }

    /// A name that is not one of the function.
    fn unknown_name(&self, state: &State, index: usize) -> Option<usize> {
        let is_name = self.code.is_word(index) && self.word(index) == Word::Name;
        (is_name && self.local(state, &self.code.text(index)).is_none()).then_some(index)
    }

    /// The name that says what a value is, from its last token: `f` for `f(a)`, `a` for `(a)`.
    fn name_of_value(&self, state: &State, last: usize) -> Option<usize> {
        if self.code.bracket(last) != Some(Bracket::Close(Shape::Round)) {
            let is_field = self.code.significant(0..last).next_back();
            let is_field = is_field.is_some_and(|before| self.code.mark(before) == Mark::Access);
            return self.unknown_name(state, last).filter(|_| !is_field);
        }
        let open = self.open_before(last)?;
        let called = self
            .word_before(open)
            .and_then(|word| self.unknown_name(state, word));
        called.or_else(|| {
            let mut inside = self.code.significant(open + 1..last);
            let first = inside.next()?;
            inside
                .next()
                .is_none()
                .then(|| self.unknown_name(state, first))
                .flatten()
        })
    }
}
