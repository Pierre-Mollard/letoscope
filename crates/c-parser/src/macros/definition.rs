//! What is written after `#define`.

use crate::{saved_enum, saved_struct};
use std::borrow::Cow;

use super::local::hash;
use super::text::{Context, Origin, Piece};
use crate::code::{Code, Shape};
use crate::declaration::words::ALIAS;
use crate::directive::Macro;
use crate::mark::Mark;
use crate::token::{Token, TokenKind};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Definition {
    /// The header that contains it, or the file being read.
    pub context: Context,
    /// The number of parameters, `...` included. `None` for a macro used without parentheses.
    pub parameters: Option<usize>,
    /// The last parameter takes all the remaining arguments.
    pub is_variadic: bool,
    pub body: Vec<Part>,
    /// Only used when nobody else defined the same name: `#ifndef A`, `#define A`.
    pub is_default: bool,
    /// Whether it can change how the code is read.
    pub is_useful: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Part {
    Token(TokenKind, Mark, Box<[u8]>),
    Parameter(usize),
    /// `#a`
    Text,
    /// `##`
    Paste,
}

/// Counting arguments takes one number for each one: `COUNT(a, b, 3, 2, 1, 0)`.
const MAX_NAME: usize = 100;
/// The end of the names that contain a number given by the compiler.
const UNIQUE: &[u8] = b"__COUNTER__";

pub(super) type Arguments<'t> = Vec<Vec<Piece<'t>>>;

impl Definition {
    pub fn read(code: Code, written: &Macro, is_default: bool, context: Context) -> Self {
        let text = |token: &Token| code.source.text(token);
        let mut names: Vec<_> = written.parameters.iter().flatten().map(text).collect();
        // `a, ...` and not `a...`, where the last name is the one of all the arguments.
        let has_no_name = written
            .parameters
            .iter()
            .flatten()
            .last()
            .is_none_or(|last| {
                let after = code.index_at(last.start()) + 1;
                let next = code.significant(after..written.body.start).next();
                next.is_some_and(|next| code.is(next, ","))
            });
        if written.variadic && has_no_name {
            names.push(b"__VA_ARGS__".into());
        }
        let mut indexes: Vec<_> = code.significant(written.body.clone()).collect();
        if indexes
            .iter()
            .any(|&index| code.mark(index) == Mark::Attribute)
        {
            open_aliases(code, &mut indexes);
        }
        let mut body = Vec::with_capacity(indexes.len());
        let mut at = 0;
        while at < indexes.len() {
            let index = indexes[at];
            at += 1;
            let text = code.text(index);
            let parameter = names.iter().position(|name| *name == text);
            body.push(if let Some(number) = parameter {
                Part::Parameter(number)
            } else if code.is_in(index, &["##", "%:%:"]) {
                Part::Paste
            } else if code.is_in(index, &["#", "%:"]) && written.parameters.is_some() {
                if indexes.get(at).is_some_and(|&next| code.is_word(next)) {
                    at += 1;
                }
                Part::Text
            } else {
                {
                    let token = &code.tokens[index];
                    Part::Token(token.kind, token.mark(), (*text).into())
                }
            });
        }
        Self {
            context,
            parameters: written.parameters.as_ref().map(|_| names.len()),
            is_variadic: written.variadic,
            body,
            is_default,
            is_useful: Self::is_useful(code, written),
        }
    }

    /// `.align 4`: a directive of the assembler. In C, `.a = 1` gives a value to a field.
    pub fn is_assembly(code: Code, written: &Macro) -> bool {
        let mut body = code.significant(written.body.clone());
        let (Some(dot), Some(name), Some(after)) = (body.next(), body.next(), body.next()) else {
            return false;
        };
        let is_operand = |index| {
            code.is_word(index)
                || matches!(
                    code.tokens[index].kind,
                    TokenKind::Number | TokenKind::String
                )
        };
        code.is(dot, ".") && code.is_word(name) && is_operand(after)
    }

    /// `b` in `#define a b`.
    pub fn other_name(&self) -> Option<&[u8]> {
        match &self.body[..] {
            [Part::Token(TokenKind::Word, _, name)] => Some(name),
            _ => None,
        }
    }

    /// The names of the structures that are written in it.
    pub fn tags(&self) -> impl Iterator<Item = &[u8]> {
        self.body.windows(2).filter_map(|part| match part {
            [
                Part::Token(_, Mark::Tag, _),
                Part::Token(TokenKind::Word, _, name),
            ] => Some(&**name),
            _ => None,
        })
    }

    /// `.field = PARAMETER`, or `a->field = PARAMETER`
    pub fn writes_field(&self, field: &[u8]) -> bool {
        let is_end = |part: &Part| matches!(part, Part::Token(_, Mark::Comma | Mark::Semicolon, _));
        self.body.windows(3).enumerate().any(|(at, part)| {
            let [
                Part::Token(_, Mark::Access, _),
                Part::Token(_, _, name),
                Part::Token(_, _, sign),
            ] = part
            else {
                return false;
            };
            let value = self.body[at + 3..].iter().take_while(|part| !is_end(part));
            let mut value = value.map(|part| matches!(part, Part::Parameter(_)));
            **name == *field && **sign == *b"=" && value.any(|is_parameter| is_parameter)
        })
    }

    pub fn names(&self) -> impl Iterator<Item = &[u8]> {
        self.body.iter().filter_map(|part| match part {
            Part::Token(TokenKind::Word, _, name) => Some(&**name),
            _ => None,
        })
    }

    /// Whether it writes something in a field, or has a list of values.
    pub fn can_store(&self) -> bool {
        let mark = |part: &Part| match part {
            Part::Token(_, mark, _) => *mark,
            _ => Mark::None,
        };
        let is =
            |part: &Part, text: &[u8]| matches!(part, Part::Token(_, _, own) if **own == *text);
        let is_field = |part: &[Part]| mark(&part[0]) == Mark::Access && is(&part[2], b"=");
        if self.body.windows(3).any(is_field) {
            return true;
        }
        // The brackets that are open: whether they are braces, without a semicolon until now.
        let mut open: Vec<bool> = Vec::new();
        for part in &self.body {
            match mark(part) {
                Mark::Comma if open.last().is_none_or(|is_list| *is_list) => return true,
                Mark::Open(shape) => open.push(shape == Shape::Curly),
                Mark::Close(shape) => {
                    let is_list = open.pop().unwrap_or(false);
                    if is_list && shape == Shape::Curly {
                        return true;
                    }
                }
                _ if is(part, b";") => {
                    if let Some(is_list) = open.last_mut() {
                        *is_list = false;
                    }
                }
                _ => {}
            }
        }
        false
    }

    pub fn is_same(&self, other: &Self) -> bool {
        self.parameters == other.parameters && self.body == other.body
    }

    /// Whether it can change how the code is read. Most macros are only names for a value, and
    /// leaving them out matters: a project like Linux has millions of them.
    pub fn is_useful(code: Code, written: &Macro) -> bool {
        if written.parameters.is_some() {
            return true;
        }
        let mut body = code.significant(written.body.clone());
        let Some(first) = body.next() else {
            return true;
        };
        let is_literal = |index: usize| {
            use TokenKind::*;
            matches!(code.tokens[index].kind, Number | String | Character)
        };
        let Some(second) = body.next() else {
            // `#define a a`: only there for `#ifdef a`.
            return match code.tokens[first].kind {
                TokenKind::Word => code.text(first) != code.source.text(&written.name),
                // `#define BEGIN {`
                kind => kind == TokenKind::Symbol,
            };
        };
        let mut is_value = code.is(first, "(");
        for index in [first, second].into_iter().chain(body) {
            if code.is_in(index, &["{", "}", ";", ","]) || code.mark(index).is_attribute() {
                return true;
            }
            is_value |= is_literal(index);
        }
        !is_value
    }

    /// Whether it opens brackets without closing them, or the opposite.
    pub fn changes_brackets(&self) -> bool {
        let mut depth = 0;
        for part in &self.body {
            if let Part::Token(_, mark, _) = part {
                match mark {
                    Mark::Open(_) => depth += 1,
                    // Before what it closes: `} else {`
                    Mark::Close(_) if depth == 0 => return true,
                    Mark::Close(_) => depth -= 1,
                    _ => {}
                }
            }
        }
        depth > 0
    }

    /// Whether it does the same as another one, whatever the number of its header is.
    pub fn is_same_text(&self, other: &Self) -> bool {
        self.parameters == other.parameters
            && self.is_variadic == other.is_variadic
            && self.is_default == other.is_default
            && self.is_useful == other.is_useful
            && self.body == other.body
    }

    /// The hashes of the names in it.
    pub fn words(&self) -> impl Iterator<Item = u64> {
        self.body.iter().filter_map(|part| match part {
            Part::Token(TokenKind::Word, _, text) => Some(hash(text)),
            _ => None,
        })
    }

    /// Whether a name is made with a parameter: `sys_##name`.
    pub fn pastes_parameter(&self) -> bool {
        let is_parameter = |part: Option<&Part>| matches!(part, Some(Part::Parameter(_)));
        self.body.iter().enumerate().any(|(at, part)| {
            let before = at.checked_sub(1).and_then(|at| self.body.get(at));
            // `, ##__VA_ARGS__` makes no name.
            let is_after_comma = matches!(before, Some(Part::Token(_, _, text)) if **text == *b",")
                && self.is_variadic;
            *part == Part::Paste
                && !is_after_comma
                && (is_parameter(before) || is_parameter(self.body.get(at + 1)))
        })
    }

    /// Whether `##` takes the last parameter as it is written: `a##__VA_ARGS__`, and not `, ##__VA_ARGS__`.
    pub fn pastes_last(&self) -> bool {
        let last = self.parameters.and_then(|count| count.checked_sub(1));
        self.body.iter().enumerate().any(|(at, part)| {
            let is_last = matches!(part, Part::Parameter(number) if Some(*number) == last);
            let before = |count: usize| at.checked_sub(count).and_then(|at| self.body.get(at));
            let is_after_comma =
                matches!(before(2), Some(Part::Token(_, _, text)) if **text == *b",");
            is_last
                && (self.body.get(at + 1) == Some(&Part::Paste)
                    || before(1) == Some(&Part::Paste) && !is_after_comma)
        })
    }

    /// Whether it is short enough to be only a name: `a##b`, `PASTE(a, b)`.
    pub fn can_be_name(&self) -> bool {
        let is_simple = |part: &Part| match part {
            Part::Token(kind, _, text) => {
                matches!(kind, TokenKind::Word | TokenKind::Number)
                    || matches!(&**text, b"(" | b")" | b",")
            }
            Part::Parameter(_) | Part::Paste => true,
            Part::Text => false,
        };
        self.body.len() <= MAX_NAME && self.body.iter().all(is_simple)
    }

    /// Groups the arguments as the parameters. `None` when their number is wrong.
    pub fn fit<'c, 't>(&self, arguments: &'c Arguments<'t>) -> Option<Cow<'c, Arguments<'t>>> {
        let expected = self.parameters?;
        let is_empty = arguments.len() == 1 && arguments[0].is_empty();
        if expected == 0 {
            return is_empty.then(|| Cow::Owned(Vec::new()));
        }
        let mut arguments = Cow::Borrowed(arguments);
        if self.is_variadic && arguments.len() != expected {
            let arguments = arguments.to_mut();
            if arguments.len() + 1 == expected {
                arguments.push(Vec::new());
            }
            if arguments.len() > expected {
                let others = arguments.split_off(expected);
                for other in others {
                    let last = &mut arguments[expected - 1];
                    last.push(Piece::symbol(","));
                    last.extend(other);
                }
            }
        }
        (arguments.len() == expected).then_some(arguments)
    }

    /// The body, with the arguments at the place of the parameters. Next to `##`, C takes the
    /// arguments as they are written. Elsewhere, `prepare` can give what replaces one,
    /// from its number.
    pub fn substitute<'t>(
        &'t self,
        arguments: &Arguments<'t>,
        hidden: u32,
        prepare: impl Fn(usize) -> Option<Piece<'t>>,
    ) -> Vec<Piece<'t>> {
        let mut out: Vec<Piece> = Vec::with_capacity(self.body.len());
        // After `##`, the length of what is before it.
        let mut paste_after = None;
        // Whether the last part gave nothing, with what `##` joins to it: `a##b` when both are empty.
        let mut is_nothing = false;
        // The parentheses of `__VA_OPT__(...)`, to remove or with all their content.
        let mut optional: Option<(usize, bool)> = None;
        // Whether nothing of this content is used so far.
        let mut is_group_empty = false;
        for (at, part) in self.body.iter().enumerate() {
            let is_text = |part: &Part, text: &str| match part {
                Part::Token(_, _, known) => **known == *text.as_bytes(),
                _ => false,
            };
            let is = |text: &str| is_text(part, text);
            if let Some((depth, is_kept)) = &mut optional {
                if is("(") {
                    *depth += 1;
                    if *depth == 1 {
                        continue;
                    }
                } else if is(")") {
                    *depth -= 1;
                    if *depth == 0 {
                        optional = None;
                        if is_group_empty {
                            // Like an empty argument.
                            is_nothing |= paste_after.take().is_none();
                        }
                        continue;
                    }
                }
                if !*is_kept {
                    continue;
                }
            } else if self.is_variadic
                && is("__VA_OPT__")
                && self.body.get(at + 1).is_some_and(|next| is_text(next, "("))
            {
                let has_arguments = arguments.last().is_some_and(|last| !last.is_empty());
                optional = Some((0, has_arguments));
                is_group_empty = true;
                continue;
            }
            let start = out.len();
            match part {
                Part::Paste => {
                    paste_after = Some(start);
                    continue;
                }
                Part::Token(kind, mark, text) => out.push(Piece {
                    kind: *kind,
                    mark: *mark,
                    text: Cow::Borrowed(text),
                    origin: Origin::Definition,
                    context: self.context,
                    hidden,
                }),
                Part::Text => out.push(Piece::new(TokenKind::String, "\"\"")),
                Part::Parameter(number) => {
                    let is_paste = |part: Option<&Part>| part == Some(&Part::Paste);
                    let is_pasted = is_paste(self.body.get(at + 1))
                        || is_paste(at.checked_sub(1).and_then(|at| self.body.get(at)));
                    let argument = &arguments[*number];
                    let prepared = (!is_pasted).then(|| prepare(*number)).flatten();
                    match prepared {
                        Some(piece) => out.push(piece),
                        None => out.extend_from_slice(argument),
                    }
                }
            }
            is_group_empty = false;
            let was_nothing = is_nothing;
            is_nothing = out.len() == start && (paste_after.is_none() || was_nothing);
            let Some(left) = paste_after.take().filter(|&left| left > 0) else {
                continue;
            };
            let is_rest = self.is_variadic
                && matches!(part, Part::Parameter(number) if number + 1 == arguments.len());
            if is_rest && *out[left - 1].text == *b"," {
                // `, ##__VA_ARGS__`: without arguments, there is no comma either.
                if out.len() == start {
                    out.pop();
                }
            } else if out.len() > start && !was_nothing {
                let right = out.remove(left);
                let pasted = paste(&out[left - 1], &right, self.context, hidden);
                out[left - 1] = pasted;
            }
        }
        out
    }
}

/// Removes what makes a string in `alias(#name)` and `alias(TEXT(PREFIX##name))`, so that the
/// name can be read.
fn open_aliases(code: Code, indexes: &mut Vec<usize>) {
    let mut from = 0;
    while let Some(at) = indexes[from..]
        .iter()
        .position(|&index| code.is_in(index, ALIAS))
    {
        let open = from + at + 1;
        from = open;
        let is = |at: usize, text: &str| indexes.get(at).is_some_and(|&index| code.is(index, text));
        if !is(open, "(") {
            continue;
        }
        if is(open + 1, "#") || is(open + 1, "%:") {
            indexes.remove(open + 1);
        } else if is(open + 2, "(") {
            let mut depth = 0;
            let close = (open + 2..indexes.len()).find(|&at| {
                depth += isize::from(is(at, "(")) - isize::from(is(at, ")"));
                depth == 0
            });
            if let Some(close) = close {
                indexes.remove(close);
                indexes.drain(open + 1..open + 3);
            }
        }
    }
}

fn paste<'t>(left: &Piece<'t>, right: &Piece<'t>, context: Context, hidden: u32) -> Piece<'t> {
    let mut sides = [left, right].into_iter();
    // Another name each time: nobody else can use it.
    let is_unique = |piece: &Piece| {
        let is_number = matches!(&*piece.text, b"__COUNTER__" | b"__LINE__");
        is_number || piece.text.ends_with(UNIQUE)
    };
    if sides.clone().any(is_unique) {
        let left = left.text.strip_suffix(UNIQUE).unwrap_or(&left.text);
        return Piece {
            kind: TokenKind::Word,
            mark: Mark::None,
            text: [left, UNIQUE].concat().into(),
            origin: Origin::Definition,
            context,
            hidden,
        };
    }
    let origin = sides.find_map(|piece| match piece.origin {
        // `8` in `NAME(8)`, for `read##8`.
        Origin::Original(index) | Origin::Pasted(index)
            if piece.is_word() || piece.kind == TokenKind::Number =>
        {
            Some(index)
        }
        _ => None,
    });
    let kind = match left.kind {
        TokenKind::Word | TokenKind::Number => left.kind,
        _ => right.kind,
    };
    let text = [&*left.text, &*right.text].concat();
    Piece {
        kind,
        mark: match kind {
            TokenKind::Word => Mark::of_word(&text),
            TokenKind::Symbol => Mark::of_symbol(&text),
            _ => Mark::None,
        },
        text: text.into(),
        origin: origin.map_or(Origin::Definition, Origin::Pasted),
        context,
        hidden,
    }
}

saved_struct!(Definition {
    context,
    parameters,
    is_variadic,
    body,
    is_default,
    is_useful
});
saved_enum!(Part {
    Token(kind, mark, text) = 0,
    Parameter(number) = 1,
    Text = 2,
    Paste = 3,
});
