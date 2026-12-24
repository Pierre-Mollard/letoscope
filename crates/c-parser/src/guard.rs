//! Finds the guard of a header: `#ifndef A_H`, `#define A_H`, the whole file, `#endif`.

use crate::code::Code;
use crate::condition::Condition;
use crate::directive::{BranchId, DirectiveKind, Directives};

/// A guard that doesn't do its job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrokenGuard {
    pub name: String,
    pub reason: BrokenGuardReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrokenGuardReason {
    /// The macro is tested, but the guarded part never defines it.
    NeverDefined,
    CodeOutside,
}

/// Follows the reading of the directives. Only the first `#if` of the file can be the guard.
#[derive(Default)]
pub(crate) struct GuardSearch {
    /// The offset of the first `#if` of the file.
    first_if: Option<usize>,
    /// The macros whose absence is enough to enter it.
    names: Vec<String>,
    candidate: Option<Candidate>,
    /// There is code before or after the first `#if`.
    code_outside: bool,
}

/// The first `#if` of a file, when it has no `#else` and tests that a macro is not defined.
struct Candidate {
    branch: BranchId,
    name: String,
    /// The branch defines the macro.
    defined: bool,
    /// The branch contains something else than this definition.
    protects_something: bool,
}

impl GuardSearch {
    /// Some code, inside the `#if` that starts at `outer_if`, the outermost one.
    pub fn code_at(&mut self, outer_if: Option<usize>) {
        self.code_outside |= outer_if.is_none() || outer_if != self.first_if;
    }

    pub fn if_at(&mut self, start: usize, condition: &Condition) {
        if self.first_if.is_none() {
            self.first_if = Some(start);
            self.names = absent_macros(condition);
        }
    }

    /// The `#if` that starts at `start` has an `#else` or an `#elif`.
    pub fn other_side(&mut self, start: usize) {
        if self.first_if == Some(start) {
            self.names.clear();
        }
    }

    /// The `#if` that starts at `start` is closed, and `branch` was its last side.
    pub fn endif(&mut self, code: Code, found: &Directives, start: usize, branch: BranchId) {
        if self.first_if == Some(start) {
            self.candidate = self.candidate(code, found, branch);
        }
    }

    fn candidate(&self, code: Code, found: &Directives, branch: BranchId) -> Option<Candidate> {
        let first_name = self.names.first()?;
        let inside = || {
            let directives = found.list.iter();
            directives.filter(|directive| directive.branch == Some(branch))
        };
        let define = inside().find_map(|directive| {
            let DirectiveKind::Define(define) = &directive.kind else {
                return None;
            };
            let name = String::from_utf8_lossy(&code.source.text(&define.name)).into_owned();
            let is_guard = self.names.contains(&name);
            is_guard.then_some((name, directive.start..directive.end))
        });
        // `#ifndef A_H`, `#error "include a.h instead"`: it checks the guard of another header.
        let refuses = inside().any(|directive| matches!(directive.kind, DirectiveKind::Error));
        if define.is_none() && refuses {
            return None;
        }

        let content = &found.branch(branch).content;
        let is_define = |index: usize| {
            let range = define.as_ref().map(|(_, range)| range);
            range.is_some_and(|range| range.contains(&code.tokens[index].start()))
        };
        let protects_something = code
            .significant(code.index_at(content.start)..code.index_at(content.end))
            .any(|index| !is_define(index));
        Some(Candidate {
            branch,
            defined: define.is_some(),
            name: define.map_or_else(|| first_name.clone(), |(name, _)| name),
            protects_something,
        })
    }

    /// Decides at the end of the file, once we know whether there is code outside.
    ///
    /// `#ifndef A`, `#define A 1`, `#endif` only gives a default value, and a whole file can be
    /// inside `#ifndef CONFIG_A` for other reasons. In these cases, the name decides.
    pub fn settle(&mut self, found: &mut Directives) {
        let Some(guard) = self.candidate.take() else {
            return;
        };
        let named_as_guard = is_guard_name(&guard.name);
        let reason = match (guard.defined, self.code_outside) {
            (true, false) if guard.protects_something || named_as_guard => {
                let branch = &mut found.branches[guard.branch.0];
                branch.guard = Some(guard.name);
                branch.condition = Condition::Always;
                branch.otherwise = Condition::Never;
                return;
            }
            (false, false) => BrokenGuardReason::NeverDefined,
            (true, true) => BrokenGuardReason::CodeOutside,
            _ => return,
        };
        if named_as_guard && guard.protects_something {
            found.broken_guard = Some(BrokenGuard {
                name: guard.name,
                reason,
            });
        }
    }
}

/// The macros whose absence is enough to make the condition true. Linux uses such a guard:
/// `#if !defined(_TRACE_H) || defined(TRACE_HEADER_MULTI_READ)`.
fn absent_macros(condition: &Condition) -> Vec<String> {
    let absent = |condition: &Condition| match condition {
        Condition::Not(inner) if let Condition::Defined(name) = &**inner => Some(name.clone()),
        _ => None,
    };
    match condition {
        Condition::Any(parts) => parts.iter().filter_map(absent).collect(),
        other => absent(other).into_iter().collect(),
    }
}

/// Guards are usually named after the header: `_LINUX_LIST_H`, `LIST_H__`, `LIST_H_INCLUDED`.
/// `HAVE_LIST_H` is something else: it says that the system has this header.
fn is_guard_name(name: &str) -> bool {
    let name = name.trim_matches('_').to_uppercase();
    (name.ends_with("_H") || name.ends_with("_H_INCLUDED")) && !name.starts_with("HAVE_")
}
