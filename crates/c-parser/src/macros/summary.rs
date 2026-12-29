//! What a definition does, without the details: its shape, and how it uses each argument.
//!
//! It is found by reading the definition with a new name as each argument.

use std::borrow::Cow;

use super::definition::Definition;
use super::expand::{Names, Run};
use super::lookup::Lookup;
use super::shape::{STATEMENTS, Shape, is_in, shape};
use super::stored::stores_argument;
use super::text::{Item, Origin, Piece, Text};
use crate::code::Code;
use crate::declaration::words::{ALIAS, WEAK};
use crate::directive::Directives;
use crate::file::{Asked, read_code};
use crate::mark::Mark;
use crate::source::Source;
use crate::token::TokenKind;
use crate::uses::UseKind;

/// What a macro does with a name given as an argument. When it does several things, the last one
/// of this list says the most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Role {
    /// It is not used, or only its text.
    Nothing,
    /// `a->NAME`
    Field,
    FieldCall,
    /// `sizeof(NAME)`
    ValueOrType,
    Value,
    Type,
    /// `struct NAME`
    Struct,
    Union,
    Enum,
    /// `(*NAME)()`
    PointerCall,
    Call,
}

#[derive(Debug)]
pub(super) struct Summary {
    pub shape: Shape,
    /// The semicolon is in the macro, or it is a block.
    pub has_end: bool,
    /// It can continue the value before it: `* 1000`.
    pub has_operator: bool,
    /// There is a text in it: the ones around it can be joined to it.
    pub is_text: bool,
    /// For each parameter.
    roles: Vec<Role>,
    is_variadic: bool,
    /// For an attribute.
    pub effects: Effects,
    /// An argument goes in a structure, here or in a macro inside this one: see [`stores_argument`].
    pub stores_argument: bool,
}

/// What an attribute says about what is declared.
#[derive(Clone, Debug, Default)]
pub(super) struct Effects {
    /// The words such as `static`.
    pub storage: Vec<Box<[u8]>>,
    pub is_weak: bool,
    pub alias: Option<Alias>,
}

/// The name in `alias("name")`.
#[derive(Clone, Debug)]
pub(super) enum Alias {
    Name(Box<[u8]>),
    /// The number of a parameter.
    Parameter(usize),
}

impl Effects {
    fn of(items: &[Item]) -> Self {
        let mut effects = Self::default();
        let mut pieces = items.iter().filter_map(|item| match item {
            Item::Piece(piece) => Some(piece),
            Item::Choice(..) => None,
        });
        while let Some(piece) = pieces.next() {
            if piece.mark == Mark::Storage {
                effects.storage.push((*piece.text).into());
            } else if is_in(&piece.text, WEAK) {
                effects.is_weak = true;
            } else if is_in(&piece.text, ALIAS)
                && let Some(name) = pieces.nth(1)
            {
                effects.alias = Some(match name.origin {
                    Origin::Original(number) => Alias::Parameter(number as usize),
                    _ => Alias::Name((*name.text).into()),
                });
            }
        }
        effects
    }

    /// Those of all the definitions of a macro.
    pub fn all<'s>(summaries: impl Iterator<Item = &'s Summary>) -> Self {
        let mut all = Self::default();
        for Summary { effects, .. } in summaries {
            if all.storage.is_empty() {
                all.storage.clone_from(&effects.storage);
            }
            all.is_weak |= effects.is_weak;
            if all.alias.is_none() {
                all.alias.clone_from(&effects.alias);
            }
        }
        all
    }
}

impl Summary {
    pub fn of<'l>(definition: &'l Definition, lookup: &Lookup<'l>, moment: usize) -> Self {
        let count = definition.parameters.unwrap_or(0);
        let mut summary = Self {
            shape: Shape::Syntax,
            has_end: false,
            has_operator: false,
            is_text: false,
            roles: Vec::new(),
            is_variadic: definition.is_variadic,
            effects: Effects::default(),
            stores_argument: false,
        };
        if definition.pastes_parameter() {
            return summary;
        }
        let argument = |number: usize| Piece {
            kind: TokenKind::Word,
            mark: Mark::None,
            text: Cow::Owned(format!("{ARGUMENT}{number}").into_bytes()),
            origin: Origin::Original(number as u32),
            context: definition.context,
            hidden: 0,
        };
        let arguments = (0..count).map(|number| vec![argument(number)]).collect();
        let rest = definition.is_variadic.then(|| count - 1);
        let run = Run::new(lookup, moment, rest);
        let Ok(items) = run.pieces(
            run.substitute(definition, &arguments, &Names::default(), 0),
            0,
            0,
        ) else {
            // It is too long to say something: read as it is written.
            summary.shape = Shape::Value;
            summary.roles = vec![Role::Value; count];
            return summary;
        };
        if run.needs_arguments() {
            return summary;
        }
        summary.shape = shape(&items);
        summary.stores_argument = run.has_stored() || stores_argument(&items);
        let piece = |item: Option<&Item<'l>>| match item {
            Some(Item::Piece(piece)) => (piece.kind, piece.text.to_vec()),
            _ => (TokenKind::Unknown, Vec::new()),
        };
        let (first, last) = (piece(items.first()), piece(items.last()));
        summary.has_end = matches!(&*last.1, b";" | b"}");
        let is_start = matches!(&*first.1, b"(" | b"!" | b"~" | b"{");
        summary.has_operator = first.0 == TokenKind::Symbol && !is_start;
        let is_text =
            |item: &Item| matches!(item, Item::Piece(piece) if piece.kind == TokenKind::String);
        summary.is_text = items.iter().any(is_text);
        if summary.shape == Shape::Attribute {
            summary.effects = Effects::of(&items);
        }
        if summary.shape != Shape::Syntax && count > 0 {
            summary.roles = roles(&items, summary.shape, count, lookup.has_templates());
        }
        summary
    }

    /// Whether it can be read as it is written: like a value, or a call of a function.
    pub fn is_plain(&self) -> bool {
        self.shape == Shape::Value && self.roles.iter().all(|role| *role == Role::Value)
    }

    /// The role of an argument.
    pub fn role(&self, number: usize) -> Role {
        let last = self.roles.last().filter(|_| self.is_variadic);
        *self.roles.get(number).or(last).unwrap_or(&Role::Nothing)
    }
}

/// The start of the names that replace the arguments of a macro when its definition is read alone.
pub(super) const ARGUMENT: &str = "c_parser_argument_";

/// Reads a definition where each argument is a name, to know how it is used.
fn roles(items: &[Item], shape: Shape, count: usize, can_have_unknowns: bool) -> Vec<Role> {
    let first = items.iter().find_map(|item| match item {
        Item::Piece(piece) => Some(&*piece.text),
        Item::Choice(..) => None,
    });
    let (before, after) = match (shape, first) {
        (Shape::Attribute, _) => ("int a ", ";"),
        (Shape::Type, _) => ("void f(void) { ", "a; }"),
        (_, Some(b"{")) => ("int a = ", ";"),
        (_, Some(word)) if word == b"do" || is_in(word, STATEMENTS) => ("void f(void) { ", "; }"),
        _ => ("void f(void) { return ", "; }"),
    };
    let mut text = Text::default();
    text.added(before, 0);
    text.items(items, 0);
    text.added(after, 0);

    let source = Source::made(&text.bytes, can_have_unknowns);
    let tokens = source.tokens();
    let directives = Directives::read(&source, &tokens);
    let (_, uses) = read_code(&source, &tokens, &directives, Asked::Nothing);
    let code = Code {
        source: &source,
        tokens: &tokens,
    };

    let mut roles = vec![Role::Nothing; count];
    let mut add = |offset: usize, role: Role| {
        if let Some(Origin::Original(number)) = text.origin_at(offset) {
            let known = &mut roles[number as usize];
            *known = (*known).max(role);
        }
    };
    for used in &uses.list {
        let start = used.name.start();
        let role = match used.kind {
            UseKind::ValueOrType if is_value_in_parentheses(code, code.index_at(start)) => {
                Role::Value
            }
            UseKind::ValueOrType => Role::ValueOrType,
            UseKind::Value | UseKind::Macro => Role::Value,
            UseKind::Type => Role::Type,
            UseKind::Struct => Role::Struct,
            UseKind::Union => Role::Union,
            UseKind::Enum => Role::Enum,
            UseKind::PointerCall => Role::PointerCall,
            UseKind::FieldCall => Role::FieldCall,
            UseKind::Call => Role::Call,
        };
        add(start, role);
    }
    for field in fields(code) {
        add(tokens[field].start(), Role::Field);
    }
    // A macro inside this one already said that it is a field: a number is written in its place.
    let numbers = tokens
        .iter()
        .filter(|token| token.kind == TokenKind::Number);
    for number in numbers {
        add(number.start(), Role::Field);
    }
    roles
}

/// `(a) - 1`: usually, a macro puts its arguments in parentheses. Elsewhere it could be the type
/// of a cast.
fn is_value_in_parentheses(code: Code, name: usize) -> bool {
    let mut before = code.significant(0..name).rev();
    let mut after = code.significant(name + 1..code.tokens.len());
    let is = |index: Option<usize>, texts: &[&str]| index.is_some_and(|at| code.is_in(at, texts));
    is(before.next(), &["("])
        && !before.next().is_some_and(|index| code.is_word(index))
        && is(after.next(), &[")"])
        && !is(after.next(), &["("])
}

/// The names of fields: `a->b`, `offsetof(foo_t, b)`.
fn fields(code: Code) -> Vec<usize> {
    let mut fields = Vec::new();
    let mut previous = None;
    // The number of open parentheses, and how many there were at each `offsetof`.
    let mut depth = 0;
    let mut offsets = Vec::new();
    for index in code.significant(0..code.tokens.len()) {
        let is_after = |texts: &[&str]| previous.is_some_and(|at| code.is_in(at, texts));
        if code.is(index, "(") {
            if is_after(&["offsetof", "__builtin_offsetof"]) {
                offsets.push(depth);
            }
            depth += 1;
        } else if code.is(index, ")") {
            depth -= 1;
            offsets.pop_if(|offset| *offset == depth);
        } else if code.is_word(index) {
            let is_offset = is_after(&[","]) && offsets.last().is_some_and(|at| at + 1 == depth);
            if is_offset || is_after(&[".", "->"]) {
                fields.push(index);
            }
        }
        previous = Some(index);
    }
    fields
}
