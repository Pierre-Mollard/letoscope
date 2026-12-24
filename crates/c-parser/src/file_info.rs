use std::ops::Range;

use crate::code::Code;
use crate::comment;
use crate::condition::Condition;
use crate::declaration::{DeclarationKind, Declarations};
use crate::directive::{Directive, DirectiveKind, Directives};
use crate::guard::BrokenGuard;
use crate::problem::ProblemKind;
use crate::source::Source;
use crate::token::{Token, TokenKind};

/// What is known about a file as a whole.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileInfo {
    /// The macro that protects the whole file against double inclusion.
    pub guard: Option<String>,
    pub broken_guard: Option<BrokenGuard>,
    /// `#pragma once`, the other protection against double inclusion.
    pub pragma_once: bool,
    pub lines: LineCounts,
    /// The parts that were left out because they were not understood, in the order of the file.
    pub skipped: Vec<Skipped>,
    /// A comment before the code says that a tool wrote the file.
    pub generated: bool,
    /// From `SPDX-License-Identifier`.
    pub license: Option<String>,
    /// The comment at the top of the file, without the names of people and the license.
    pub description: Option<String>,
    /// Some parts are only for assembly code. A file entirely in assembly, without any
    /// condition that says so, is not detected.
    pub has_assembly_part: bool,
    /// It defines `main`, so it starts a program.
    pub has_main: bool,
}

/// Each line is counted once. A line with code and a comment is code, and an empty line inside
/// a comment is a comment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineCounts {
    pub code: usize,
    pub comment: usize,
    pub blank: usize,
    /// The lines of code that were left out, at least partly, because they were not understood.
    pub skipped: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub range: Range<usize>,
    /// The first problem, when several parts follow each other.
    pub kind: ProblemKind,
}

impl LineCounts {
    pub fn total(&self) -> usize {
        self.code + self.comment + self.blank
    }

    /// The share of the code that was understood, from 0 to 1.
    pub fn coverage(&self) -> f64 {
        if self.code == 0 {
            return 1.0;
        }
        (self.code - self.skipped) as f64 / self.code as f64
    }
}

impl FileInfo {
    pub fn read(
        source: &Source,
        tokens: &[Token],
        directives: &Directives,
        declarations: &Declarations,
    ) -> Self {
        let reader = Reader {
            code: Code { source, tokens },
            directives,
        };
        let top = reader.top_comments();
        let skipped = reader.skipped(declarations);
        let alone_at_top = || top.iter().take_while(|comment| comment.only_guard_before);
        let mut branches = directives.branches.iter();
        Self {
            guard: branches.clone().find_map(|branch| branch.guard.clone()),
            broken_guard: directives.broken_guard.clone(),
            pragma_once: directives
                .list
                .iter()
                .any(|directive| reader.is_pragma_once(directive)),
            lines: reader.lines(&skipped),
            skipped,
            generated: alone_at_top().any(|comment| comment::says_generated(&comment.text)),
            license: top
                .iter()
                .find_map(|comment| comment::license(&comment.text)),
            description: alone_at_top()
                .take_while(|comment| !comment.is_above_code)
                .find_map(|comment| comment::description(&comment.text)),
            has_assembly_part: branches.any(|branch| {
                branch.condition.needs_assembler() && reader.has_code(&branch.content)
            }),
            has_main: declarations.list.iter().any(|declaration| {
                declaration.kind == DeclarationKind::Function
                    && declaration.defined
                    && declaration
                        .name
                        .is_some_and(|name| *source.text(&name) == *b"main")
            }),
        }
    }

    pub fn is_protected(&self) -> bool {
        self.guard.is_some() || self.pragma_once
    }
}

/// A comment before the first code. Lines of `//` that follow each other are one comment.
struct TopComment {
    text: String,
    /// Nothing comes before it, except the guard.
    only_guard_before: bool,
    /// Right above some code, so more likely about that code than about the file.
    is_above_code: bool,
}

struct Reader<'s, 'a> {
    code: Code<'s, 'a>,
    directives: &'s Directives,
}

impl Reader<'_, '_> {
    fn has_code(&self, range: &Range<usize>) -> bool {
        let tokens = self.code.index_at(range.start)..self.code.index_at(range.end);
        self.code.significant(tokens).next().is_some()
    }

    fn is_pragma_once(&self, directive: &Directive) -> bool {
        if !matches!(directive.kind, DirectiveKind::Other) {
            return false;
        }
        let tokens = self.code.index_at(directive.start)..self.code.index_at(directive.end);
        // After the `#`.
        let mut words = self.code.significant(tokens).skip(1);
        ["pragma", "once"].iter().all(|expected| {
            let word = words.next();
            word.is_some_and(|index| self.code.is(index, expected))
        }) && words.next().is_none()
            && self.directives.full_condition(directive.branch) == Condition::Always
    }

    /// The skipped parts of all the problems. Those with no code between them are joined.
    fn skipped(&self, declarations: &Declarations) -> Vec<Skipped> {
        let problems = self
            .directives
            .problems
            .iter()
            .chain(&declarations.problems);
        let mut parts: Vec<_> = problems
            .filter_map(|problem| {
                Some(Skipped {
                    range: problem.skipped.clone()?,
                    kind: problem.kind,
                })
            })
            .collect();
        parts.sort_by_key(|part| part.range.start);
        let mut joined: Vec<Skipped> = Vec::new();
        for part in parts {
            match joined.last_mut() {
                Some(last)
                    if part.range.start <= last.range.end
                        || !self.has_code(&(last.range.end..part.range.start)) =>
                {
                    last.range.end = last.range.end.max(part.range.end);
                }
                _ => joined.push(part),
            }
        }
        joined
    }

    fn lines(&self, skipped: &[Skipped]) -> LineCounts {
        #[derive(Clone, Copy, PartialEq, PartialOrd)]
        enum Line {
            Blank,
            Comment,
            Code,
            Skipped,
        }
        let mut skipped = skipped.iter().peekable();
        let mut directives = self.directives.list.iter().peekable();
        let starts = self.code.source.line_starts();
        let mut lines = vec![Line::Blank; starts.len()];
        // The line of the current token.
        let mut at = 0;
        for token in self.code.tokens {
            while starts
                .get(at + 1)
                .is_some_and(|&next| next <= token.start())
            {
                at += 1;
            }
            let kind = match token.kind {
                TokenKind::Space | TokenKind::Newline => continue,
                TokenKind::LineComment | TokenKind::BlockComment => Line::Comment,
                _ => {
                    while skipped
                        .next_if(|part| part.range.end <= token.start())
                        .is_some()
                    {}
                    while directives
                        .next_if(|directive| directive.end <= token.start())
                        .is_some()
                    {}
                    // A directive inside a skipped declaration was still understood.
                    let is_valid_directive = directives.peek().is_some_and(|directive| {
                        directive.start <= token.start()
                            && !matches!(directive.kind, DirectiveKind::Invalid)
                    });
                    let is_skipped = skipped
                        .peek()
                        .is_some_and(|part| part.range.start <= token.start());
                    if is_skipped && !is_valid_directive {
                        Line::Skipped
                    } else {
                        Line::Code
                    }
                }
            };
            let mut line = at;
            while starts.get(line).is_some_and(|&start| start < token.end()) {
                if lines[line] < kind {
                    lines[line] = kind;
                }
                line += 1;
            }
        }
        // An end of line at the end of the file doesn't start another line.
        if starts.last() == Some(&self.code.source.bytes().len()) {
            lines.pop();
        }
        let count = |kind| lines.iter().filter(|&&line| line == kind).count();
        LineCounts {
            code: count(Line::Code) + count(Line::Skipped),
            comment: count(Line::Comment),
            blank: count(Line::Blank),
            skipped: count(Line::Skipped),
        }
    }

    fn top_comments(&self) -> Vec<TopComment> {
        let mut comments: Vec<TopComment> = Vec::new();
        let mut directives = self.directives.list.iter().peekable();
        let mut only_guard_before = true;
        let mut newlines = 0;
        let mut last_is_line_comment = false;
        let mut directive_since_comment = false;
        for token in self.code.tokens {
            while directives
                .next_if(|directive| directive.end <= token.start())
                .is_some()
            {}
            if let Some(directive) = directives.peek()
                && directive.start <= token.start()
                && (token.kind.is_significant() || token.kind == TokenKind::Newline)
            {
                if token.start() == directive.start {
                    only_guard_before &= self.belongs_to_guard(directive);
                    last_is_line_comment = false;
                    directive_since_comment = true;
                }
                continue;
            }
            match token.kind {
                TokenKind::Space => {}
                TokenKind::Newline => newlines += 1,
                TokenKind::LineComment | TokenKind::BlockComment => {
                    let text = String::from_utf8_lossy(&self.code.source.text(token)).into_owned();
                    let is_line = token.kind == TokenKind::LineComment;
                    match comments.last_mut() {
                        Some(last) if is_line && last_is_line_comment && newlines == 1 => {
                            last.text.push('\n');
                            last.text += &text;
                        }
                        _ => comments.push(TopComment {
                            text,
                            only_guard_before,
                            is_above_code: false,
                        }),
                    }
                    last_is_line_comment = is_line;
                    directive_since_comment = false;
                    newlines = 0;
                }
                _ => {
                    if newlines <= 1
                        && !directive_since_comment
                        && let Some(last) = comments.last_mut()
                    {
                        last.is_above_code = true;
                    }
                    break;
                }
            }
        }
        comments
    }

    /// The lines that can come before the description of the file.
    fn belongs_to_guard(&self, directive: &Directive) -> bool {
        match &directive.kind {
            DirectiveKind::Branch(id) => self.directives.branch(*id).guard.is_some(),
            DirectiveKind::Define(found) => directive
                .branch
                .and_then(|id| self.directives.branch(id).guard.as_ref())
                .is_some_and(|guard| *self.code.source.text(&found.name) == *guard.as_bytes()),
            _ => self.is_pragma_once(directive),
        }
    }
}
