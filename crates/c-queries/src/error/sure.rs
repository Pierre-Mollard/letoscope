//! What is wrong, or useless, in code that compiles.

use std::collections::HashSet;
use std::ops::Range;

use c_linker::{File, FileId, Kind, Project, Usefulness, View};
use c_parser::{
    BrokenGuardReason, Condition, DirectiveKind, Directives, IncludedPath, Source, TokenKind,
    is_header,
};

use super::{Diagnostic, DiagnosticKind, Fix, with_condition};
use crate::system::System;

pub struct Sure<'p, 't> {
    pub project: &'p Project,
    pub system: Option<System<'p>>,
    pub file: FileId,
    pub text: &'t [u8],
    pub directives: &'t Directives,
}

impl Sure<'_, '_> {
    /// The whole line around a place, with its end.
    fn line(&self, at: usize) -> Range<usize> {
        let is_end = |byte: &u8| *byte == b'\n';
        let start = self.text[..at]
            .iter()
            .rposition(is_end)
            .map_or(0, |end| end + 1);
        let end = self.text[at..]
            .iter()
            .position(is_end)
            .map_or(self.text.len(), |end| at + end + 1);
        start..end
    }

    /// Without the spaces around it, nor a comment after it.
    fn directive(&self, start: usize) -> Range<usize> {
        let mut list = self.directives.list.iter();
        let found = list.find(|directive| directive.start == start);
        start..found.map_or(start + 1, |directive| directive.end)
    }

    fn found(&self, range: Range<usize>, kind: DiagnosticKind, message: String) -> Diagnostic {
        let when = self.project.condition_at(self.file, range.start);
        Diagnostic {
            range,
            kind,
            message: with_condition(message, when),
            is_always: *when == Condition::Always,
            other: None,
            fix: None,
        }
    }

    /// The `#include` lines that nothing needs. `None` once `is_cancelled`.
    pub fn includes(&self, is_cancelled: &dyn Fn() -> bool) -> Option<Vec<Diagnostic>> {
        let view = View::new(self.project, self.file);
        let uses = view.include_uses_until(is_cancelled)?.into_iter();
        let useless = uses.filter(|one| one.usefulness == Usefulness::Useless);
        let path = |start: usize| {
            let mut all = view.file().includes().iter();
            all.find(|include| include.start == start)
                .map(|include| include.path.to_string())
        };
        let useless = useless.filter(|one| !self.brings_needed(&view, one.start));
        let found = useless.filter_map(|one| {
            let stays: Vec<String> = one
                .if_stays
                .iter()
                .filter_map(|&start| path(start))
                .collect();
            let stays = if stays.is_empty() {
                String::new()
            } else {
                format!(", as long as `{}` stays", stays.join("` and `"))
            };
            let name = path(one.start)?;
            let message = format!("nothing needs `{name}` here{stays}");
            let fix = Fix {
                title: format!("remove `{name}`"),
                edits: vec![(self.line(one.start), String::new())],
            };
            Some(Diagnostic {
                // The condition is the one of the line, and nothing else depends on it.
                is_always: true,
                message,
                fix: Some(fix),
                ..self.found(
                    self.directive(one.start),
                    DiagnosticKind::UselessInclude,
                    String::new(),
                )
            })
        });
        Some(found.collect())
    }

    /// Whether the file uses something from outside the project that only comes through this line: `zlib.h` in `our-zlib.h`.
    fn brings_needed(&self, view: &View, start: usize) -> bool {
        let project = self.project;
        let outside = |include: &IncludedPath, found: &mut HashSet<Box<str>>| {
            let files = view.include_at(include.start).map(|(_, files)| files);
            let files = files.unwrap_or_default();
            if files.is_empty() {
                found.insert(include.path.clone());
            }
            for (file, _) in files {
                let all = project.headers_of(file).chain([file]);
                for header in all {
                    let around = View::new(project, header);
                    for one in project.file(header).includes() {
                        let is_inside = around
                            .include_at(one.start)
                            .is_some_and(|(_, files)| !files.is_empty());
                        if !is_inside {
                            found.insert(one.path.clone());
                        }
                    }
                }
            }
        };
        let (mut brought, mut others) = (HashSet::new(), HashSet::new());
        for include in view.file().includes() {
            let found = if include.start == start && !include.is_given {
                &mut brought
            } else {
                &mut others
            };
            outside(include, found);
        }
        let only: Vec<_> = brought.difference(&others).collect();
        if only.is_empty() {
            return false;
        }
        let Some(system) = self.system else {
            return true;
        };
        let files = |path: &str| -> Option<Vec<FileId>> {
            let file = system.project.find_file(system.header(path)?)?;
            Some(system.project.headers_of(file).chain([file]).collect())
        };
        let known: Vec<_> = others
            .iter()
            .filter_map(|path| files(path))
            .flatten()
            .collect();
        let known: HashSet<FileId> = known.into_iter().collect();
        // A header also gives it to the files that include it.
        let is_shared = is_header(project.file(self.file).path());
        let others = view
            .includers()
            .take(if is_shared { usize::MAX } else { 0 });
        let users: Vec<&File> = others
            .map(|user| project.file(user))
            .chain([view.file()])
            .collect();
        only.into_iter().any(|path| {
            // Nobody knows what is in this header.
            let Some(given) = files(path) else {
                return true;
            };
            let given: HashSet<FileId> = given
                .into_iter()
                .filter(|file| !known.contains(file))
                .collect();
            users.iter().flat_map(|user| user.uses()).any(|used| {
                let name = system.project.find_name(project.name(used.name()));
                let places = name.map_or(&[][..], |name| system.project.declared_as(name));
                places.iter().any(|place| given.contains(&place.file))
            })
        })
    }

    /// The same `#include` a second time, under the same condition.
    pub fn repeated_includes(&self) -> Vec<Diagnostic> {
        let view = View::new(self.project, self.file);
        let includes = view.file().includes();
        let asked = includes.iter().enumerate();
        let asked = asked.filter(|(_, include)| !include.is_kept);
        let found = asked.filter_map(|(number, include)| {
            let when = self.project.condition_at(self.file, include.start);
            let first = includes[..number].iter().find(|other| {
                !other.is_given
                    && other.path == include.path
                    && other.is_local == include.is_local
                    && self.project.condition_at(self.file, other.start) == when
            })?;
            // Some headers are made to be read several times.
            let (_, files) = view.include_at(include.start)?;
            let [(header, _)] = &files[..] else {
                return None;
            };
            if !self.project.file(*header).does_nothing_twice() {
                return None;
            }
            let message = format!("`{}` is already included", include.path);
            let mut found = self.found(
                self.directive(include.start),
                DiagnosticKind::UselessInclude,
                message,
            );
            found.other = Some((self.directive(first.start), "here".into()));
            found.fix = Some(Fix {
                title: "remove this line".into(),
                edits: vec![(self.line(include.start), String::new())],
            });
            Some(found)
        });
        found.collect()
    }

    /// The guard of a header that doesn't do its work.
    pub fn guard(&self) -> Option<Diagnostic> {
        let path = self.project.file(self.file).path();
        let broken = self
            .directives
            .broken_guard
            .as_ref()
            .filter(|_| is_header(path))?;
        let mut list = self.directives.list.iter();
        let first = list.find(|one| matches!(one.kind, DirectiveKind::Branch(_)))?;
        if broken.reason != BrokenGuardReason::NeverDefined {
            return None;
        }
        // `#ifndef A_H`, then `#define B_H`
        let next = list
            .next()
            .filter(|one| matches!(one.kind, DirectiveKind::Define(_)));
        let defined = next.and_then(|next| match &next.kind {
            DirectiveKind::Define(defined) => Some(defined.name.start()..defined.name.end()),
            _ => None,
        });
        let message = format!(
            "`{}` is never defined: this doesn't protect the header",
            broken.name
        );
        let mut found = self.found(first.start..first.end, DiagnosticKind::BrokenGuard, message);
        found.is_always = true;
        if let Some(range) = defined {
            found.other = Some((range.clone(), "this name is another one".into()));
            found.fix = Some(Fix {
                title: format!("define `{}`", broken.name),
                edits: vec![(range, broken.name.clone())],
            });
        }
        Some(found)
    }

    /// The sides of an `#if` that no build can have.
    pub fn never_true(&self) -> Vec<Diagnostic> {
        let found = self.directives.list.iter().filter_map(|directive| {
            let DirectiveKind::Branch(id) = directive.kind else {
                return None;
            };
            let branch = self.directives.branch(id);
            // `#if 0` is on purpose.
            let parent = self.directives.full_condition(branch.parent);
            if branch.condition == Condition::Never || parent == Condition::Always {
                return None;
            }
            let all = self.directives.full_condition(Some(id));
            if c_linker::is_possible(&all) || !c_linker::is_possible(&parent) {
                return None;
            }
            let message = format!("this is never compiled: it is inside `{parent}`");
            Some(Diagnostic {
                message,
                is_always: true,
                ..self.found(
                    directive.start..directive.end,
                    DiagnosticKind::NeverTrue,
                    String::new(),
                )
            })
        });
        found.collect()
    }

    /// The `static` functions that nothing uses, in any build.
    pub fn unused(&self) -> Vec<Diagnostic> {
        let project = self.project;
        if is_header(project.file(self.file).path()) {
            return Vec::new();
        }
        let places = project
            .places(self.file)
            .map(|place| project.declared(place));
        // `module_init(a)`: some macros say nothing of what they do with a name.
        let source = Source::new(self.text);
        let tokens = source.tokens();
        let count = |name: &str| {
            let words = tokens.iter().filter(|token| token.kind == TokenKind::Word);
            words
                .filter(|token| *source.text(token) == *name.as_bytes())
                .count()
        };
        let functions =
            places.filter(|one| one.kind == Kind::Function && one.is_defined() && one.is_static());
        let unused = functions.filter(|one| {
            let head = self
                .text
                .get(one.range().start..one.word().end)
                .unwrap_or_default();
            let line = &self.text[self.line(one.range().start).start..one.range().start];
            let is_marked = |text: &[u8]| {
                let text = String::from_utf8_lossy(text).to_lowercase();
                ["used", "constructor", "destructor", "alias", "section"]
                    .iter()
                    .any(|word| text.contains(word))
            };
            // A macro makes several functions at once: some of them are not used.
            let is_written = self.text.get(one.word()) == Some(project.name(one.name()).as_bytes())
                && !head.contains(&b'(');
            let mut all = project.declared_as(one.name()).iter();
            let is_macro = all.any(|&place| project.declared(place).kind == Kind::Macro);
            let own = project
                .places(self.file)
                .filter(|&place| project.declared(place).name() == one.name());
            let is_written =
                is_written && !is_macro && count(project.name(one.name())) == own.count();
            is_written
                && project.used_in(one.name()).is_empty()
                && !is_marked(head)
                && !is_marked(line)
        });
        let found = unused.map(|one| {
            let name = project.name(one.name());
            self.found(
                one.word(),
                DiagnosticKind::Unused,
                format!("nothing uses `{name}`, in any build"),
            )
        });
        // Many at once: a macro joins their names from several parts.
        const MOST: usize = 3;
        let found: Vec<Diagnostic> = found.collect();
        if found.len() > MOST {
            Vec::new()
        } else {
            found
        }
    }
}
