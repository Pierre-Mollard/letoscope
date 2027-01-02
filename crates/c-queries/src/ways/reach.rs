//! Whether the end of a function can be reached.

use std::collections::HashSet;

use super::Function;
use super::tree::{LoopKind, Statement};
use crate::late::is_late;

/// Whether the program can arrive somewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    No,
    /// A macro or a value decides it.
    Maybe,
    Yes,
}
use Reach::*;

/// What is after a statement, and after its loop or its `switch` because of a `break`.
#[derive(Clone, Copy)]
struct Out {
    next: Reach,
    breaks: Reach,
}

/// What a test is worth.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Test {
    Always,
    Never,
    /// A constant that isn't known: `while (FOREVER)`.
    Constant,
    Unknown,
}

pub struct Reacher<'f, 'w, 't> {
    function: &'f Function<'w, 't>,
    /// The labels that a `goto` leads to. `None` when it can be any of them.
    labels: Option<HashSet<String>>,
}

impl<'f, 'w, 't> Reacher<'f, 'w, 't> {
    pub fn new(function: &'f Function<'w, 't>) -> Self {
        let mut labels = Some(HashSet::new());
        function.body.each(&mut |one| match one {
            Statement::Goto(_, Some(at)) => {
                if let Some(labels) = &mut labels {
                    labels.insert(function.words.string(*at));
                }
            }
            Statement::Goto(_, None) => labels = None,
            _ => {}
        });
        Self { function, labels }
    }

    /// Whether the last brace can be reached.
    pub fn end(&self) -> Reach {
        self.after(&self.function.body, Yes).next
    }

    fn after(&self, one: &Statement, before: Reach) -> Out {
        if is_late() {
            return Out {
                next: Maybe,
                breaks: Maybe,
            };
        }
        let words = self.function.words;
        let on = |next: Reach| Out {
            next: next.min(before),
            breaks: No,
        };
        match one {
            Statement::Empty(_) => on(Yes),
            Statement::Block { list, .. } => self.all(list, before),
            Statement::Case { .. } | Statement::Default(_) => Out {
                next: Yes,
                breaks: No,
            },
            Statement::Label(at) => {
                let is_wanted = match &self.labels {
                    Some(labels) => labels.contains(&words.string(*at)),
                    None => true,
                };
                Out {
                    next: if is_wanted { Yes } else { before },
                    breaks: No,
                }
            }
            Statement::Goto(..) | Statement::Return(..) | Statement::Continue(_) => on(No),
            Statement::Break(_) => Out {
                next: No,
                breaks: before,
            },
            Statement::Simple(range) => on(self.function.after_simple(range)),
            Statement::Assembly(range) => {
                // `asm goto`, or an instruction that stops the processor.
                let is_plain = range.len() < 5;
                on(if is_plain { Yes } else { Maybe })
            }
            Statement::If {
                test, then, other, ..
            } => {
                let before = before.min(self.function.after_simple(test));
                let value = self.function.test(test);
                let limit = |is_taken: bool| match (value, is_taken) {
                    (Test::Always, false) | (Test::Never, true) => No,
                    (Test::Constant, _) => Maybe,
                    _ => Yes,
                };
                let first = self.after(then, before.min(limit(true)));
                let other = match other {
                    Some((_, other)) => self.after(other, before.min(limit(false))),
                    None => Out {
                        next: before.min(limit(false)),
                        breaks: No,
                    },
                };
                Out {
                    next: first.next.max(other.next),
                    breaks: first.breaks.max(other.breaks),
                }
            }
            Statement::Loop {
                kind, test, body, ..
            } => {
                let inside = self.after(body, before);
                let value = match kind {
                    LoopKind::Macro => Test::Constant,
                    LoopKind::For => self.function.test_of_for(test),
                    _ => self.function.test(test),
                };
                // The place where the test is.
                let at_test = match kind {
                    LoopKind::Do if !has_continue(body) => inside.next,
                    _ => before,
                };
                let ends = match value {
                    Test::Always => No,
                    Test::Constant => Maybe,
                    _ => self.function.after_simple(test),
                };
                on(at_test.min(ends).max(inside.breaks))
            }
            Statement::Switch { value, body, .. } => {
                let before = before.min(self.function.after_simple(value));
                let inside = self.after(body, No);
                let mut has_default = false;
                let mut has_names = false;
                each_case(body, &mut |one| match one {
                    Statement::Default(_) => has_default = true,
                    Statement::Case { value, .. } => {
                        has_names |= value.clone().any(|at| words.is_word(at));
                    }
                    _ => {}
                });
                // All the values of an `enum` can be there.
                let missing = match (has_default, has_names) {
                    (true, _) => No,
                    (_, true) => Maybe,
                    _ => Yes,
                };
                on(inside.next.max(inside.breaks).max(missing).min(before))
            }
        }
    }

    fn all(&self, list: &[Statement], before: Reach) -> Out {
        let mut out = Out {
            next: before,
            breaks: No,
        };
        for one in list {
            let after = self.after(one, out.next);
            out.next = after.next;
            out.breaks = out.breaks.max(after.breaks);
        }
        out
    }
}

/// A `continue` for this loop.
fn has_continue(body: &Statement) -> bool {
    match body {
        Statement::Continue(_) => true,
        Statement::Block { list, .. } => list.iter().any(has_continue),
        Statement::If { then, other, .. } => {
            has_continue(then) || other.as_ref().is_some_and(|(_, other)| has_continue(other))
        }
        Statement::Switch { body, .. } => has_continue(body),
        _ => false,
    }
}

/// The `case`s of a `switch`, and not those of another one inside.
pub fn each_case<'s>(body: &'s Statement, give: &mut dyn FnMut(&'s Statement)) {
    match body {
        Statement::Case { .. } | Statement::Default(_) => give(body),
        Statement::Block { list, .. } => list.iter().for_each(|one| each_case(one, give)),
        Statement::If { then, other, .. } => {
            each_case(then, give);
            if let Some((_, other)) = other {
                each_case(other, give);
            }
        }
        Statement::Loop { body, .. } => each_case(body, give),
        _ => {}
    }
}
