//! The value of the test of an `#if`, such as `VERSION >= 3 && defined(FAST)`, when the macros are known.

use c_parser::{Source, TokenKind};

use crate::selected::Macro;

/// Where the macros come from.
pub(crate) trait Context {
    fn get(&self, name: &str) -> Macro;
    /// Whether another macro is on, for one such as `IS_ENABLED`. `None` for any other name.
    fn is_enabled(&self, name: &str, about: &str) -> Option<bool>;
}

/// Without any macro.
struct Nothing;

impl Context for Nothing {
    fn get(&self, _: &str) -> Macro {
        Macro::default()
    }

    fn is_enabled(&self, _: &str, _: &str) -> Option<bool> {
        None
    }
}

pub(crate) fn constant(text: &str) -> Option<i64> {
    const DEEPEST: usize = 1;
    Expression::value(text, &Nothing, DEEPEST)
}

/// The value of a parameter, inside a macro that has some.
struct Inside<'c> {
    outside: &'c dyn Context,
    parameters: Vec<(String, Option<i64>)>,
}

/// `Err` when the text isn't understood. A value that isn't known is `None`: `A && 0` is still false.
type Value = Result<Option<i64>, ()>;

pub(crate) struct Expression<'c> {
    tokens: Vec<(TokenKind, String)>,
    at: usize,
    context: &'c dyn Context,
    parameters: &'c [(String, Option<i64>)],
    /// How many macros can still be inside this one.
    depth: usize,
}

impl<'c> Expression<'c> {
    pub fn value(text: &str, context: &'c dyn Context, depth: usize) -> Option<i64> {
        let inside = Inside {
            outside: context,
            parameters: Vec::new(),
        };
        inside.value(text, depth)
    }

    fn is_next(&mut self, text: &str) -> bool {
        let is_there = self
            .tokens
            .get(self.at)
            .is_some_and(|(_, next)| next == text);
        self.at += usize::from(is_there);
        is_there
    }

    fn next(&mut self) -> Result<(TokenKind, String), ()> {
        let token = self.tokens.get(self.at).cloned().ok_or(())?;
        self.at += 1;
        Ok(token)
    }

    fn whole(&mut self) -> Value {
        let condition = self.operators(0)?;
        if !self.is_next("?") {
            return Ok(condition);
        }
        let yes = self.whole()?;
        if !self.is_next(":") {
            return Err(());
        }
        let no = self.whole()?;
        Ok(match condition {
            Some(0) => no,
            Some(_) => yes,
            None => yes.filter(|_| yes == no),
        })
    }

    fn operators(&mut self, least: u8) -> Value {
        let mut left = self.one()?;
        while let Some((_, operator)) = self.tokens.get(self.at) {
            let operator = operator.clone();
            let Some(strength) = strength(&operator) else {
                break;
            };
            if strength < least {
                break;
            }
            self.at += 1;
            let right = self.operators(strength + 1)?;
            left = apply(&operator, left, right);
        }
        Ok(left)
    }

    fn one(&mut self) -> Value {
        let (kind, text) = self.next()?;
        match &*text {
            "!" => return Ok(self.one()?.map(|value| i64::from(value == 0))),
            "-" => return Ok(self.one()?.and_then(i64::checked_neg)),
            "~" => return Ok(self.one()?.map(|value| !value)),
            "+" => return self.one(),
            "(" => {
                let value = self.whole()?;
                return if self.is_next(")") {
                    Ok(value)
                } else {
                    Err(())
                };
            }
            "defined" => {
                let is_inside = self.is_next("(");
                let (_, name) = self.next()?;
                if is_inside && !self.is_next(")") {
                    return Err(());
                }
                return Ok(self.context.get(&name).is_defined.map(i64::from));
            }
            _ => {}
        }
        match kind {
            TokenKind::Word => self.name(&text),
            TokenKind::Number => Ok(Some(number(&text).ok_or(())?)),
            // `'a'`, and what isn't C.
            _ => Err(()),
        }
    }

    fn name(&mut self, name: &str) -> Value {
        let mut parameters = self.parameters.iter();
        if let Some((_, value)) = parameters.find(|(known, _)| known == name) {
            return Ok(*value);
        }
        if self
            .tokens
            .get(self.at)
            .is_some_and(|(_, next)| next == "(")
        {
            return self.call(name);
        }
        let found = self.context.get(name);
        match (found.is_defined, found.value) {
            // As the preprocessor does.
            (Some(false), _) => Ok(Some(0)),
            (_, Some(body)) if body.parameters.is_none() => Ok(self.inside(&body.text, Vec::new())),
            _ => Ok(None),
        }
    }

    /// `VERSION(5, 0)`
    fn call(&mut self, name: &str) -> Value {
        self.at += 1;
        let mut all: Vec<Vec<(TokenKind, String)>> = vec![Vec::new()];
        let mut depth = 0;
        loop {
            let token = self.next()?;
            match &*token.1 {
                ")" if depth == 0 => break,
                "," if depth == 0 => {
                    all.push(Vec::new());
                    continue;
                }
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            all.last_mut().ok_or(())?.push(token);
        }
        if let [one] = &all[..]
            && let [(TokenKind::Word, about)] = &one[..]
            && let Some(is_on) = self.context.is_enabled(name, about)
        {
            return Ok(Some(i64::from(is_on)));
        }
        let found = self.context.get(name);
        let Some(body) = found.value else {
            return Ok(None);
        };
        let Some(parameters) = &body.parameters else {
            return Ok(None);
        };
        if parameters.len() != all.len() || body.text.contains('#') {
            return Ok(None);
        }
        let values = all.into_iter().map(|tokens| {
            let mut one = Expression {
                tokens,
                at: 0,
                context: self.context,
                parameters: self.parameters,
                depth: self.depth,
            };
            one.whole().ok().flatten()
        });
        let given = parameters.iter().cloned().zip(values).collect();
        Ok(self.inside(&body.text, given))
    }

    /// The value of the text of a macro.
    fn inside(&self, text: &str, parameters: Vec<(String, Option<i64>)>) -> Option<i64> {
        let inside = Inside {
            outside: self.context,
            parameters,
        };
        inside.value(text, self.depth.checked_sub(1)?)
    }
}

impl Inside<'_> {
    fn value(&self, text: &str, depth: usize) -> Option<i64> {
        let source = Source::new(text.as_bytes());
        let tokens = source.tokens();
        let tokens = tokens.iter().filter(|token| token.kind.is_significant());
        let tokens = tokens.map(|token| {
            let text = String::from_utf8_lossy(&source.text(token)).into_owned();
            (token.kind, text)
        });
        let mut expression = Expression {
            tokens: tokens.collect(),
            at: 0,
            context: self.outside,
            parameters: &self.parameters,
            depth,
        };
        let value = expression.whole().ok()?;
        value.filter(|_| expression.at == expression.tokens.len())
    }
}

fn strength(operator: &str) -> Option<u8> {
    Some(match operator {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        "<" | ">" | "<=" | ">=" => 7,
        "<<" | ">>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        _ => return None,
    })
}

fn apply(operator: &str, left: Option<i64>, right: Option<i64>) -> Option<i64> {
    match (operator, left, right) {
        ("&&", Some(0), _) | ("&&", _, Some(0)) => return Some(0),
        ("||", Some(one), _) | ("||", _, Some(one)) if one != 0 => return Some(1),
        _ => {}
    }
    let (left, right) = (left?, right?);
    let is = |value: bool| Some(i64::from(value));
    match operator {
        "&&" => is(left != 0 && right != 0),
        "||" => is(left != 0 || right != 0),
        "|" => Some(left | right),
        "^" => Some(left ^ right),
        "&" => Some(left & right),
        "==" => is(left == right),
        "!=" => is(left != right),
        "<" => is(left < right),
        ">" => is(left > right),
        "<=" => is(left <= right),
        ">=" => is(left >= right),
        "<<" => left.checked_shl(u32::try_from(right).ok()?),
        ">>" => left.checked_shr(u32::try_from(right).ok()?),
        "+" => left.checked_add(right),
        "-" => left.checked_sub(right),
        "*" => left.checked_mul(right),
        "/" => left.checked_div(right),
        "%" => left.checked_rem(right),
        _ => None,
    }
}

fn number(text: &str) -> Option<i64> {
    let text = text.replace('\'', "").to_ascii_lowercase();
    let is_hexadecimal = text.starts_with("0x");
    let text = text.trim_end_matches(['u', 'l']);
    match text {
        _ if is_hexadecimal => i64::from_str_radix(&text[2..], 16).ok(),
        _ if text.starts_with("0b") => i64::from_str_radix(&text[2..], 2).ok(),
        _ if text.len() > 1 && text.starts_with('0') => i64::from_str_radix(text, 8).ok(),
        _ => text.parse().ok(),
    }
}
