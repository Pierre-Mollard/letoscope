//! What the attributes of a name forbid: using an old one, or forgetting the result of a function.

use std::collections::HashMap;
use std::ops::Range;

use c_linker::{FileId, NameId, View};
use c_parser::{Condition, Directives, Source, Token, UseKind};

use super::{Diagnostic, DiagnosticKind, with_condition};
use crate::attributes::{Attribute, Attributes, Meaning};
use crate::known::Known;

/// The names that are old, and the calls whose result is forgotten.
pub fn ignored(known: &Known, file: FileId, text: &[u8]) -> Vec<Diagnostic> {
    let project = known.code.project;
    let view = View::new(project, file);
    let attributes = Attributes::new(known);
    let mut meanings: HashMap<(NameId, UseKind), Vec<Attribute>> = HashMap::new();
    let mut statements = None;
    let mut found = Vec::new();
    // The file knows it.
    let is_quiet = |option: &str| {
        let mut parts = text.windows(option.len());
        parts.any(|part| part == option.as_bytes())
    };
    let hides_old = is_quiet("Wdeprecated-declarations");
    for used in view.file().uses() {
        let is_name = !matches!(used.kind, UseKind::Macro);
        if used.is_local() || used.is_test() || used.is_in_macro() || !is_name {
            continue;
        }
        let meanings = meanings
            .entry((used.name(), used.kind))
            .or_insert_with(|| attributes.of_use(&view, used));
        let name = project.name(used.name());
        for one in meanings.iter() {
            let (kind, message) = match &one.meaning {
                Meaning::Old(_) if hides_old => continue,
                Meaning::Old(None) => (DiagnosticKind::Old, format!("`{name}` is old")),
                Meaning::Old(Some(text)) => {
                    (DiagnosticKind::Old, format!("`{name}` is old: {text}"))
                }
                Meaning::MustUse if used.kind == UseKind::Call => {
                    let statements = statements
                        .get_or_insert_with(|| Statements::read(view.file().path(), text));
                    if !statements.is_alone(used.word()) {
                        continue;
                    }
                    let message = format!("the result of `{name}` must be used");
                    (DiagnosticKind::IgnoredResult, message)
                }
                _ => continue,
            };
            let when = project.condition_at(file, used.start());
            found.push(Diagnostic {
                range: used.word(),
                kind,
                message: with_condition(message, when),
                is_always: *when == Condition::Always,
                other: None,
                fix: None,
            });
        }
    }
    found
}

/// The words and the signs of a file, without the directives.
pub struct Statements<'t> {
    text: &'t [u8],
    tokens: Vec<Token>,
}

impl<'t> Statements<'t> {
    pub fn read(path: &str, text: &'t [u8]) -> Self {
        let source = Source::of_file(path, text);
        let mut tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let mut lines = directives.list.iter().peekable();
        tokens.retain(|token| {
            while lines.next_if(|line| line.end <= token.start()).is_some() {}
            let is_directive = lines.peek().is_some_and(|line| line.start <= token.start());
            token.kind.is_significant() && !is_directive
        });
        Self { text, tokens }
    }

    fn raw(&self, at: usize) -> &[u8] {
        self.tokens
            .get(at)
            .map_or(b"", |token| &self.text[token.start()..token.end()])
    }

    /// Whether a call is all of its statement: `push(1);`
    pub fn is_alone(&self, name: Range<usize>) -> bool {
        let Ok(at) = self
            .tokens
            .binary_search_by_key(&name.start, |token| token.start())
        else {
            return false;
        };
        let mut depth = 0;
        let close = (at + 1..self.tokens.len()).find(|&at| {
            match self.raw(at) {
                b"(" => depth += 1,
                b")" => depth -= 1,
                _ => {}
            }
            depth <= 0
        });
        // The last one in `({ ... })` is the value.
        let is_end = close.is_some_and(|close| {
            self.raw(close) == b")"
                && self.raw(close + 1) == b";"
                && !(self.raw(close + 2) == b"}" && self.raw(close + 3) == b")")
        });
        if !is_end || at == 0 {
            return false;
        }
        match self.raw(at - 1) {
            b";" | b"{" | b"}" | b"else" | b"do" => true,
            // `case 1:`, and not `a ? b : push()`.
            b":" => {
                let mut before = (0..at - 1).rev().map(|at| self.raw(at));
                !before
                    .by_ref()
                    .take_while(|one| ![&b";"[..], b"{", b"}"].contains(one))
                    .any(|one| one == b"?" || one == b"=")
            }
            // `if (a) push();`, and not `(void)push();`.
            b")" => {
                let mut depth = 0;
                let open = (0..at).rev().find(|&at| {
                    match self.raw(at) {
                        b")" => depth += 1,
                        b"(" => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                });
                let before = open.and_then(|open| open.checked_sub(1));
                before.is_some_and(|before| {
                    [&b"if"[..], b"while", b"for", b"switch"].contains(&self.raw(before))
                })
            }
            _ => false,
        }
    }
}
