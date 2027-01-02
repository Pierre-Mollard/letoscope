//! The statements of a function.

use std::ops::Range;

use super::macros::Effect;
use super::words::Words;
use crate::late::is_late;

/// A statement. The numbers are the ones of its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Statement {
    /// `;`
    Empty(usize),
    Block {
        range: Range<usize>,
        list: Vec<Statement>,
    },
    If {
        at: usize,
        /// Between the parentheses.
        test: Range<usize>,
        then: Box<Statement>,
        /// With its `else`.
        other: Option<(usize, Box<Statement>)>,
    },
    Loop {
        at: usize,
        kind: LoopKind,
        test: Range<usize>,
        body: Box<Statement>,
    },
    Switch {
        at: usize,
        value: Range<usize>,
        body: Box<Statement>,
    },
    /// Without the statement that comes after it.
    Case {
        at: usize,
        value: Range<usize>,
    },
    Default(usize),
    Label(usize),
    /// `None` for `goto *a;`.
    Goto(usize, Option<usize>),
    Break(usize),
    Continue(usize),
    /// Its value.
    Return(usize, Range<usize>),
    /// An expression, or a declaration, without its `;`.
    Simple(Range<usize>),
    /// Assembly.
    Assembly(Range<usize>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopKind {
    While,
    /// The test is after the body.
    Do,
    For,
    /// `list_for_each(a, b) { ... }`: what it does isn't sure.
    Macro,
}

pub struct Reader<'w, 't> {
    pub words: &'w Words<'t>,
    /// What a name can hide.
    pub effect: &'w dyn Fn(&str) -> Effect,
}

/// More blocks than this in each other isn't written by hand.
const DEEPEST: usize = 200;

impl Reader<'_, '_> {
    /// The statements of a block, from its `{`. `None` when something isn't understood.
    pub fn block(&self, open: usize) -> Option<Statement> {
        self.block_at(open, DEEPEST)
    }

    fn block_at(&self, open: usize, deepest: usize) -> Option<Statement> {
        let close = self.words.pair(open)?;
        let mut list = Vec::new();
        let mut at = open + 1;
        while at < close {
            let (one, next) = self.statement(at, deepest.checked_sub(1)?)?;
            list.push(one);
            at = next;
        }
        (at == close).then_some(Statement::Block {
            range: open..close + 1,
            list,
        })
    }

    /// The parentheses after a word: what is inside, and what is after them.
    fn inside(&self, at: usize) -> Option<(Range<usize>, usize)> {
        let open = at + 1;
        let close = self
            .words
            .pair(open)
            .filter(|_| self.words.is(open, &["("]))?;
        Some((open + 1..close, close + 1))
    }

    fn semicolon(&self, at: usize) -> Option<usize> {
        self.words.is(at, &[";"]).then_some(at + 1)
    }

    /// The statement of an `if` or of a loop. A label is a block with what it leads to.
    fn body(&self, at: usize, deepest: usize) -> Option<(Statement, usize)> {
        let (first, mut next) = self.statement(at, deepest)?;
        let is_label = |one: &Statement| {
            matches!(
                one,
                Statement::Label(_) | Statement::Case { .. } | Statement::Default(_)
            )
        };
        if !is_label(&first) {
            return Some((first, next));
        }
        let mut list = vec![first];
        while list.last().is_some_and(is_label) {
            let (one, end) = self.statement(next, deepest)?;
            list.push(one);
            next = end;
        }
        let range = at..next;
        Some((Statement::Block { range, list }, next))
    }

    /// The statement at a place, and the place after it.
    fn statement(&self, at: usize, deepest: usize) -> Option<(Statement, usize)> {
        let words = self.words;
        let deepest = deepest.checked_sub(1).filter(|_| !is_late())?;
        let lone = |statement: Statement| Some((statement, self.semicolon(at + 1)?));
        match words.raw(at) {
            b";" => Some((Statement::Empty(at), at + 1)),
            b"{" => Some((self.block_at(at, deepest)?, words.pair(at)? + 1)),
            b"" | b"}" | b")" | b"]" | b"else" => None,
            b"if" => {
                let (test, next) = self.inside(at)?;
                let then = self.body(next, deepest)?;
                self.choice(at, test, then, deepest)
            }
            b"while" | b"for" => {
                let (test, next) = self.inside(at)?;
                let (body, next) = self.body(next, deepest)?;
                let kind = match words.raw(at) {
                    b"for" => LoopKind::For,
                    _ => LoopKind::While,
                };
                let body = Box::new(body);
                let one = Statement::Loop {
                    at,
                    kind,
                    test,
                    body,
                };
                Some((one, next))
            }
            b"do" => {
                let (body, next) = self.body(at + 1, deepest)?;
                if !words.is(next, &["while"]) {
                    return None;
                }
                let (test, next) = self.inside(next)?;
                // `do { } while (0)` in the arguments of a macro has no `;`.
                let next = self.semicolon(next)?;
                let one = Statement::Loop {
                    at,
                    kind: LoopKind::Do,
                    test,
                    body: Box::new(body),
                };
                Some((one, next))
            }
            b"switch" => {
                let (value, next) = self.inside(at)?;
                let (body, next) = self.body(next, deepest)?;
                let body = Box::new(body);
                Some((Statement::Switch { at, value, body }, next))
            }
            b"case" => {
                let mut choices = 0;
                let mut end = at + 1;
                loop {
                    match words.raw(end) {
                        b"(" | b"[" => end = words.pair(end)?,
                        b"?" => choices += 1,
                        b":" if choices == 0 => break,
                        b":" => choices -= 1,
                        b";" | b"{" | b"}" | b"" => return None,
                        _ => {}
                    }
                    end += 1;
                }
                let value = at + 1..end;
                Some((Statement::Case { at, value }, end + 1))
            }
            b"default" if words.is(at + 1, &[":"]) => Some((Statement::Default(at), at + 2)),
            b"break" => lone(Statement::Break(at)),
            b"continue" => lone(Statement::Continue(at)),
            b"goto" => {
                if words.is(at + 1, &["*"]) {
                    let end = self.end_of_simple(at + 1)?;
                    return Some((Statement::Goto(at, None), self.semicolon(end)?));
                }
                let next = self.semicolon(at + 2)?;
                Some((Statement::Goto(at, Some(at + 1)), next))
            }
            b"return" => {
                let end = self.end_of_simple(at + 1)?;
                Some((Statement::Return(at, at + 1..end), self.semicolon(end)?))
            }
            b"asm" | b"__asm__" | b"__asm" => {
                let end = self.end_of_simple(at)?;
                Some((Statement::Assembly(at..end), self.semicolon(end)?))
            }
            _ if words.is_word(at) => self.with_word(at, deepest),
            _ => self.simple(at),
        }
    }

    /// An `if`, whose first statement is already read, with the place after it.
    fn choice(
        &self,
        at: usize,
        test: Range<usize>,
        (then, mut next): (Statement, usize),
        deepest: usize,
    ) -> Option<(Statement, usize)> {
        let mut other = None;
        if self.words.is(next, &["else"]) {
            let (one, end) = self.body(next + 1, deepest)?;
            other = Some((next, Box::new(one)));
            next = end;
        }
        let then = Box::new(then);
        let one = Statement::If {
            at,
            test,
            then,
            other,
        };
        Some((one, next))
    }

    /// Starts with a name: a label, a macro that is a loop, a declaration...
    fn with_word(&self, at: usize, deepest: usize) -> Option<(Statement, usize)> {
        let words = self.words;
        if words.is(at + 1, &[":"]) {
            // `HSPACE_CASES:`, for `case ' ': case '\t'`.
            if (self.effect)(&words.string(at)).is_case {
                let value = at..at + 1;
                return Some((Statement::Case { at, value }, at + 2));
            }
            return Some((Statement::Label(at), at + 2));
        }
        let (test, next) = match self.inside(at) {
            Some(found) => found,
            // `forever { ... }`
            None if words.is(at + 1, &["{"]) && !words.is(at, &["struct", "union", "enum"]) => {
                (at + 1..at + 1, at + 1)
            }
            None => return self.simple(at),
        };
        let effect = (self.effect)(&words.string(at));
        if words.is(next, &["{"]) || self.is_start(next) && effect.is_test {
            // `if_likely(a) { ... } else { ... }`
            let (body, end) = self.body(next, deepest)?;
            if effect.is_choice || !effect.is_loop && words.is(end, &["else"]) {
                // Reading it again would double the time at each macro that is inside another one.
                return self.choice(at, test, (body, end), deepest);
            }
            let one = Statement::Loop {
                at,
                kind: LoopKind::Macro,
                test,
                body: Box::new(body),
            };
            return Some((one, end));
        }
        // `SAVE(a)`, whose macro has its own `;`.
        let is_apart =
            words.is(next, &["}"]) || self.is_start(next) && !words.is_same_line(next - 1, next);
        if is_apart && (effect.has_statements || words.is(next, &["}"])) {
            return Some((Statement::Simple(at..next), next));
        }
        // It has no `;`, nor anything that could have one: a loop whose macro is too hard to follow.
        // `TYPE(a)`, then `name;` on the next line, is a declaration.
        let is_type = words.is_word(next) && words.is(next + 1, &[";", "=", ",", "["]);
        if is_apart && effect.is_macro && !is_type {
            let (body, end) = self.body(next, deepest)?;
            let one = Statement::Loop {
                at,
                kind: LoopKind::Macro,
                test,
                body: Box::new(body),
            };
            return Some((one, end));
        }
        self.simple(at)
    }

    /// Whether a statement can start there, when it can't be the rest of an expression.
    fn is_start(&self, at: usize) -> bool {
        self.words.is_word(at) || self.words.is(at, &["{", ";", "++", "--"])
    }

    fn simple(&self, at: usize) -> Option<(Statement, usize)> {
        let end = self.end_of_simple(at)?;
        if let Some(next) = self.semicolon(end) {
            return Some((Statement::Simple(at..end), next));
        }
        // `FALLTHROUGH }`
        (end == at + 1 && (self.effect)(&self.words.string(at)) != Effect::default())
            .then_some((Statement::Simple(at..end), end))
    }

    /// The place of the `;`, or of what can't be in an expression.
    fn end_of_simple(&self, at: usize) -> Option<usize> {
        let words = self.words;
        let mut end = at;
        loop {
            match words.raw(end) {
                b"(" | b"[" | b"{" => end = words.pair(end)?,
                b";" | b"}" => return Some(end),
                b"" | b")" | b"]" => return None,
                b"if" | b"while" | b"for" | b"do" | b"switch" | b"case" | b"return" | b"goto"
                | b"break" | b"continue" | b"else" => {
                    return (end > at).then_some(end);
                }
                _ => {}
            }
            end += 1;
        }
    }
}

impl Statement {
    /// Gives each statement to a function, from the outside to the inside.
    pub fn each<'s>(&'s self, give: &mut dyn FnMut(&'s Statement)) {
        give(self);
        match self {
            Self::Block { list, .. } => list.iter().for_each(|one| one.each(give)),
            Self::If { then, other, .. } => {
                then.each(give);
                if let Some((_, other)) = other {
                    other.each(give);
                }
            }
            Self::Loop { body, .. } | Self::Switch { body, .. } => body.each(give),
            _ => {}
        }
    }

    /// Its first word.
    pub fn start(&self) -> usize {
        match self {
            Self::Empty(at)
            | Self::Default(at)
            | Self::Label(at)
            | Self::Goto(at, _)
            | Self::Break(at)
            | Self::Continue(at)
            | Self::Return(at, _)
            | Self::If { at, .. }
            | Self::Loop { at, .. }
            | Self::Switch { at, .. }
            | Self::Case { at, .. } => *at,
            Self::Block { range, .. } | Self::Simple(range) | Self::Assembly(range) => range.start,
        }
    }
}
