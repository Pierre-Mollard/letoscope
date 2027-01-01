//! The value of a variable, for all the configurations.

use std::rc::Rc;

use super::template::Template;
use crate::conditions::{Conditions, When};
use crate::text::Text;

/// What a Makefile gives to a variable. In one configuration, the value is made of the parts that are
/// there, in order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Variable {
    pub parts: Rc<Vec<Stored>>,
    /// When it has a value, even an empty one.
    pub defined: Defined,
    /// When it comes from `:=`: what is added is then replaced at once.
    pub simple: Defined,
    /// Whether some Makefile gives it with `=`: it is then not an option.
    pub is_assigned: bool,
    /// When its value doesn't come from a Makefile.
    pub origins: Vec<(When, Origin)>,
}

/// Where a value comes from, when no Makefile gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Origin {
    /// Make knows it by itself: `cc` for `CC`.
    Usual,
    /// The options.
    User,
    /// Another Makefile, which starts this one, exports it.
    Environment,
}

/// A condition that is false at first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Defined(pub When);

impl Default for Defined {
    fn default() -> Self {
        Self(When::NEVER)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Stored {
    pub when: When,
    pub body: Body,
}

#[derive(Clone, Debug)]
pub(crate) enum Body {
    /// `$(OTHER) a`, as it is written: it is replaced each time that the variable is used.
    Raw(Rc<Raw>),
    /// What is already replaced.
    Done(Rc<str>),
}

#[derive(Debug)]
pub(crate) struct Raw {
    pub text: Rc<str>,
    pub template: Rc<Template>,
}

impl Raw {
    pub fn new(text: &str) -> Rc<Self> {
        Rc::new(Self {
            text: text.into(),
            template: Rc::new(Template::read(text)),
        })
    }
}

impl Variable {
    /// A value that doesn't depend on anything.
    pub fn done(text: Text) -> Self {
        let parts = text.pieces.into_iter().map(|piece| Stored {
            when: piece.when,
            body: Body::Done(piece.text),
        });
        Self {
            parts: Rc::new(parts.collect()),
            defined: Defined(When::ALWAYS),
            simple: Defined(When::ALWAYS),
            is_assigned: true,
            origins: Vec::new(),
        }
    }

    /// Says that a Makefile changes it in some configurations.
    pub fn is_from_makefile(&mut self, conditions: &mut Conditions, when: When) {
        for (origin, _) in &mut self.origins {
            *origin = conditions.without(*origin, when);
        }
        self.origins.retain(|(origin, _)| *origin != When::NEVER);
    }

    /// Removes the value that it has in some configurations.
    pub fn clear(&mut self, conditions: &mut Conditions, when: When) {
        if when == When::ALWAYS {
            self.parts = Rc::default();
        } else {
            let parts = Rc::make_mut(&mut self.parts);
            for part in parts.iter_mut() {
                part.when = conditions.without(part.when, when);
            }
            parts.retain(|part| part.when != When::NEVER);
        }
        self.is_from_makefile(conditions, when);
        self.defined.0 = conditions.without(self.defined.0, when);
        self.simple.0 = conditions.without(self.simple.0, when);
    }

    /// Says that it has a value in some configurations, once its parts are added.
    pub fn define(&mut self, conditions: &mut Conditions, when: When, is_simple: bool) {
        self.defined.0 = conditions.or(self.defined.0, when);
        if is_simple {
            self.simple.0 = conditions.or(self.simple.0, when);
        }
    }

    pub fn add(&mut self, when: When, body: Body) {
        if when != When::NEVER {
            Rc::make_mut(&mut self.parts).push(Stored { when, body });
        }
    }

    pub fn add_text(&mut self, conditions: &mut Conditions, when: When, text: Text) {
        let parts = Rc::make_mut(&mut self.parts);
        parts.reserve(text.pieces.len());
        for piece in text.pieces {
            let when = conditions.and(when, piece.when);
            if when != When::NEVER {
                parts.push(Stored {
                    when,
                    body: Body::Done(piece.text),
                });
            }
        }
    }

    /// The space before what `+=` adds: outside of its condition, as the value is still a list.
    pub fn add_space(&mut self) {
        let is_space = |part: &Stored| {
            part.when == When::ALWAYS && matches!(&part.body, Body::Done(text) if **text == *" ")
        };
        if self.parts.last().is_some_and(|last| !is_space(last)) {
            self.add(When::ALWAYS, Body::Done(" ".into()));
        }
    }
}
