use std::ops::Range;

use crate::code::Code;
use crate::condition::Condition;
use crate::guard::{BrokenGuard, GuardSearch};
use crate::problem::{Problem, ProblemKind};
use crate::source::Source;
use crate::template::is_unknown;
use crate::token::{Token, TokenKind};

/// The lines of a file that start with `#`, and the conditions they put on the rest of it.
#[derive(Debug, Default)]
pub struct Directives {
    /// In the order of the file.
    pub list: Vec<Directive>,
    pub problems: Vec<Problem>,
    /// The file seems to have a guard, but it doesn't work or doesn't protect everything.
    pub broken_guard: Option<BrokenGuard>,
    pub(crate) branches: Vec<Branch>,
    /// From each offset to the next one, the branch that contains the code.
    zones: Vec<(usize, Option<BranchId>)>,
}

#[derive(Debug)]
pub struct Directive {
    pub kind: DirectiveKind,
    /// Offset of the `#`.
    pub start: usize,
    /// Offset after the last token of the line, comments excluded.
    pub end: usize,
    /// The branch that contains the directive. For an `#else`, the one around the whole `#if`.
    pub branch: Option<BranchId>,
}

#[derive(Debug)]
pub enum DirectiveKind {
    Include(Include),
    Define(Macro),
    Undef(Token),
    /// `#undef NAME` in a template such as `config.h.in`, or `#cmakedefine NAME`: the build defines the macro, or doesn't,
    /// and gives its value.
    BuildDefine(Token),
    /// `#if`, `#ifdef`, `#ifndef`, `#elif`, `#else`: the start of a branch.
    Branch(BranchId),
    Endif,
    Error,
    /// `#pragma`, `#warning`, and the others that change neither the macros nor the conditions.
    Other,
    /// Reported as a problem.
    Invalid,
}

#[derive(Debug)]
pub enum Include {
    /// `<name>`
    System(Token),
    /// `"name"`
    Local(Token),
    /// The name comes from a macro. These are the indexes of the tokens after `#include`.
    Computed(Range<usize>),
}

#[derive(Debug)]
pub struct Macro {
    pub name: Token,
    /// `None` for a macro used without parentheses.
    pub parameters: Option<Vec<Token>>,
    /// The last parameter takes all the remaining arguments.
    pub variadic: bool,
    /// The indexes of the tokens that replace the macro.
    pub body: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BranchId(pub(crate) usize);

/// One side of an `#if`.
#[derive(Debug)]
pub struct Branch {
    /// The branch around the whole `#if`.
    pub parent: Option<BranchId>,
    /// What this side needs, the refusal of the previous sides included, but not the parents.
    pub condition: Condition,
    /// For the last side: what must be true for no side to be taken. `Never` after an `#else`.
    pub otherwise: Condition,
    /// The macro that protects a header against double inclusion, when the branch only serves
    /// that purpose. The condition is then `Always`.
    pub guard: Option<String>,
    /// The lines between the directive that opens the branch and the one that closes it.
    pub content: Range<usize>,
    /// It is the one of the `#if` itself, and not of an `#elif` or an `#else`.
    pub is_first: bool,
}

impl Directives {
    /// The macros that protect a header against double inclusion.
    pub fn guards(&self) -> impl Iterator<Item = &str> {
        self.branches
            .iter()
            .filter_map(|branch| branch.guard.as_deref())
    }

    pub fn read(source: &Source, tokens: &[Token]) -> Self {
        let mut reader = Reader {
            code: Code { source, tokens },
            found: Self::default(),
            open: Vec::new(),
            guard: GuardSearch::default(),
            line: 0..0,
        };
        reader.read();
        reader.found
    }

    pub fn branch(&self, id: BranchId) -> &Branch {
        &self.branches[id.0]
    }

    /// The branch that contains the code at `offset`.
    pub fn branch_at(&self, offset: usize) -> Option<BranchId> {
        let after = self.zones.partition_point(|&(start, _)| start <= offset);
        after.checked_sub(1).and_then(|at| self.zones[at].1)
    }

    /// The full condition of what a branch contains, its parents included.
    pub fn full_condition(&self, branch: Option<BranchId>) -> Condition {
        let mut parts = Vec::new();
        let mut next = branch;
        while let Some(id) = next {
            let branch = self.branch(id);
            parts.push(branch.condition.clone());
            next = branch.parent;
        }
        parts.reverse();
        Condition::all(parts)
    }

    /// The same as references, one for each part. `None` when it is never true.
    pub(crate) fn conditions_of(&self, branch: Option<BranchId>) -> Option<Vec<&Condition>> {
        let mut parts = Vec::new();
        let mut next = branch;
        while let Some(id) = next {
            let branch = self.branch(id);
            match &branch.condition {
                Condition::Always => {}
                Condition::Never => return None,
                Condition::All(inner) => parts.extend(inner),
                other => parts.push(other),
            }
            next = branch.parent;
        }
        Some(parts)
    }

    /// The full condition of the code at `offset`.
    pub fn condition_at(&self, offset: usize) -> Condition {
        self.full_condition(self.branch_at(offset))
    }
}

/// An `#if` that is not closed yet.
struct OpenIf {
    start: usize,
    branch: BranchId,
    /// When none of the previous sides is there.
    refused: Condition,
    has_else: bool,
}

struct Reader<'s, 'a> {
    code: Code<'s, 'a>,
    found: Directives,
    open: Vec<OpenIf>,
    guard: GuardSearch,
    /// The offsets of the directive being read.
    line: Range<usize>,
}

impl Reader<'_, '_> {
    fn read(&mut self) {
        let tokens = self.code.tokens;
        let mut line = Vec::new();
        let mut next_line = 0;
        while next_line < tokens.len() {
            let start = next_line;
            let end = tokens[start..]
                .iter()
                .position(|token| token.kind == TokenKind::Newline)
                .map_or(tokens.len(), |length| start + length);
            next_line = end + 1;

            let Some(first) = self.code.significant(start..end).next() else {
                continue;
            };
            if !self.is_hash(first) {
                self.guard.code_at(self.open.first().map(|open| open.start));
                continue;
            }
            line.clear();
            line.extend(self.code.significant(first + 1..end));
            let next_line_offset = tokens
                .get(end)
                .map_or(self.code.source.bytes().len(), |newline| newline.end());
            self.directive(first, &line, next_line_offset);
        }
        self.close_all();
        self.guard.settle(&mut self.found);
        self.found.problems.sort_by_key(|problem| problem.offset);
    }

    /// At the end of the file, closes what is still open.
    fn close_all(&mut self) {
        let end = self.code.source.bytes().len();
        for open in std::mem::take(&mut self.open) {
            self.close_branch(&open, end);
            self.found.problems.push(Problem {
                offset: open.start,
                kind: ProblemKind::IfNeverClosed,
                skipped: None,
            });
        }
    }

    fn close_branch(&mut self, last: &OpenIf, end: usize) {
        let branch = &mut self.found.branches[last.branch.0];
        branch.content.end = end;
        branch.otherwise = last.refused.clone();
    }

    fn is_hash(&self, index: usize) -> bool {
        self.code.tokens[index].kind == TokenKind::Symbol && self.code.is_in(index, &["#", "%:"])
    }

    fn current_branch(&self) -> Option<BranchId> {
        self.open.last().map(|open| open.branch)
    }

    /// `line` has the indexes of the significant tokens after the `#`.
    fn directive(&mut self, hash: usize, line: &[usize], next_line: usize) {
        let tokens = self.code.tokens;
        let start = tokens[hash].start();
        let end = tokens[*line.last().unwrap_or(&hash)].end();
        let name = line.first().map(|&at| self.code.string(at));
        let name = name.unwrap_or_default();
        let rest = line.get(1..).unwrap_or_default();
        self.line = start..end;

        // Code before the directive belongs to the current branch, but the line itself doesn't
        // belong to the branch that it opens or closes.
        let kind = match name.as_str() {
            "if" | "ifdef" | "ifndef" => {
                let condition = self.condition(&name, rest);
                let refused = Condition::all([condition.clone().negated()]);
                self.guard.if_at(start, &condition);
                let parent = self.current_branch();
                let branch = self.add_branch(parent, condition, next_line);
                self.found.branches[branch.0].is_first = true;
                self.open.push(OpenIf {
                    start,
                    branch,
                    refused,
                    has_else: false,
                });
                DirectiveKind::Branch(branch)
            }
            "elif" | "elifdef" | "elifndef" | "else" => {
                self.other_side(&name, start, rest, next_line)
            }
            "endif" => self.endif(start, next_line),
            "include" | "include_next" | "import" => self.include(rest),
            "define" => self.define(rest, line),
            "undef" => match rest.first() {
                Some(&at) if self.code.is_word(at) => {
                    if self.code.source.is_template() {
                        DirectiveKind::BuildDefine(tokens[at])
                    } else {
                        DirectiveKind::Undef(tokens[at])
                    }
                }
                _ => self.invalid(ProblemKind::MissingName),
            },
            "cmakedefine" | "cmakedefine01" if self.code.source.is_template() => match rest.first()
            {
                Some(&at) if self.code.is_word(at) => DirectiveKind::BuildDefine(tokens[at]),
                _ => self.invalid(ProblemKind::MissingName),
            },
            "error" => DirectiveKind::Error,
            "" | "pragma" | "warning" | "line" | "ident" | "sccs" | "assert" | "unassert"
            | "embed" => DirectiveKind::Other,
            // `# 12 "file.c"`, left by a preprocessor.
            _ if tokens[line[0]].kind == TokenKind::Number => DirectiveKind::Other,
            // `#@INCLUDE_NEXT@ <stdio.h>`
            _ if self.code.source.is_template() && is_unknown(&name) => DirectiveKind::Other,
            _ => self.invalid(ProblemKind::UnknownDirective),
        };
        let branch = match kind {
            DirectiveKind::Branch(opened) => self.found.branch(opened).parent,
            _ => self.current_branch(),
        };
        self.found.list.push(Directive {
            kind,
            start,
            end,
            branch,
        });
    }

    /// Reports a line that can't be used at all.
    fn invalid(&mut self, kind: ProblemKind) -> DirectiveKind {
        self.found.problems.push(Problem {
            offset: self.line.start,
            kind,
            skipped: Some(self.line.clone()),
        });
        DirectiveKind::Invalid
    }

    /// Reports a condition that is not valid, but kept as it is written.
    fn invalid_condition(&mut self, kind: ProblemKind) {
        self.found.problems.push(Problem {
            offset: self.line.start,
            kind,
            skipped: None,
        });
    }

    fn condition(&mut self, directive: &str, rest: &[usize]) -> Condition {
        let texts: Vec<_> = rest.iter().map(|&at| self.code.string(at)).collect();
        if directive == "if" || directive == "elif" {
            return Condition::parse(&texts).unwrap_or_else(|| {
                self.invalid_condition(ProblemKind::InvalidCondition);
                Condition::Test(texts.join(" "))
            });
        }
        let Some(name) = texts.first() else {
            self.invalid_condition(ProblemKind::MissingName);
            return Condition::Test(String::new());
        };
        let defined = Condition::Defined(name.clone());
        if directive.ends_with("ndef") {
            defined.negated()
        } else {
            defined
        }
    }

    fn add_branch(
        &mut self,
        parent: Option<BranchId>,
        condition: Condition,
        start: usize,
    ) -> BranchId {
        let id = BranchId(self.found.branches.len());
        self.found.branches.push(Branch {
            parent,
            condition,
            otherwise: Condition::Never,
            guard: None,
            content: start..start,
            is_first: false,
        });
        self.found.zones.push((start, Some(id)));
        id
    }

    fn other_side(
        &mut self,
        name: &str,
        start: usize,
        rest: &[usize],
        next_line: usize,
    ) -> DirectiveKind {
        match self.open.last() {
            None => return self.invalid(ProblemKind::WithoutIf),
            Some(open) if open.has_else => return self.invalid(ProblemKind::AfterElse),
            Some(_) => {}
        }
        let own = if name == "else" {
            Condition::Always
        } else {
            self.condition(name, rest)
        };

        let mut open = self.open.pop().expect("checked above");
        let condition = Condition::all([open.refused.clone(), own.clone()]);
        self.found.branches[open.branch.0].content.end = start;
        let parent = self.found.branch(open.branch).parent;
        let branch = self.add_branch(parent, condition, next_line);

        open.branch = branch;
        open.refused = Condition::all([open.refused, own.negated()]);
        open.has_else = name == "else";
        self.guard.other_side(open.start);
        self.open.push(open);
        DirectiveKind::Branch(branch)
    }

    fn endif(&mut self, start: usize, next_line: usize) -> DirectiveKind {
        let Some(open) = self.open.pop() else {
            return self.invalid(ProblemKind::WithoutIf);
        };
        self.close_branch(&open, start);
        self.guard
            .endif(self.code, &self.found, open.start, open.branch);
        let parent = self.current_branch();
        self.found.zones.push((next_line, parent));
        DirectiveKind::Endif
    }

    fn include(&mut self, rest: &[usize]) -> DirectiveKind {
        let (Some(&first), Some(&last)) = (rest.first(), rest.last()) else {
            return self.invalid(ProblemKind::MissingName);
        };
        let token = self.code.tokens[first];
        if token.kind != TokenKind::HeaderName {
            if !token.closed {
                return self.invalid(ProblemKind::MissingName);
            }
            return DirectiveKind::Include(Include::Computed(first..last + 1));
        }
        DirectiveKind::Include(if self.code.text(first).starts_with(b"<") {
            Include::System(token)
        } else {
            Include::Local(token)
        })
    }

    fn define(&mut self, rest: &[usize], line: &[usize]) -> DirectiveKind {
        let Some(&name) = rest.first() else {
            return self.invalid(ProblemKind::MissingName);
        };
        if !self.code.is_word(name) {
            return self.invalid(ProblemKind::MissingName);
        }
        let mut after = &rest[1..];
        let mut parameters = None;
        let mut variadic = false;
        // `#define A(x)` has parameters, `#define A (x)` doesn't.
        if let Some(&open) = after.first()
            && self.code.is(open, "(")
            && (name + 1..open).all(|at| self.code.text(at).is_empty())
        {
            let Some(close) = after.iter().position(|&at| self.code.is(at, ")")) else {
                return self.invalid(ProblemKind::InvalidParameters);
            };
            let Some((names, rest_of_arguments)) = self.parameters(&after[1..close]) else {
                return self.invalid(ProblemKind::InvalidParameters);
            };
            parameters = Some(names);
            variadic = rest_of_arguments;
            after = &after[close + 1..];
        }
        let line_end = line.last().map_or(name, |&last| last) + 1;
        DirectiveKind::Define(Macro {
            name: self.code.tokens[name],
            parameters,
            variadic,
            body: after.first().map_or(line_end, |&first| first)..line_end,
        })
    }

    /// Reads `a, b`, `a, ...` or the GNU form `a, b...`.
    fn parameters(&self, inside: &[usize]) -> Option<(Vec<Token>, bool)> {
        let mut names = Vec::new();
        if inside.is_empty() {
            return Some((names, false));
        }
        let mut parts = inside.split(|&at| self.code.is(at, ",")).peekable();
        while let Some(part) = parts.next() {
            let is_last = parts.peek().is_none();
            let is_word = |at: usize| self.code.is_word(at);
            match *part {
                [name] if is_word(name) => names.push(self.code.tokens[name]),
                [dots] if is_last && self.code.is(dots, "...") => return Some((names, true)),
                [name, dots] if is_last && is_word(name) && self.code.is(dots, "...") => {
                    names.push(self.code.tokens[name]);
                    return Some((names, true));
                }
                _ => return None,
            }
        }
        Some((names, false))
    }
}
