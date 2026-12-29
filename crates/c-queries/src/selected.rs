//! What belongs to the build that the user has selected. Without any, all the builds are there.

use std::ops::Range;

use c_linker::Selected;
use c_parser::{BranchId, Condition, DirectiveKind, Directives, Source};

use crate::Code;
use crate::definition::{Definitions, Sure};
use crate::hover::Hover;

/// Why some code is compiled or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Needs {
    /// What the `#if`s around it test, from the outside: `CONFIG_SMP`.
    pub conditions: Vec<String>,
    /// For the selected build: whether each one is true. `None` when nobody can tell.
    pub are_true: Option<Vec<Option<bool>>>,
    /// Whether the selected build compiles the file.
    pub has_file: Option<bool>,
}

impl Code<'_> {
    /// Asks something about the selected build. `None` when all the builds are there.
    pub(crate) fn in_build<T>(&self, answer: impl FnOnce(&Selected) -> T) -> Option<T> {
        let given = self.build?.clone();
        let is_system = |name: &str| {
            // Without them, nobody knows what they define.
            let Some(system) = self.system else {
                return true;
            };
            let name = system.project.find_name(name);
            name.is_some_and(|name| !system.project.declared_as(name).is_empty())
        };
        let selected = Selected::new(self.project, given, self.read, &is_system);
        Some(answer(&selected))
    }

    /// Whether each of these places is in the selected build. Nobody can tell for the headers of the system.
    pub(crate) fn are_there<'a>(
        &self,
        places: impl Iterator<Item = (&'a str, usize)>,
    ) -> Option<Vec<Option<bool>>> {
        self.in_build(|selected| {
            let is_there = |(path, offset): (&str, usize)| {
                let Some(file) = self.project.find_file(path) else {
                    // The assembly of another processor.
                    return selected.is_outside(path).then_some(false);
                };
                // When nothing says whether a file is compiled, its own `#if`s are all that is known.
                let is_there = selected.has_code(file, offset);
                is_there.or_else(|| selected.is_true_at(file, offset))
            };
            places.map(is_there).collect()
        })
    }

    /// The same as [`Self::keep_build`], for what is shown about a name.
    pub(crate) fn keep_shown(&self, mut found: Hover) -> Hover {
        let places = found.shown.iter().map(|one| (&*one.path, one.start));
        let Some(are_there) = self.are_there(places) else {
            return found;
        };
        let is_out = |one: &Option<bool>| *one == Some(false);
        if !are_there.is_empty() && are_there.iter().all(is_out) {
            found.is_left_out = true;
            return found;
        }
        let mut each = are_there.iter();
        found.shown.retain(|_| !each.next().is_some_and(is_out));
        let count = are_there.len() - found.shown.len();
        found.count -= count;
        found.others += count;
        if found.count == 1 && are_there.contains(&Some(true)) && found.sure < Sure::Outside {
            found.sure = Sure::Certain;
        }
        found
    }

    /// Leaves out the places of the other builds. When they are all there, they stay.
    pub(crate) fn keep_build(&self, mut found: Definitions) -> Definitions {
        let places = found.places.iter();
        let Some(are_there) = self.are_there(places.map(|one| (&*one.path, one.word.start))) else {
            return found;
        };
        found.is_left_out =
            !are_there.is_empty() && are_there.iter().all(|one| *one == Some(false));
        if found.is_left_out {
            return found;
        }
        let mut each = are_there.iter();
        found.places.retain(|_| each.next() != Some(&Some(false)));
        let is_only = found.places.len() == 1 && are_there.contains(&Some(true));
        if is_only && found.sure < Sure::Outside {
            found.sure = Sure::Certain;
        }
        found
    }
}

/// The parts of a file that the selected build doesn't compile. The lines of the `#if`s are not in them.
pub fn left_out(code: &Code, path: &str, text: &[u8]) -> Vec<Range<usize>> {
    let Some(file) = code.project.find_file(path) else {
        return Vec::new();
    };
    let source = Source::of_file(path, text);
    let directives = Directives::read(&source, &source.tokens());
    let found = code.in_build(|selected| {
        if selected.has_file(file) == Some(false) {
            return std::iter::once(0..text.len()).collect();
        }
        let is_out = |branch: BranchId, offset: usize| {
            let condition = directives.full_condition(Some(branch));
            selected.is_true(&condition, file, offset) == Some(false)
        };
        let mut found: Vec<Range<usize>> = Vec::new();
        // Where the current part starts, for the sides that are open.
        let mut open: Vec<Option<usize>> = Vec::new();
        for directive in &directives.list {
            let end = |found: &mut Vec<Range<usize>>, start: Option<Option<usize>>| {
                found.extend(start.flatten().map(|start| start..directive.start));
            };
            match directive.kind {
                DirectiveKind::Branch(id) => {
                    if !directives.branch(id).is_first {
                        end(&mut found, open.pop());
                    }
                    // What is inside a part that is left out is in it already.
                    let is_inside = open.iter().any(Option::is_some);
                    let is_out = !is_inside && is_out(id, directive.end);
                    open.push(is_out.then_some(directive.end));
                }
                DirectiveKind::Endif => end(&mut found, open.pop()),
                _ => {}
            }
        }
        found.extend(open.into_iter().flatten().map(|start| start..text.len()));
        found
    });
    found.unwrap_or_default()
}

/// What the line at an offset needs to be compiled.
pub fn needs(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Needs> {
    let file = code.project.find_file(path)?;
    let source = Source::of_file(path, text);
    let directives = Directives::read(&source, &source.tokens());
    let before = directives.list.iter().take_while(|one| one.start <= offset);
    let branch = before.last().and_then(|one| match one.kind {
        DirectiveKind::Branch(id) => Some(id),
        _ => one.branch,
    });
    let mut parts = Vec::new();
    let mut next = branch;
    while let Some(id) = next {
        let branch = directives.branch(id);
        if branch.guard.is_none() && branch.condition != Condition::Always {
            parts.push(branch.condition.clone());
        }
        next = branch.parent;
    }
    parts.reverse();
    let found = code.in_build(|selected| {
        let is_true = |part| selected.is_true(part, file, offset);
        (parts.iter().map(is_true).collect(), selected.has_file(file))
    });
    let (are_true, has_file) = found.unzip();
    Some(Needs {
        conditions: parts.iter().map(crate::branch::short).collect(),
        are_true,
        has_file: has_file.flatten(),
    })
}
