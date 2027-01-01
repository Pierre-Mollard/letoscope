//! The local variables that are used outside of their block, or before their declaration. Their function declares them, so a
//! header that isn't there changes nothing.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;

use c_linker::system::value;
use c_linker::{Declared, Kind, Used};
use c_parser::{Condition, Directives, Locals, Source, TokenKind, UseKind};

use super::names::{Doubts, Names, is_declared};
use super::{Diagnostic, DiagnosticKind, with_condition};

/// A variable that a statement declares.
struct Local {
    word: Range<usize>,
    /// Where it can be used.
    scope: Range<usize>,
}

/// The variables of a file, by their name.
struct Scopes {
    all: HashMap<Vec<u8>, Vec<Local>>,
}

impl Scopes {
    fn read(names: &Names) -> Self {
        let project = names.project();
        let path = project.file(names.file).path();
        let source = Source::of_file(path, names.text);
        let locals = Locals::read(&source, path, project.macros());
        let tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let mut lines = directives.list.iter().peekable();
        let code = tokens.iter().filter(|token| {
            while lines.next_if(|line| line.end <= token.start()).is_some() {}
            let is_directive = lines.peek().is_some_and(|line| line.start <= token.start());
            token.kind.is_significant() && !is_directive
        });
        let mut all: HashMap<Vec<u8>, Vec<Local>> = HashMap::new();
        // What is open: the bracket, whether it can hold a declaration, and the variables that it has.
        let mut open: Vec<(u8, bool, Vec<Range<usize>>)> = Vec::new();
        // The variables of a `for` live until the end of its statement.
        let mut waiting: Vec<Range<usize>> = Vec::new();
        let mut last: &[u8] = b"";
        for token in code {
            let text = source.raw_text(token);
            match (token.kind, text) {
                (TokenKind::Symbol, b"(" | b"[" | b"{") => {
                    let can_declare = text == b"{" || last == b"for";
                    let own = match text {
                        b"{" => std::mem::take(&mut waiting),
                        _ => Vec::new(),
                    };
                    open.push((text[0], can_declare, own));
                }
                (TokenKind::Symbol, b")" | b"]" | b"}") => {
                    let Some((bracket, _, own)) = open.pop() else {
                        last = text;
                        continue;
                    };
                    if bracket == b'(' {
                        waiting.extend(own);
                    } else {
                        for word in own {
                            let scope = word.start..token.start();
                            let name = names.text[word.clone()].to_vec();
                            all.entry(name).or_default().push(Local { word, scope });
                        }
                    }
                }
                // `for (int i = 0; ...) a[i] = 0;`
                (TokenKind::Symbol, b";") if open.last().is_some_and(|last| last.0 == b'{') => {
                    for word in std::mem::take(&mut waiting) {
                        let scope = word.start..token.start();
                        let name = names.text[word.clone()].to_vec();
                        all.entry(name).or_default().push(Local { word, scope });
                    }
                }
                (TokenKind::Word, _) => {
                    let is_declared = || {
                        let found = locals.at(token.start());
                        found.is_some_and(|one| one.declared == [token.start()])
                    };
                    if let Some((_, true, own)) = open.last_mut()
                        && is_declared()
                    {
                        own.push(token.start()..token.end());
                    }
                }
                _ => {}
            }
            last = text;
        }
        Self { all }
    }
}

impl Names<'_, '_, '_> {
    pub(super) fn scopes(&self, doubts: &Doubts) -> Vec<Diagnostic> {
        let project = self.project();
        let file = project.file(self.file);
        let scopes = OnceCell::new();
        let is_function = |one: &&Declared| one.kind == Kind::Function && one.is_defined();
        let functions: Vec<Range<usize>> = file
            .declared()
            .iter()
            .filter(is_function)
            .map(Declared::range)
            .collect();
        let mut can_be_seen = HashMap::new();
        let mut found = Vec::new();
        for used in file.uses() {
            let is_value = matches!(used.kind, UseKind::Value | UseKind::Call);
            if used.is_local() || used.is_test() || used.is_in_macro() || !is_value {
                continue;
            }
            let name = project.name(used.name());
            let is_seen = can_be_seen.entry(used.name());
            if *is_seen.or_insert_with(|| self.can_be_seen(used)) {
                continue;
            }
            let word = used.word();
            if self.text.get(word.clone()) != Some(name.as_bytes()) {
                continue;
            }
            let Some(function) = functions.iter().find(|one| one.contains(&word.start)) else {
                continue;
            };
            let all = &scopes.get_or_init(|| Scopes::read(self)).all;
            let own = all.get(name.as_bytes()).into_iter().flatten();
            let own: Vec<&Local> = own
                .filter(|one| function.contains(&one.word.start))
                .collect();
            // Inside, something isn't understood: an `#if` with one of the braces.
            let Some(nearest) = own
                .iter()
                .min_by_key(|one| one.word.start.abs_diff(word.start))
            else {
                continue;
            };
            let is_inside = own.iter().any(|one| one.scope.contains(&word.start));
            // A macro can forget its arguments.
            if is_inside
                || self.is_in_macro_call(word.start)
                || doubts.is_old(name)
                || doubts.can_be_declared(used)
            {
                continue;
            }
            let when = project.condition_at(self.file, word.start);
            if value(when) == Some(false) {
                continue;
            }
            let line = |at: usize| self.text[..at].iter().filter(|one| **one == b'\n').count() + 1;
            let place = line(nearest.word.start);
            let message = if nearest.word.start > word.start {
                format!("`{name}` is not declared yet: its declaration is at line {place}")
            } else {
                format!(
                    "`{name}` is not declared here: the one of line {place} is in another block"
                )
            };
            found.push(Diagnostic {
                range: word,
                kind: DiagnosticKind::UnknownName,
                message: with_condition(message, when),
                is_always: *when == Condition::Always,
                other: Some((nearest.word.clone(), "this one".to_owned())),
                fix: None,
            });
        }
        found
    }

    /// Whether something outside of the functions can have this name.
    fn can_be_seen(&self, used: &Used) -> bool {
        let project = self.project();
        let name = project.name(used.name());
        let all = project.declared_as(used.name());
        let system = self.known.code.system;
        all.iter()
            .any(|place| place.file == self.file || project.sees(self.file, place.file))
            || system.is_none_or(|system| is_declared(system.project, name))
    }
}
