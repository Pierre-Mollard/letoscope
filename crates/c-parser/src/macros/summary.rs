//! What a definition does, without the details: its shape, and how it uses each argument.
//!
//! It is found by reading the definition with a new name as each argument.

use std::borrow::Cow;

use super::definition::{Definition, Part};
use super::expand::Run;
use super::lookup::Lookup;
use super::shape::{STATEMENTS, Shape, is_in, shape};
use super::text::{Item, Origin, Piece, Text};
use crate::code::Code;
use crate::declaration::{Declarations, words};
use crate::directive::Directives;
use crate::source::Source;
use crate::token::TokenKind;
use crate::uses::{UseKind, Uses};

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
    /// For each parameter.
    roles: Vec<Role>,
    is_variadic: bool,
    /// The words such as `static`, for an attribute.
    pub storage: Vec<Box<[u8]>>,
    /// `b` in `#define a b`.
    pub other_name: Option<Box<[u8]>>,
}

impl Summary {
    pub fn of<'l>(definition: &'l Definition, lookup: &Lookup<'l>, moment: usize) -> Self {
        let count = definition.parameters.unwrap_or(0);
        let other_name = match &definition.body[..] {
            [Part::Token(TokenKind::Word, name)] => Some(name.clone()),
            _ => None,
        };
        let mut summary = Self {
            shape: Shape::Syntax,
            roles: Vec::new(),
            is_variadic: definition.is_variadic,
            storage: Vec::new(),
            other_name,
        };
        if definition.pastes_parameter() {
            return summary;
        }
        let argument = |number: usize| Piece {
            kind: TokenKind::Word,
            text: Cow::Owned(format!("c_parser_argument_{number}").into_bytes()),
            origin: Origin::Original(number),
            context: definition.context,
            hidden: 0,
        };
        let arguments = (0..count).map(|number| vec![argument(number)]).collect();
        let rest = definition.is_variadic.then(|| count - 1);
        let run = Run::new(lookup, moment, rest);
        let Ok(items) = run.pieces(run.substitute(definition, &arguments, 0), 0, 0) else {
            // It is too long to say something: read as it is written.
            summary.shape = Shape::Value;
            summary.roles = vec![Role::Value; count];
            return summary;
        };
        if run.needs_arguments() {
            return summary;
        }
        summary.shape = shape(&items);
        if summary.shape == Shape::Attribute {
            let storage = items.iter().filter_map(|item| match item {
                Item::Piece(piece) if is_in(&piece.text, words::STORAGE) => {
                    Some((*piece.text).into())
                }
                _ => None,
            });
            summary.storage = storage.collect();
        }
        if summary.shape != Shape::Syntax && count > 0 {
            summary.roles = roles(&items, summary.shape, count);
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

/// Reads a definition where each argument is a name, to know how it is used.
fn roles(items: &[Item], shape: Shape, count: usize) -> Vec<Role> {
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

    let source = Source::new(&text.bytes);
    let tokens = source.tokens();
    let directives = Directives::read(&source, &tokens);
    let declarations = Declarations::read(&source, &tokens, &directives);
    let uses = Uses::read(&source, &tokens, &directives, &declarations);
    let code = Code {
        source: &source,
        tokens: &tokens,
    };

    let mut roles = vec![Role::Nothing; count];
    let mut add = |offset: usize, role: Role| {
        if let Some(Origin::Original(number)) = text.origin_at(offset) {
            roles[number] = roles[number].max(role);
        }
    };
    for used in &uses.list {
        let start = used.name.start;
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
        add(tokens[field].start, Role::Field);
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
