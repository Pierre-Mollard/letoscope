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

/// What ends a value.
const ENDS: [&str; 5] = [";", ")", "]", ",", "}"];

/// They need a value before them.
const AFTER_VALUE: [&str; 26] = [
    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "/", "%", "==", "!=", "<=",
    ">=", "<", ">", "||", "|", "^", "<<", ">>", "?", "->",
];

impl Walker<'_, '_> {
    /// Looks at a token before it is read.
    pub fn check(&mut self, state: &mut State, place: Place, index: usize) {
        let mark = self.code.mark(index);
        let is_curly = matches!(mark, Mark::Open(Shape::Curly) | Mark::Close(Shape::Curly));
        let is_end = mark == Mark::Semicolon || is_curly;
        let left = self.end_headers(state, index);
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
        if let Some(kind) = left.or_else(|| self.mistake(state, place, index))
            && !self.is_in_other_assembly(index)
        {
            self.add_mistake(state, index, kind);
            self.recover(state, index, kind);
            let is_quiet = !is_end || kind.can_be_cut() && is_curly;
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
        if let Some(kind) = self.missing(state, index, previous) {
            return Some(kind);
        }
        if let Some(kind) = self.in_declaration(state, place, index, previous) {
            return Some(kind);
        }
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
            let is_ending = code.is_in(index, &ENDS) || code.is_in(index, &AFTER_VALUE);
            // `a ?: b`, and `{ [0] = , }` doesn't exist.
            if is_ending {
                return Some(MistakeKind::MissingValue);
            }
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
        // A macro that gives nothing, or only an attribute, stays there as one: `WARNINGS_OFF`, then `a = b;`.
        if matches!(self.word(previous), Word::Attribute) && code.is_word(previous) {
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

    /// Before `if`, `else`, `do`...: keeps what can come after it.
    pub fn start_header(&self, state: &mut State, word: &[u8]) {
        let kind = match word {
            b"if" => HeaderKind::If,
            b"do" => HeaderKind::Do,
            // `if (a) MACRO(b) else`: the end of the macro isn't known.
            b"else" => {
                if state.statements.last().is_some_and(|last| {
                    last.depth == state.frames.len() && last.kind == HeaderKind::If
                }) {
                    state.pop_header();
                }
                HeaderKind::Other
            }
            b"while" | b"for" | b"switch" => HeaderKind::Other,
            _ => return,
        };
        let depth = state.frames.len();
        // The `while` of a `do`: a `;` follows it.
        if *word == *b"while" && state.after_do {
            return;
        }
        state.statements.push(Header { depth, kind });
    }

    /// At the first token after a statement, ends those that contain it.
    fn end_headers(&self, state: &mut State, index: usize) -> Option<MistakeKind> {
        if !std::mem::take(&mut state.after_statement) {
            // `{ else`
            let is_first = state.previous.is_some_and(|open| self.code.is(open, "{"));
            let is_lone = is_first && state.kind() == Kind::Block && self.code.is(index, "else");
            return is_lone.then_some(MistakeKind::LoneElse);
        }
        state.after_do = false;
        let (is_else, is_while) = (self.code.is(index, "else"), self.code.is(index, "while"));
        while let Some(last) = state.pop_header() {
            let depth = state.frames.len();
            match last {
                HeaderKind::If if is_else => {
                    state.statements.push(Header { depth, kind: last });
                    return None;
                }
                HeaderKind::Do if is_while => {
                    state.after_do = true;
                    return None;
                }
                HeaderKind::Do => {
                    return self
                        .region_has_code(state)
                        .then_some(MistakeKind::MissingWhile);
                }
                _ => {}
            }
        }
        (is_else && state.kind() == Kind::Block).then_some(MistakeKind::LoneElse)
    }

    /// A value or a name that isn't there, or a part of a statement.
    fn missing(&self, state: &State, index: usize, previous: usize) -> Option<MistakeKind> {
        use Mode::*;
        let code = self.code;
        let (kind, mode) = (state.kind(), state.mode());
        let is_in_code = state.block().is_some() && self.region_has_code(state);
        let is_list = kind == Kind::Values;
        if !is_in_code && !is_list {
            return None;
        }
        let is = |text: &str| code.is(index, text);
        let after = |text: &str| code.is(previous, text);
        let ends = code.is_in(index, &ENDS);
        let needs_value = code.is_in(index, &AFTER_VALUE);
        let is_word = code.is_word(index);
        // `if a`
        if let Expected::Parentheses(Kind::Condition | Kind::ForHead) = state.expected
            && code.is_in(previous, &["if", "while", "switch", "for"])
        {
            return (!is("(")).then_some(MistakeKind::MissingOpen);
        }
        // `asm goto (...)`
        let is_goto = after("goto") && state.expected == Expected::Label;
        if is_goto && !is_word && !self.is_star(index) {
            return Some(MistakeKind::MissingName);
        }
        // `do { } while (a) b;`
        if state.after_do && kind == Kind::Block && after(")") {
            return (!is(";")).then_some(MistakeKind::MissingSemicolon);
        }
        if after("default") && !is(":") && kind == Kind::Block {
            return Some(MistakeKind::MissingColon);
        }
        if after("case") && is(":") {
            return Some(MistakeKind::MissingValue);
        }
        // `a->;`
        if code.mark(previous) == Mark::Access && !is_word {
            return Some(MistakeKind::MissingName);
        }
        if let Expected::Parentheses(Kind::SizeOf) = state.expected
            && code.mark(previous) == Mark::SizeOf
            && (ends || needs_value)
        {
            return Some(MistakeKind::MissingValue);
        }
        if state.expected != Expected::Nothing {
            return None;
        }
        // `(int);`
        if state.after_cast {
            // `((int (*)(char *))f)`: it is a part of another type.
            let is_part = || {
                let open = self.open_before(previous);
                let before = open.and_then(|open| code.significant(0..open).next_back());
                before.is_some_and(|before| code.is_in(before, &[")", "*"]))
            };
            let is_missing = (ends || needs_value) && self.looks_like_type(previous) && !is_part();
            return is_missing.then_some(MistakeKind::MissingValue);
        }
        if after("(") && is(")") {
            let is_empty = matches!(kind, Kind::Condition | Kind::Group { .. } | Kind::SizeOf);
            return is_empty.then_some(MistakeKind::MissingValue);
        }
        if after("[") && is("]") {
            return self
                .is_index_of_value(state, previous)
                .then_some(MistakeKind::MissingValue);
        }
        if kind == Kind::ForHead && is(")") {
            return self.for_head(index);
        }
        let is_choice = kind == Kind::Arguments(Callee::Generic);
        let has_questions = state.frames[state.frames.len() - 1].questions > 0;
        // `a ? b;`
        let is_between =
            is(",") && (mode == DeclaredValue || matches!(kind, Kind::Arguments(_) | Kind::Values));
        if has_questions
            && !is_choice
            && kind != Kind::Assembly
            && state.after_value
            && (ends && !is(",") || is_between)
        {
            return Some(MistakeKind::MissingColon);
        }
        if state.after_value {
            return None;
        }
        // `f(a, )`, `{ 1, , 2 }`. What `f()` needs is another question.
        let is_call = kind == Kind::Arguments(Callee::Any);
        let is_group = matches!(kind, Kind::Group { .. } | Kind::Condition | Kind::Index);
        if after(",") {
            let is_hole = match kind {
                _ if is_call || is_group => is(",") || is(")") || is("]"),
                Kind::Values => is(","),
                Kind::Block => mode == Expression && (is(",") || is(";")),
                _ => false,
            };
            return (is_hole || needs_value && (is_call || is_group || is_list))
                .then_some(MistakeKind::MissingValue);
        }
        let is_opening = matches!(code.mark(previous), Mark::Open(_));
        if is_opening && (is_call || is_group || is_list) && (needs_value || is(",")) {
            return Some(MistakeKind::MissingValue);
        }
        let is_value = matches!(mode, Expression | DeclaredValue);
        // `a ? b : ;`
        if after(":") && is_value && !is_choice && (ends || needs_value) {
            return Some(MistakeKind::MissingValue);
        }
        // `a & ;`. `*` can be the one of a type, before a `)`, or before a `>` in C++.
        if is_value && after("&") && (ends || needs_value)
            || is_value && after("*") && (is(";") || needs_value && !is(">"))
        {
            return Some(MistakeKind::MissingValue);
        }
        // `= a;`, and `return / a;`
        let is_start = kind == Kind::Block
            && (mode == Start && code.is_in(previous, &[";", "{", ")", "else", "do"])
                || after("return"));
        (is_start && needs_value).then_some(MistakeKind::MissingValue)
    }

    /// Whether a `[` comes after a variable or a field. `(foo_t[]){ 1 }` has a type.
    fn is_index_of_value(&self, state: &State, open: usize) -> bool {
        let Some(name) = self.word_before(open) else {
            return false;
        };
        let around = state.frames.len().checked_sub(2);
        let is_value = around.is_some_and(|around| {
            matches!(
                state.frames[around].mode,
                Mode::Expression | Mode::DeclaredValue
            )
        });
        let local = self.local(state, &self.code.text(name));
        let before = self.code.significant(0..name).next_back();
        let is_field = before.is_some_and(|before| self.code.mark(before) == Mark::Access);
        // `foo_t (*a[])(int)`
        let is_declared = before.is_some_and(|before| self.is_star(before));
        is_value && !is_declared && (is_field || local.is_some_and(|local| !local.is_type()))
    }

    /// `index` is the `)` of a `for`.
    fn for_head(&self, index: usize) -> Option<MistakeKind> {
        let open = self.open_before(index)?;
        if !self.code.is(self.word_before(open)?, "for") {
            return None;
        }
        let mut depth = 0;
        let mut count = 0;
        for at in self.code.significant(open + 1..index) {
            match self.code.bracket(at) {
                Some(Bracket::Open(_)) => depth += 1,
                Some(Bracket::Close(_)) => depth -= 1,
                None if depth == 0 && self.code.is(at, ";") => count += 1,
                None => {}
            }
        }
        match count {
            0 | 1 => Some(MistakeKind::ShortFor),
            2 => None,
            _ => Some(MistakeKind::LongFor),
        }
    }

    /// Two declarations, parameters or values of an `enum` that nothing separates.
    fn in_declaration(
        &self,
        state: &State,
        place: Place,
        index: usize,
        previous: usize,
    ) -> Option<MistakeKind> {
        use Mode::*;
        let code = self.code;
        let (kind, mode) = (state.kind(), state.mode());
        let is = |text: &str| code.is(index, text);
        let after = |text: &str| code.is(previous, text);
        // No macro is before the first word of a declaration, and after a type with its name.
        let is_type = matches!(code.mark(index), Mark::Type | Mark::Tag | Mark::Storage);
        let is_name = |at: usize| code.is_word(at) && self.word(at) == Word::Name;
        let is_declared = is_name(previous) && self.is_after_type(previous);
        match kind {
            Kind::EnumValues if is(";") => return Some(MistakeKind::SemicolonForComma),
            Kind::EnumValues => {
                let is_end = is_name(previous) && mode == AfterName
                    || code.tokens[previous].kind == TokenKind::Number && mode == DeclaredValue;
                let is_next = is_name(index) && self.next_is(place, &[",", "}", "="]);
                return (is_end && is_next).then_some(MistakeKind::MissingComma);
            }
            Kind::Parameters { .. } => {
                if (after(",")) && (is(",") || is(")")) {
                    return Some(MistakeKind::MissingParameter);
                }
                return (is_type && is_declared).then_some(MistakeKind::MissingComma);
            }
            Kind::File | Kind::Fields | Kind::Block => {}
            _ => return None,
        }
        if let Some(kind) = self.wrong_words(state, index, previous) {
            return Some(kind);
        }
        // `int a, ;`, and `int a, int b;`
        if after(",") && mode == BeforeName {
            if is(";") {
                return Some(MistakeKind::MissingName);
            }
            return is_type.then_some(MistakeKind::CommaForSemicolon);
        }
        if kind == Kind::Block {
            return None;
        }
        if kind == Kind::Fields && is("}") {
            return (is_declared && mode == AfterName).then_some(MistakeKind::MissingSemicolon);
        }
        if !is_type {
            return None;
        }
        // `struct a { }` and the next line. `struct a { } static b;` is right.
        let is_after_content = after("}")
            && mode == BeforeName
            && self.is_on_next_line(previous, index)
            && self.is_content(previous);
        // `int f(void)` and the next line. `int f(a) int a; { }` is right.
        let is_after_function = after(")") && mode == AfterName && !state.is_old_style;
        // `int a = 1` and the next line.
        let is_after_value = mode == DeclaredValue
            && state.after_value
            && !state.after_cast
            && code.tokens[previous].kind != TokenKind::Symbol;
        (is_declared || is_after_content || is_after_function || is_after_value)
            .then_some(MistakeKind::MissingSemicolon)
    }

    /// The last tokens before this one, until a directive.
    fn code_before(&self, index: usize) -> impl Iterator<Item = usize> {
        let bytes = self.code.source.bytes();
        let is_directive = move |at: usize| {
            let mut start = self.code.tokens[at].start();
            loop {
                let end = bytes[..start].iter().rposition(|byte| *byte == b'\n');
                let line = end.map_or(0, |end| end + 1);
                // The line before continues on this one.
                if let Some(end) = end.filter(|&end| bytes[..end].ends_with(b"\\")) {
                    start = end;
                    continue;
                }
                return bytes[line..].trim_ascii_start().starts_with(b"#");
            }
        };
        let before = self.code.significant(0..index).rev();
        before.take_while(move |&at| !is_directive(at))
    }

    /// Words that can't follow each other at the start of a declaration.
    fn wrong_words(&self, state: &State, index: usize, previous: usize) -> Option<MistakeKind> {
        let code = self.code;
        let is_type = |at: usize| code.mark(at) == Mark::Type;
        if state.mode() == Mode::BeforeName && is_type(previous) {
            if code.tokens[index].kind == TokenKind::Number {
                return Some(MistakeKind::NumberForName);
            }
            if code.mark(index) == Mark::Statement {
                return Some(MistakeKind::KeywordForName);
            }
        }
        if !matches!(code.mark(index), Mark::Type | Mark::Storage) || !code.is_word(previous) {
            return None;
        }
        let words: Vec<usize> = self
            .code_before(index)
            .take_while(|&at| matches!(code.mark(at), Mark::Type | Mark::Storage | Mark::Qualifier))
            .collect();
        // The side of another `#if` is between them.
        if words.first() != Some(&previous) {
            return None;
        }
        if code.mark(index) == Mark::Storage {
            const ONE: [&str; 3] = ["static", "extern", "typedef"];
            let is_second = code.is_in(index, &ONE)
                && words
                    .iter()
                    .any(|&at| code.is_in(at, &ONE) && code.text(at) != code.text(index));
            return is_second.then_some(MistakeKind::TwoStorages);
        }
        // `typedef unsigned char bool;`
        const WHOLE: [&str; 5] = ["void", "char", "int", "float", "double"];
        let has = |texts: &[&str]| words.iter().any(|&at| code.is_in(at, texts));
        let is_wrong = match &*code.text(index) {
            b"int" => has(&WHOLE),
            b"char" => has(&WHOLE) || has(&["short", "long"]),
            b"void" | b"float" => has(&WHOLE) || has(&["short", "long", "signed", "unsigned"]),
            b"double" => has(&WHOLE) || has(&["short", "signed", "unsigned"]),
            b"short" => has(&["void", "char", "float", "double", "short", "long"]),
            b"long" => has(&["void", "char", "float", "short"]),
            b"signed" => has(&["void", "float", "double", "unsigned"]),
            b"unsigned" => has(&["void", "float", "double", "signed"]),
            _ => false,
        };
        is_wrong.then_some(MistakeKind::TwoTypes)
    }

    /// Whether a name comes after something that ends a type: `a` in `int a`, `foo_t *a`, `struct b a`.
    fn is_after_type(&self, name: usize) -> bool {
        let mut before = self.code_before(name);
        let Some(last) = before.next() else {
            return false;
        };
        if matches!(self.code.mark(last), Mark::Type) || self.code.is(last, "*") {
            return true;
        }
        let is_name = self.code.is_word(last) && self.word(last) == Word::Name;
        is_name
            && before
                .next()
                .is_some_and(|tag| self.code.mark(tag) == Mark::Tag)
    }

    /// Whether a `}` ends the content of a `struct`, a `union` or an `enum`.
    fn is_content(&self, close: usize) -> bool {
        let Some(open) = self.open_before(close) else {
            return false;
        };
        let mut before = self.code.significant(0..open).rev().take(3);
        before.any(|index| self.code.mark(index) == Mark::Tag)
    }

    fn is_on_next_line(&self, previous: usize, index: usize) -> bool {
        let tokens = self.code.tokens;
        let between = tokens[previous].end()..tokens[index].start();
        self.code.source.bytes()[between].contains(&b'\n')
    }

    /// Whether a name looks like the one of a macro that gives an attribute.
    fn looks_like_macro(&self, index: usize) -> bool {
        let text = self.code.text(index);
        text.starts_with(b"_") || !text.iter().any(u8::is_ascii_lowercase)
    }

    /// The names that start the statement before a token: `IF_DEBUG(a) { } else`.
    fn start_before(&self, index: usize) -> Vec<usize> {
        let mut names = Vec::new();
        let mut depth = 0;
        let before = self
            .code
            .significant(index.saturating_sub(FAR)..index)
            .rev();
        // The end of this statement.
        let mut is_end = true;
        for at in before {
            let is_last = std::mem::take(&mut is_end);
            match self.code.bracket(at) {
                Some(Bracket::Close(_)) => depth += 1,
                Some(Bracket::Open(_)) if depth == 0 => break,
                Some(Bracket::Open(_)) => depth -= 1,
                None if depth > 0 => {}
                None if self.code.is(at, ";") && !is_last => break,
                None if self.code.is_word(at) && self.word(at) == Word::Name => names.push(at),
                None => {}
            }
        }
        names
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
        let is_outside = matches!(
            state.kind(),
            Kind::File | Kind::Fields | Kind::EnumValues | Kind::Parameters { .. }
        );
        let is_declaration = is_outside
            && matches!(
                kind,
                MistakeKind::MissingSemicolon
                    | MistakeKind::MissingComma
                    | MistakeKind::CommaForSemicolon
            );
        if is_declaration {
            let can_be_macro = code.is_word(previous) && self.looks_like_macro(previous);
            let is_lone = kind == MistakeKind::MissingSemicolon && can_be_macro;
            names.extend(is_lone.then_some(previous));
            // `int a NAME(b);`: only what can't be a macro says that something is missing.
            if kind == MistakeKind::MissingSemicolon {
                names.extend(self.unknown_name(state, index));
            }
        } else if is_missing_between && state.mode() != Mode::BeforeName {
            names.extend(self.name_of_value(state, previous));
            names.extend(self.unknown_name(state, index));
        }
        match kind {
            MistakeKind::MissingRound | MistakeKind::MissingSquare => open = around,
            MistakeKind::ShortFor => {
                open = around;
                let head = around.map_or(index, |open| open + 1)..index;
                let head = code.significant(head).filter(|&at| code.is_word(at));
                names.extend(head.filter_map(|at| self.unknown_name(state, at)));
            }
            MistakeKind::LongFor => open = around,
            MistakeKind::MissingColon if state.after_value => open = self.question_before(index),
            MistakeKind::MissingOpen | MistakeKind::MissingWhile => {
                names.extend(self.unknown_name(state, index));
            }
            MistakeKind::LoneElse => {
                let before = self.start_before(index).into_iter();
                names.extend(before.filter_map(|at| self.unknown_name(state, at)));
            }
            // On the same line, the second one can be an attribute.
            MistakeKind::MissingComma if state.kind() == Kind::EnumValues => {
                let is_same_line = !self.is_on_next_line(previous, index);
                names.extend(is_same_line.then_some(index));
            }
            MistakeKind::MissingComma
                if code.is_word(previous) && self.looks_like_macro(previous) =>
            {
                names.push(previous);
            }
            _ => {}
        }
        // What is called around it can be a macro, that does anything with its arguments.
        let called = self.open_around(index, state.frames.len());
        let called = called.into_iter().filter_map(|open| self.word_before(open));
        // `struct a { int b int c; }`: this one is only a name.
        let is_tag = |name: usize| {
            let before = code.significant(0..name).next_back();
            before.is_some_and(|before| code.mark(before) == Mark::Tag)
        };
        let called = called.filter(|&name| !is_tag(name));
        names.extend(called.filter_map(|name| self.unknown_name(state, name)));
        let is_here = matches!(
            kind,
            MistakeKind::ExtraRound
                | MistakeKind::LoneElse
                | MistakeKind::SemicolonForComma
                | MistakeKind::TwoTypes
                | MistakeKind::TwoStorages
                | MistakeKind::KeywordForName
                | MistakeKind::NumberForName
        );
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
        state.after_do = false;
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
            MistakeKind::MissingSemicolon | MistakeKind::CommaForSemicolon => state.restart(),
            MistakeKind::MissingOpen => state.expected = Expected::Nothing,
            _ => {}
        }
    }

    /// The `?` of a value that ends before a token.
    fn question_before(&self, index: usize) -> Option<usize> {
        let mut depth = 0;
        let mut before = self
            .code
            .significant(index.saturating_sub(FAR)..index)
            .rev();
        before.find(|&at| {
            match self.code.bracket(at) {
                Some(Bracket::Close(_)) => depth += 1,
                Some(Bracket::Open(_)) => depth -= 1,
                None => {}
            }
            depth == 0 && self.code.is(at, "?")
        })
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
