//! What a macro can hide: a loop, a `return`, a function that never returns.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use c_linker::types::Spot;
use c_linker::{FileId, Kind, Place};
use c_parser::{Source, Token, TokenKind};

use crate::attributes::{Attributes, Meaning};
use crate::known::Known;

/// What the name of a macro, or of a function, can do to the way through the code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effect {
    /// It is a macro of the project or of the system.
    pub is_macro: bool,
    /// Nothing declares it: it can be anything.
    pub is_unknown: bool,
    /// It can end the function, or go somewhere else in it: `return`, `goto`, `break`, `exit()`.
    pub can_leave: bool,
    /// A function that never returns.
    pub never_returns: bool,
    /// It waits for a statement after its parentheses: `for (...)`, `if (...)`.
    pub is_test: bool,
    /// This is an `if`.
    pub is_choice: bool,
    /// It has a `for` or a `while`.
    pub is_loop: bool,
    /// It starts with a `case`: `case 1: case 2`.
    pub is_case: bool,
    /// It can contain anything that is not a value: a declaration, or some statements.
    pub has_statements: bool,
}

/// The names in the text of a macro, and of those that it uses.
#[derive(Debug, Default)]
pub struct Hidden {
    names: HashSet<String>,
    /// `small_##name`: all that starts, or ends, with some letters.
    starts: Vec<String>,
    ends: Vec<String>,
    /// It has a `##`.
    pub is_joined: bool,
}

impl Hidden {
    /// Whether it can be the name of a local variable.
    pub fn contains(&self, name: &str) -> bool {
        self.names.contains(name)
            || self.starts.iter().any(|start| name.starts_with(&**start))
            || self.ends.iter().any(|end| name.ends_with(&**end))
    }
}

/// The functions of the C library that never return.
const LAST: [&str; 22] = [
    "exit",
    "abort",
    "_exit",
    "_Exit",
    "quick_exit",
    "longjmp",
    "siglongjmp",
    "_longjmp",
    "err",
    "errx",
    "verr",
    "verrx",
    "pthread_exit",
    "thrd_exit",
    "__builtin_unreachable",
    "__builtin_trap",
    "unreachable",
    "__assume",
    "__assert_fail",
    "__assert_rtn",
    "ExitProcess",
    "__builtin_longjmp",
];

/// Many files can have their own macro with the same name: a few of them are enough to know.
const MOST: usize = 12;

/// A macro can use another one, and so on.
const DEEPEST: usize = 12;

pub struct Macros<'c, 'p> {
    known: &'c Known<'p>,
    file: FileId,
    attributes: Attributes<'c, 'p>,
    effects: RefCell<HashMap<String, Effect>>,
    /// The names in the text of each macro.
    names: RefCell<HashMap<String, Rc<Hidden>>>,
}

impl<'c, 'p> Macros<'c, 'p> {
    pub fn new(known: &'c Known<'p>, file: FileId) -> Self {
        Self {
            known,
            file,
            attributes: Attributes::new(known),
            effects: RefCell::default(),
            names: RefCell::default(),
        }
    }

    /// All the names in the text of a macro, and of those that it uses: it can do anything with a local variable.
    pub fn names_in(&self, name: &str) -> Rc<Hidden> {
        if let Some(found) = self.names.borrow().get(name) {
            return found.clone();
        }
        let mut found = Hidden::default();
        let mut left = vec![name.to_owned()];
        let mut seen = HashSet::new();
        while let Some(one) = left.pop() {
            if !seen.insert(one.clone()) || !self.effect(&one).is_macro {
                continue;
            }
            for (file, place) in self.places(&one).into_iter().take(MOST) {
                let declared = self.known.project_of(file).declared(place);
                if declared.kind != Kind::Macro {
                    continue;
                }
                let text = self.attributes.text(file);
                let range = declared.word().end..declared.range().end;
                let Some(text) = text.as_ref().and_then(|text| text.get(range)) else {
                    continue;
                };
                let source = Source::new(text);
                let tokens = source.tokens().into_iter();
                let tokens: Vec<Token> = tokens.filter(|one| one.kind.is_significant()).collect();
                let raw = |at: usize| tokens.get(at).map_or(&b""[..], |one| source.raw_text(one));
                for (at, token) in tokens.iter().enumerate() {
                    if token.kind != TokenKind::Word {
                        continue;
                    }
                    let word = String::from_utf8_lossy(raw(at)).into_owned();
                    const LEAST: usize = 3;
                    let is_before = raw(at + 1) == b"##";
                    let is_after = at > 0 && raw(at - 1) == b"##";
                    found.is_joined |= is_before || is_after;
                    if is_before && word.len() >= LEAST {
                        found.starts.push(word.clone());
                    }
                    if is_after && word.len() >= LEAST {
                        found.ends.push(word.clone());
                    }
                    left.push(word.clone());
                    found.names.insert(word);
                }
            }
        }
        let found = Rc::new(found);
        self.names
            .borrow_mut()
            .insert(name.to_owned(), found.clone());
        found
    }

    pub fn effect(&self, name: &str) -> Effect {
        self.effect_at(name, DEEPEST)
    }

    fn effect_at(&self, name: &str, deepest: usize) -> Effect {
        if let Some(found) = self.effects.borrow().get(name) {
            return *found;
        }
        if deepest == 0 {
            return Effect {
                is_unknown: true,
                ..Effect::default()
            };
        }
        // One that uses itself.
        self.effects
            .borrow_mut()
            .insert(name.to_owned(), Effect::default());
        let found = self.find(name, deepest);
        self.effects.borrow_mut().insert(name.to_owned(), found);
        found
    }

    /// Where a name is declared: those that the file sees, or else all of them.
    fn places(&self, name: &str) -> Vec<(Spot, Place)> {
        let project = self.known.code.project;
        let id = project.find_name(name);
        let all = id.map_or(&[][..], |id| project.declared_as(id));
        let is_seen =
            |place: &&Place| place.file == self.file || project.sees(self.file, place.file);
        let mut own: Vec<Place> = all.iter().filter(is_seen).copied().collect();
        if own.is_empty() {
            own = all.to_vec();
        }
        let mut found: Vec<_> = own
            .into_iter()
            .map(|place| (Spot::own(place.file), place))
            .collect();
        if let Some(system) = self.known.code.system {
            let project = system.project;
            let id = project.find_name(name);
            let all = id.map_or(&[][..], |id| project.declared_as(id));
            found.extend(all.iter().map(|&place| {
                let file = Spot {
                    is_system: true,
                    file: place.file,
                };
                (file, place)
            }));
        }
        found
    }

    fn find(&self, name: &str, deepest: usize) -> Effect {
        let mut found = Effect::default();
        if LAST.contains(&name) {
            found.never_returns = true;
            return found;
        }
        let places = self.places(name);
        found.is_unknown = places.is_empty() || places.len() > MOST;
        let mut last = 0;
        for (file, place) in places.into_iter().take(MOST) {
            let project = self.known.project_of(file);
            let declared = project.declared(place);
            match declared.kind {
                Kind::Macro => {}
                Kind::Function => {
                    let mut meanings = self.attributes.of(file, place).to_vec().into_iter();
                    last += usize::from(meanings.any(|one| one.meaning == Meaning::NoReturn));
                    continue;
                }
                _ => continue,
            }
            found.is_macro = true;
            let text = self.attributes.text(file);
            let text = text
                .as_ref()
                .and_then(|text| text.get(declared.word().end..declared.range().end));
            match text {
                Some(text) => self.add(&mut found, text, deepest),
                None => found.is_unknown = true,
            }
        }
        // The attribute is often only on the declaration.
        found.never_returns = last > 0 && !found.is_macro;
        found.can_leave |= last > 0 && found.is_macro;
        found
    }

    /// What the text of a macro does.
    fn add(&self, found: &mut Effect, text: &[u8], deepest: usize) {
        let source = Source::new(text);
        let tokens: Vec<Token> = source
            .tokens()
            .into_iter()
            .filter(|token| token.kind.is_significant())
            .collect();
        let raw = |at: usize| source.raw_text(&tokens[at]);
        let mut at = 0;
        // Its parameters.
        if text.starts_with(b"(") {
            at = (0..tokens.len())
                .find(|&at| raw(at) == b")")
                .map_or(tokens.len(), |end| end + 1);
        }
        let first = at;
        let ends_open = tokens.len() > first && {
            // `for (...)`, `if (...)`, `else`: the statement comes after it.
            let last = tokens.len() - 1;
            raw(last) == b"else"
                || raw(last) == b")" && {
                    let mut depth = 0;
                    let open = (first..=last).rev().find(|&at| {
                        match raw(at) {
                            b")" => depth += 1,
                            b"(" => depth -= 1,
                            _ => {}
                        }
                        depth == 0
                    });
                    open.is_some_and(|open| {
                        open > first && {
                            let word = raw(open - 1);
                            let is_do = raw(first) == b"do";
                            found.is_loop |= matches!(word, b"for" | b"while") && !is_do;
                            let own = [&b"for"[..], b"if", b"while", b"switch"].contains(&word)
                                && !(is_do && word == b"while");
                            found.is_choice |= word == b"if";
                            own || tokens[open - 1].kind == TokenKind::Word
                                && open - 1 == first
                                && {
                                    let name = String::from_utf8_lossy(word);
                                    let inner = self.effect_at(&name, deepest - 1);
                                    found.is_choice |= inner.is_choice;
                                    found.is_loop |= inner.is_loop;
                                    inner.is_test
                                }
                        }
                    })
                }
        };
        found.is_test |= ends_open;
        // `for (...) if (...)`
        found.is_loop |= ends_open
            && (first..tokens.len()).any(|at| {
                matches!(raw(at), b"for" | b"while")
                    || tokens[at].kind == TokenKind::Word
                        && self
                            .effect_at(&String::from_utf8_lossy(raw(at)), deepest - 1)
                            .is_loop
            });
        found.is_choice &= !found.is_loop;
        while at < tokens.len() {
            let word = raw(at);
            match word {
                b"return" | b"goto" | b"break" | b"continue" => {
                    found.can_leave = true;
                    found.has_statements = true;
                }
                b"case" => {
                    found.is_case |= at == first;
                    found.has_statements = true;
                }
                b";" | b"{" | b"=" => found.has_statements = true,
                b"for" | b"while" | b"do" | b"if" | b"switch" | b"else" | b"asm" | b"__asm__"
                | b"__asm" => {
                    found.has_statements = true;
                    // `for (;;)`, `while (1)`
                    let is_open = at + 2 < tokens.len()
                        && match word {
                            b"for" => raw(at + 2) == b";",
                            b"while" => raw(at + 2) == b"1",
                            _ => false,
                        };
                    found.can_leave |= is_open;
                }
                _ if tokens[at].kind == TokenKind::Word => {
                    let name = String::from_utf8_lossy(word);
                    let inner = self.effect_at(&name, deepest - 1);
                    found.can_leave |= inner.can_leave || inner.never_returns;
                    found.has_statements |= inner.has_statements;
                    found.is_case |= at == first && inner.is_case;
                }
                _ => {}
            }
            at += 1;
        }
    }
}
