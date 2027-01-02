//! The names that lead nowhere, the calls with a wrong number of arguments, and the fields that a structure doesn't have.
//!
//! A project that compiles has none of them. But what the project knows isn't complete: a header that the build makes, a
//! library that isn't installed here... So a name is only reported when no other file uses it, or when its header is known.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use c_linker::{Declared, FileId, Kind, LinkKind, NameId, Place, Project, Used, View, can_be_true};
use c_parser::{
    Condition, Directives, Field, FieldOf, IncludedPath, Locals, Source, Token, TokenKind, UseKind,
    is_header,
};

use super::doubt::{Before, Made, Old, are_alike, is_declared_in_macro, is_declaring, is_loud};
use super::similar::Best;
use super::{Diagnostic, DiagnosticKind, Fix, with_condition};
use crate::definition::Sure;
use crate::include::{AddedInclude, Includer};
use crate::known::Known;
use crate::late::is_late;
use crate::system::System;
use crate::text::Text;
use c_linker::system::value;
use c_linker::types::{FileTypes, Follower, Spot};

pub struct Names<'c, 'p, 't> {
    pub known: &'c Known<'p>,
    pub file: FileId,
    pub text: &'t [u8],
    /// `None` when nobody has opened the file.
    pub before: Option<Before<'t>>,
}

/// What is read of a file only once a name isn't declared.
pub(super) struct Doubts<'n, 'c, 'p, 't> {
    names: &'n Names<'c, 'p, 't>,
    missing: OnceCell<Option<Vec<Vec<&'p Condition>>>>,
    old: OnceCell<Option<Old>>,
    made: OnceCell<Made>,
    /// The names that nothing declares.
    unknown: OnceCell<HashSet<NameId>>,
}

/// How many arguments a function takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Count {
    least: usize,
    /// `None` after `...`.
    most: Option<usize>,
}

impl<'p> Names<'_, 'p, '_> {
    pub(super) fn project(&self) -> &'p Project {
        self.known.code.project
    }

    /// The `#include` lines that lead to no file.
    pub fn includes(&self) -> Vec<Diagnostic> {
        let project = self.project();
        let view = View::new(project, self.file);
        let includes = view.file().includes().iter();
        let missing = includes.filter(|include| !self.leads_somewhere(&view, include));
        let found = missing.filter_map(|include| {
            // A header that the build makes, or the one of a library that isn't there, looks like no other one.
            if !include.is_local || include.is_given {
                return None;
            }
            let similar = self.similar_path(&include.path)?;
            let line = self.text[include.start..]
                .split(|byte| *byte == b'\n')
                .next()?;
            let mut parts = line.windows(include.path.len());
            let start = include.start + parts.position(|part| part == include.path.as_bytes())?;
            let range = start..start + include.path.len();
            let when = project.condition_at(self.file, include.start);
            Some(Diagnostic {
                range: range.clone(),
                kind: DiagnosticKind::MissingFile,
                message: with_condition(
                    format!("`{}` is not found: is it `{similar}`?", include.path),
                    when,
                ),
                is_always: *when == Condition::Always,
                other: None,
                fix: Some(Fix {
                    title: format!("write `{similar}`"),
                    edits: vec![(range, similar)],
                }),
            })
        });
        found.collect()
    }

    fn leads_somewhere(&self, view: &View, include: &IncludedPath) -> bool {
        if include.is_given && self.project().headers().find(&include.path).is_some() {
            return true;
        }
        let found = view.include_at(include.start).filter(|_| !include.is_given);
        let system = self.known.code.system;
        found.is_some_and(|(_, files)| !files.is_empty())
            || system.is_some_and(|system| system.header(&include.path).is_some())
    }

    /// The path of an `#include` of the project that differs by a typing mistake. `None` when another file already has this
    /// one.
    fn similar_path(&self, path: &str) -> Option<String> {
        let included = self.known.cache().included(self.project());
        let is_other = |file: &FileId| *file != self.file;
        let mut same = included.with_name(path).filter(|one| *one.path == *path);
        if same.any(|one| one.files.iter().any(is_other)) {
            return None;
        }
        let similar = included
            .list
            .iter()
            .filter(|one| are_similar(path, &one.path));
        let best = similar.max_by_key(|one| one.files.len());
        best.map(|one| one.path.to_string())
    }

    /// The conditions of what the file includes, and that isn't there, in each of its headers. `None` when a macro gives the
    /// name of a header.
    fn missing(&self) -> Option<Vec<Vec<&'p Condition>>> {
        let project = self.project();
        let files = project.headers_of(self.file).chain([self.file]);
        let missing = files.map(|file| {
            let view = View::new(project, file);
            // `#include LUA_USER_H`
            let is_always = |at: usize| *project.condition_at(file, at) == Condition::Always;
            if view.file().computed_includes().any(|(at, _)| is_always(at)) {
                return None;
            }
            let missing = view.file().includes().iter();
            let missing = missing.filter(|include| !self.leads_somewhere(&view, include));
            let conditions = missing.map(|include| project.condition_at(file, include.start));
            Some(
                conditions
                    .filter(|when| value(when) != Some(false))
                    .collect(),
            )
        });
        missing.collect()
    }

    /// Whether it is compiled alone: what a header needs can come from the file that includes it.
    fn is_alone(&self) -> bool {
        let project = self.project();
        let path = project.file(self.file).path();
        let is_compiled = |path: &str| project.headers().is_compiled(path);
        let included = self.known.cache().included(project);
        let mut includers = included.with_name(path).flat_map(|one| &one.files);
        // `onelua.c` includes all the files of Lua, but the build compiles each one, and not `onelua.c`.
        path.ends_with(".c")
            && !self.is_fragment()
            && includers.all(|&file| is_compiled(path) && !is_compiled(project.file(file).path()))
    }

    /// `{ ... }`, with nothing before it: another file includes it in the middle of a function or of a table, even when nothing
    /// says which one.
    fn is_fragment(&self) -> bool {
        let source = Source::new(self.text);
        let tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let mut lines = directives.list.iter().peekable();
        let first = tokens.iter().find(|token| {
            while lines.next_if(|line| line.end <= token.start()).is_some() {}
            let is_directive = lines.peek().is_some_and(|line| line.start <= token.start());
            token.kind.is_significant() && !is_directive
        });
        first.is_some_and(|first| self.text[first.start()] == b'{')
    }

    /// The names that nothing declares, or whose header isn't included.
    pub fn names(&self) -> Vec<Diagnostic> {
        let project = self.project();
        let view = View::new(project, self.file);
        let mut verdicts: HashMap<(NameId, UseKind), Option<Unknown>> = HashMap::new();
        let (mut found, mut others) = (Vec::new(), Vec::new());
        let is_alone = self.is_alone();
        // Without an older text, nobody knows what the files that include it give.
        let can_be_read = is_alone || self.before.is_some() && self.is_plain_header();
        if !can_be_read {
            return found;
        }
        let doubts = Doubts::new(self);
        let scopes = self.scopes(&doubts);
        let inside = OnceCell::new();
        let (mut searched, mut is_lost) = (0, false);
        for used in view.file().uses() {
            if is_late() {
                break;
            }
            if used.is_local() || used.is_test() || used.is_in_macro() || !is_name(used.kind) {
                continue;
            }
            let verdict = verdicts.entry((used.name(), used.kind));
            let verdict = verdict.or_insert_with(|| self.unknown(&view, used, &doubts));
            let Some(unknown) = verdict else {
                continue;
            };
            let name = project.name(used.name());
            // `extern void push(int);` in a function: the project doesn't have it.
            let inside = inside.get_or_init(|| self.declared_inside());
            if inside.contains(name) {
                continue;
            }
            // A macro can make it from another word.
            if self.text.get(used.word()) != Some(name.as_bytes()) {
                continue;
            }
            if scopes.iter().any(|one| one.range == used.word()) {
                continue;
            }
            // What is declared somewhere can come from the files that include this header.
            let is_nowhere = unknown.header.is_none() && unknown.only_in.is_none();
            let is_right_place =
                is_alone || is_nowhere && doubts.is_new(used) && self.is_sure_in_header(used);
            if !is_right_place {
                continue;
            }
            if self.is_field_in_macro(used.start()) {
                continue;
            }
            // It was already there: when something is missing, it is often the project that isn't understood. And a pointer to a
            // structure doesn't need its declaration.
            let is_old = doubts.is_old(name);
            let is_type = matches!(used.kind, UseKind::Struct | UseKind::Union | UseKind::Enum);
            if is_old && (is_type || !doubts.is_complete())
                || unknown.header.is_none() && doubts.can_be_declared(used)
            {
                continue;
            }
            let when = project.condition_at(self.file, used.start());
            // The code for another system, whose names nobody can know here.
            let is_known = match &unknown.header {
                None => *when == Condition::Always || doubts.is_new_when(used, when),
                Some(_) => !unknown.is_of_system || value(when) == Some(true),
            };
            if !is_known {
                continue;
            }
            let message = match (&unknown.header, unknown.only_in) {
                (Some(header), _) => {
                    format!("`{name}` is not declared here: `{}` gives it", header.path)
                }
                (None, Some(other)) => {
                    let other = project.file(other).path();
                    format!("`{name}` is not declared here: only `{other}` has it")
                }
                (None, None) => format!("`{name}` is not declared anywhere"),
            };
            // `gchar` can come from a header that isn't there, but `conter` is `counter` when this one is just above.
            let can_be_similar = unknown.is_sure
                || self.count_words(name) == 1 && !self.is_in_macro_call(used.start());
            // With so many of them, it is the project that isn't understood, and each one takes some time.
            const MOST_SEARCHED: usize = 12;
            let similar = match unknown.header {
                None if can_be_similar && searched >= MOST_SEARCHED => {
                    is_lost = true;
                    None
                }
                None if can_be_similar => {
                    searched += 1;
                    self.similar_name(name, used.kind, used.start())
                }
                _ => None,
            };
            let similar = similar.filter(|(other, is_local)| {
                unknown.is_sure || *is_local && !other.eq_ignore_ascii_case(name)
            });
            let similar = similar.map(|(name, _)| name);
            let message = match &similar {
                Some(similar) => format!("{message}: is it `{similar}`?"),
                None if !unknown.is_sure => continue,
                None => message,
            };
            let include = unknown.header.as_ref().map(|header| Fix {
                title: format!("include `{}`", header.path),
                edits: vec![(header.at..header.at, header.text.clone())],
            });
            let one = Diagnostic {
                range: used.word(),
                kind: DiagnosticKind::UnknownName,
                message: with_condition(message, when),
                is_always: *when == Condition::Always,
                other: None,
                fix: include.or_else(|| similar.map(|similar| written_as(used.word(), similar))),
            };
            // All the new ones are shown.
            match is_nowhere && (is_old || self.before.is_none()) {
                true => others.push(one),
                false => found.push(one),
            }
        }
        if !is_lost {
            found.extend(only_some(others, self.text));
        }
        found.extend(scopes);
        found
    }

    /// Many macros of the headers write a field: `PRIVATE(size);`. What is in the code of a function can't be one.
    fn is_sure_in_header(&self, used: &Used) -> bool {
        let file = self.project().file(self.file);
        let mut functions = file.declared().iter();
        let is_in_code = functions.any(|one| {
            one.kind == Kind::Function
                && one.is_defined()
                && one.range().contains(&used.start())
                && used.start() > one.word().end
        });
        is_in_code && !self.is_in_macro_call(used.start())
    }

    /// `a->PRIVATE(size)`
    fn is_field_in_macro(&self, at: usize) -> bool {
        let before = self.text[..at].trim_ascii_end();
        let Some(before) = before.strip_suffix(b"(") else {
            return false;
        };
        let is_letter = |byte: &&u8| byte.is_ascii_alphanumeric() || **byte == b'_';
        let before = before.trim_ascii_end();
        let count = before.iter().rev().take_while(is_letter).count();
        let before = before[..before.len() - count].trim_ascii_end();
        count > 0 && (before.ends_with(b"->") || before.ends_with(b"."))
    }

    /// Whether it is a header that is only included between the functions: the code around it gives it no local variable.
    fn is_plain_header(&self) -> bool {
        let project = self.project();
        // Not `config.h.in`, that the build changes.
        if !project.file(self.file).path().ends_with(".h") || self.is_fragment() {
            return false;
        }
        project.included_from(self.file).all(|user| {
            let view = View::new(project, user);
            let includes = view.file().includes().iter();
            let own = includes.filter(|include| {
                let found = view.include_at(include.start);
                found.is_some_and(|(_, files)| files.iter().any(|(file, _)| *file == self.file))
            });
            let is_inside = |at: usize| {
                let mut declared = view.file().declared().iter();
                declared.any(|one| one.kind != Kind::Macro && one.range().contains(&at))
            };
            own.into_iter().all(|include| !is_inside(include.start))
        })
    }

    fn count_words(&self, name: &str) -> usize {
        let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
        let words = self.text.split(|byte| !is_letter(byte));
        words.filter(|word| *word == name.as_bytes()).count()
    }

    /// What the functions of the file declare for all of it.
    fn declared_inside(&self) -> HashSet<String> {
        let path = self.project().file(self.file).path();
        let source = Source::of_file(path, self.text);
        let locals = Locals::read(&source, path, self.project().macros());
        let names = locals.global.iter().map(|name| source.text(name));
        names
            .map(|name| String::from_utf8_lossy(&name).into_owned())
            .collect()
    }

    /// `None` when something can declare it.
    fn unknown(&self, view: &View, used: &Used, doubts: &Doubts) -> Option<Unknown> {
        let project = self.project();
        let name = project.name(used.name());
        // Kconfig, or the build, gives the options.
        if name.starts_with("__") || name.starts_with("CONFIG_") || is_known_by_compiler(name) {
            return None;
        }
        if used.kind == UseKind::Type && self.is_typedef_of_macro(name) {
            return None;
        }
        let links = view.links(used)?;
        let places: Vec<Place> = links.list.iter().map(|link| link.place).collect();
        let mut places = [&places[..], &links.declared].concat();
        let all = project.declared_as(used.name());
        let is_code = |place: &&Place| {
            let kind = project.declared(**place).kind;
            matches!(kind, Kind::Function | Kind::Variable)
        };
        if places.is_empty() {
            places = all.to_vec();
        } else if places.iter().any(|place| is_code(&place)) {
            // What is found is its definition, in a `.c` file. The headers that declare it are not seen.
            places.extend(all.iter().filter(is_code));
        }
        if places
            .iter()
            .any(|place| project.sees(self.file, place.file))
        {
            return None;
        }
        let system = self.known.code.system?;
        let is_all_known = || doubts.is_complete();
        if is_declared(system.project, name) {
            let is_only_there = places.is_empty() && is_all_known();
            return is_only_there.then(|| self.unknown_in_system(&system, used))?;
        }
        if places.is_empty() {
            let can_be_known = links.kind != LinkKind::Outside || self.is_used_elsewhere(used);
            return (!can_be_known).then(|| Unknown {
                is_sure: is_all_known() || doubts.is_new(used),
                ..Unknown::default()
            });
        }
        // What is `static` somewhere else can't be the one.
        let is_reachable = |place: &&Place| {
            let declared: &Declared = project.declared(**place);
            is_header(project.file(place.file).path()) && !declared.is_static()
        };
        let headers: Vec<Place> = places.iter().filter(is_reachable).copied().collect();
        if headers.is_empty() {
            let found = self.unknown_in_other(used, all);
            // When it was already there, it is more often a macro, or another build, that isn't understood.
            let can_be_new = || self.before.is_some() && !doubts.is_old(name);
            return found.filter(|_| can_be_new() && (is_all_known() || doubts.is_new(used)));
        }
        // The other files that use it all include one of its headers: this one should too.
        let sees = |user: FileId| headers.iter().any(|place| project.sees(user, place.file));
        let mut users = self.other_users(used.name());
        if !sees(users.next()?) || !users.all(sees) {
            return None;
        }
        if !is_all_known() || headers.iter().any(|place| self.includes_its_name(place)) {
            return None;
        }
        let includer = Includer::new(self.known, self.file, self.text, used.start());
        let header = includer.for_project(*headers.first()?)?;
        Some(Unknown {
            header: Some(header),
            is_sure: true,
            ..Unknown::default()
        })
    }

    /// A name that only other `.c` files declare, so that nothing here can see it.
    fn unknown_in_other(&self, used: &Used, all: &[Place]) -> Option<Unknown> {
        let project = self.project();
        // `struct a *b;` needs nothing else.
        if matches!(used.kind, UseKind::Struct | UseKind::Union | UseKind::Enum) {
            return None;
        }
        let is_of_code = |place: &Place| project.file(place.file).path().ends_with(".c");
        let has_it = |user: FileId| {
            let mut all = all.iter();
            all.any(|place| user == place.file || project.sees(user, place.file))
        };
        // Otherwise, something else gives it to them.
        let is_hidden =
            all.iter().all(is_of_code) && self.real_users(used).all(has_it) && !has_it(self.file);
        is_hidden.then(|| Unknown {
            only_in: all.first().map(|place| place.file),
            is_sure: true,
            ..Unknown::default()
        })
    }

    /// The other files whose code takes this name from somewhere else. A local variable and the text of a macro say nothing.
    fn real_users(&self, used: &Used) -> impl Iterator<Item = FileId> {
        let project = self.project();
        let name = used.name();
        let is_loud = is_loud(project.name(name));
        let users = project.used_in(name).iter().copied();
        users.filter(move |&user| {
            // `#if ENABLE_A`: the build gives the options.
            let is_real = |one: &Used| {
                let is_code = !one.is_local() && (is_loud || !one.is_in_macro());
                one.name() == name && (one.is_test() || is_code && is_name(one.kind))
            };
            user != self.file && project.file(user).uses().iter().any(is_real)
        })
    }

    fn is_used_elsewhere(&self, used: &Used) -> bool {
        self.real_users(used).next().is_some()
    }

    /// Whether the file includes a header with the same name as the one of a place: `"evsel.h"`, when the project has
    /// several of them. The build can take this one.
    fn includes_its_name(&self, place: &Place) -> bool {
        let project = self.project();
        let name = |path: &'_ str| path.rfind('/').map_or(0, |at| at + 1);
        let path = project.file(place.file).path();
        let includes = project.file(self.file).includes();
        let mut paths = includes.iter().map(|include| &*include.path);
        paths.any(|one| one[name(one)..] == path[name(path)..])
    }

    /// Some of the other `.c` files that use a name.
    fn other_users(&self, name: NameId) -> impl Iterator<Item = FileId> {
        const MOST: usize = 50;
        let project = self.project();
        let users = project.used_in(name).iter().copied();
        let users =
            users.filter(|&user| user != self.file && !is_header(project.file(user).path()));
        users.take(MOST)
    }

    /// A name that only the headers of the system give, such as `strlen`. `None` when the file includes one of them.
    fn unknown_in_system(&self, system: &System, used: &Used) -> Option<Unknown> {
        let name = self.project().name(used.name());
        let linked = system.linked();
        let all = system.project.find_name(name)?;
        let all = system.project.declared_as(all);
        let sees = |file: FileId| {
            let seen = self.known.seen_of_system(&linked, file);
            all.iter().any(|place| seen.contains(&place.file))
        };
        if sees(self.file) || !self.other_users(used.name()).all(sees) {
            return None;
        }
        let places = linked.find(name, used.kind);
        if places.is_empty() {
            return None;
        }
        let includer = Includer::new(self.known, self.file, self.text, used.start());
        let mut places = places.iter().map(|(place, _)| *place);
        let header = includer.for_standard(name);
        let header =
            header.or_else(|| places.find_map(|place| includer.for_system(system, place)))?;
        Some(Unknown {
            header: Some(header),
            is_of_system: true,
            is_sure: true,
            ..Unknown::default()
        })
    }

    /// `typedef LIST(a) name;`: only the macro knows what it is.
    fn is_typedef_of_macro(&self, name: &str) -> bool {
        let mut lines = self.text.split(|byte| *byte == b'\n');
        lines.any(|line| {
            let line = line.trim_ascii();
            line.starts_with(b"typedef")
                && line.windows(name.len()).any(|part| part == name.as_bytes())
        })
    }

    /// The calls that don't give as many arguments as the function takes.
    pub fn arguments(&self) -> Vec<Diagnostic> {
        let project = self.project();
        let view = View::new(project, self.file);
        let source = Source::of_file(project.file(self.file).path(), self.text);
        let tokens: Vec<Token> = source
            .tokens()
            .into_iter()
            .filter(|token| token.kind.is_significant())
            .collect();
        let mut counts: HashMap<NameId, Option<(Count, Place)>> = HashMap::new();
        let mut found = Vec::new();
        let uses = view.file().uses().iter();
        for used in uses
            .filter(|used| used.kind == UseKind::Call && !used.is_in_macro() && !used.is_local())
        {
            if is_late() {
                break;
            }
            let count = counts
                .entry(used.name())
                .or_insert_with(|| self.count_of(&view, used));
            let Some((count, _)) = count else {
                continue;
            };
            let Ok(at) = tokens.binary_search_by_key(&used.start(), Token::start) else {
                continue;
            };
            let Some(given) = count_arguments(&source, &tokens[at + 1..]) else {
                continue;
            };
            // `f(PAIR(a))`: a macro can give several of them.
            if self.has_list(&source, &tokens[at + 1..]) {
                continue;
            }
            let is_right = given >= count.least && count.most.is_none_or(|most| given <= most);
            if is_right {
                continue;
            }
            let name = project.name(used.name());
            let wanted = match count.most {
                Some(1) => "1 argument".to_owned(),
                Some(most) => format!("{most} arguments"),
                None => format!("at least {} arguments", count.least),
            };
            let when = project.condition_at(self.file, used.start());
            found.push(Diagnostic {
                range: used.word(),
                kind: DiagnosticKind::Arguments,
                message: with_condition(format!("`{name}` takes {wanted}, and not {given}"), when),
                is_always: *when == Condition::Always,
                other: None,
                fix: None,
            });
        }
        found
    }

    /// Whether a macro between the first parentheses can give several arguments: `PAIR(a)`, or a list of numbers.
    fn has_list(&self, source: &Source, tokens: &[Token]) -> bool {
        let project = self.project();
        let mut depth = 0;
        for (token, next) in tokens.iter().zip(tokens.iter().skip(1)) {
            match &*source.text(token) {
                b"(" => depth += 1,
                b")" => depth -= 1,
                text if token.kind == TokenKind::Word => {
                    let is_called = *source.text(next) == *b"(";
                    let name = project.find_name(&String::from_utf8_lossy(text));
                    let declared = name.map_or(&[][..], |name| project.declared_as(name));
                    if declared.iter().any(|&place| self.is_list(place, is_called)) {
                        return true;
                    }
                }
                _ => {}
            }
            if depth == 0 {
                return false;
            }
        }
        false
    }

    fn is_list(&self, place: Place, is_called: bool) -> bool {
        let declared = self.project().declared(place);
        if declared.kind != Kind::Macro || is_called {
            return declared.kind == Kind::Macro;
        }
        let bytes = self.bytes(Spot::own(place.file));
        let text = bytes.as_ref().and_then(|bytes| bytes.get(declared.range()));
        text.is_none_or(|text| text.contains(&b','))
    }

    pub(super) fn is_function_of_system(&self, name: &str) -> bool {
        self.is_of_system(name, &[Kind::Function])
    }

    /// Whether the system gives a type with this name.
    pub(super) fn is_type_of_system(&self, name: &str) -> bool {
        self.is_of_system(name, &[Kind::Typedef, Kind::Macro])
    }

    fn is_of_system(&self, name: &str, kinds: &[Kind]) -> bool {
        let system = self.known.code.system.map(|system| system.project);
        let found = system.and_then(|project| Some((project, project.find_name(name)?)));
        found.is_some_and(|(project, id)| {
            let mut all = project.declared_as(id).iter();
            all.any(|&place| kinds.contains(&project.declared(place).kind))
        })
    }

    pub(super) fn bytes(&self, file: Spot) -> Option<Arc<[u8]>> {
        if file == Spot::own(self.file) {
            Some(Arc::from(self.text))
        } else {
            self.known.text(file)
        }
    }

    /// Whether a place is in the arguments of a macro, that can forget them.
    pub(super) fn is_in_macro_call(&self, at: usize) -> bool {
        const FAR: usize = 2000;
        let project = self.project();
        let text = &self.text[at.saturating_sub(FAR)..at];
        let mut depth = 0;
        for (index, byte) in text.iter().enumerate().rev() {
            match byte {
                b')' => depth += 1,
                b'(' if depth > 0 => depth -= 1,
                b'(' => {
                    let before = text[..index].trim_ascii_end();
                    let is_word = |byte: &&u8| byte.is_ascii_alphanumeric() || **byte == b'_';
                    let length = before.iter().rev().take_while(is_word).count();
                    let name = String::from_utf8_lossy(&before[before.len() - length..]);
                    let declared = project
                        .find_name(&name)
                        .map_or(&[][..], |id| project.declared_as(id));
                    if declared
                        .iter()
                        .any(|&place| project.declared(place).kind == Kind::Macro)
                    {
                        return true;
                    }
                }
                b';' | b'{' | b'}' if depth == 0 => return false,
                _ => {}
            }
        }
        false
    }

    /// When all the declarations that the file sees say the same thing.
    fn count_of(&self, view: &View, used: &Used) -> Option<(Count, Place)> {
        let project = self.project();
        let links = view.links(used)?;
        if links.kind == LinkKind::CantTell {
            return None;
        }
        let places: Vec<Place> = links.list.iter().map(|link| link.place).collect();
        let places = [&places[..], &links.declared].concat();
        if !places
            .iter()
            .any(|place| project.sees(self.file, place.file))
        {
            return None;
        }
        // A side of an `#if` can have its own one.
        let all = project.declared_as(used.name()).iter();
        let here = all.filter(|place| {
            place.file == self.file || project.declared(**place).kind == Kind::Macro
        });
        let places = places.into_iter().chain(here.copied());
        let mut found = None;
        for place in places {
            let declared = project.declared(place);
            if declared.kind != Kind::Function || declared.is_alias() {
                return None;
            }
            let text = if place.file == self.file {
                Arc::from(self.text)
            } else {
                self.known.text(Spot::own(place.file))?
            };
            let code = text.get(declared.word().start..declared.range().end)?;
            let count = count_parameters(code)?;
            if found.is_some_and(|(known, _)| known != count) {
                return None;
            }
            found = Some((count, place));
        }
        found
    }

    /// The fields that no structure of this type has.
    pub fn fields(&self) -> Vec<Diagnostic> {
        let project = self.project();
        let own = Spot::own(self.file);
        let types = Arc::new(FileTypes::read(project, self.file, self.text));
        let follower = Follower::new(self.known, Some((own, types.clone())));
        let source = Source::of_file(project.file(self.file).path(), self.text);
        let directives = Directives::read(&source, &source.tokens());
        let mut found = Vec::new();
        for used in &types.types.fields {
            if is_late() {
                break;
            }
            let word = used.name.start()..used.name.end();
            let name = String::from_utf8_lossy(&self.text[word.clone()]).into_owned();
            let mut lines = directives.list.iter();
            if self.is_in_macro_call(word.start)
                || lines.any(|line| (line.start..line.end).contains(&word.start))
            {
                continue;
            }
            if !matches!(used.of, FieldOf::Value(_))
                || !follower.fields(own, &name, &used.of).is_empty()
            {
                continue;
            }
            // `#define sk_family __sk_common.skc_family`
            let id = project.find_name(&name);
            let declared = id.map_or(&[][..], |id| project.declared_as(id));
            if declared
                .iter()
                .any(|&place| project.declared(place).kind == Kind::Macro)
            {
                continue;
            }
            // `a->PRIVATE(b)`, with a macro of a library.
            if self.text[word.end..].trim_ascii_start().starts_with(b"(")
                && id.is_none_or(|id| project.with_field(id).is_empty())
            {
                continue;
            }
            let all = follower.all_fields(own, &used.of);
            if all.is_empty()
                || !all.iter().all(|(file, field, sure)| {
                    *sure == Sure::Certain && self.is_whole(*file, field)
                })
            {
                continue;
            }
            let when = project.condition_at(self.file, word.start);
            let mut best = Best::default();
            for field in all.iter().filter_map(|(_, field, _)| field.name.as_deref()) {
                best.add(&name, field, 0);
            }
            let similar = best.find().map(|(name, _)| name);
            let message = format!("there is no field `{name}` in this structure");
            let message = match &similar {
                Some(similar) => format!("{message}: is it `{similar}`?"),
                None => message,
            };
            found.push(Diagnostic {
                message: with_condition(message, when),
                is_always: *when == Condition::Always,
                fix: similar.map(|similar| written_as(word.clone(), similar)),
                range: word,
                kind: DiagnosticKind::UnknownField,
                other: None,
            });
        }
        only_some(found, self.text)
    }

    /// Whether all the fields of the structure that has this one are written there, and not in a macro or in another structure
    /// without a name.
    fn is_whole(&self, file: Spot, field: &Field) -> bool {
        if file.is_system {
            return false;
        }
        let bytes = if file == Spot::own(self.file) {
            Some(Arc::from(self.text))
        } else {
            self.known.text(file)
        };
        let Some(bytes) = bytes else {
            return false;
        };
        let text = Text::new(self.known.path(file), &bytes);
        let Some(range) = text.braces_around(field.at) else {
            return false;
        };
        // Each platform can have its own one.
        let project = self.known.project_of(file);
        let around = project.places(file.file).filter(|&place| {
            let own = project.declared(place);
            let is_type = matches!(own.kind, Kind::Struct | Kind::Union | Kind::Typedef);
            is_type && own.range().start <= range.start && own.range().end >= range.end
        });
        let names: Vec<NameId> = around.map(|place| project.declared(place).name()).collect();
        let is_alone = |name: &NameId| {
            let all = project.declared_as(*name).iter();
            let defined = all.filter(|place| project.declared(**place).is_defined());
            defined
                .map(|place| place.file)
                .collect::<HashSet<_>>()
                .len()
                == 1
        };
        if names.is_empty() || !names.iter().all(is_alone) {
            return false;
        }
        let source = Source::new(&bytes[range]);
        let tokens: Vec<Token> = source
            .tokens()
            .into_iter()
            .filter(|token| token.kind.is_significant())
            .collect();
        let text = |at: usize| source.text(&tokens[at]);
        // `STAILQ_HEAD(a, b) c;`, and `struct a;`, but not `int (*a)(void)`.
        !(1..tokens.len()).any(|at| {
            let is_word = |at: usize| tokens[at].kind == TokenKind::Word;
            let next = tokens.get(at + 1).map(|next| source.text(next));
            let is_macro =
                *text(at) == *b"(" && is_word(at - 1) && next.is_some_and(|next| *next != *b"*");
            let is_unnamed = at > 2
                && *text(at) == *b";"
                && is_word(at - 1)
                && matches!(&*text(at - 2), b";" | b"{" | b"}" | b"struct" | b"union");
            // `int (*a)[4];`
            let is_array = *text(at) == *b"[" && *text(at - 1) == *b")";
            is_macro || is_unnamed || is_array
        })
    }
}

#[derive(Clone, Default)]
struct Unknown {
    /// What to include to have it.
    header: Option<AddedInclude>,
    /// The `.c` file that keeps it for itself.
    only_in: Option<FileId>,
    /// It is a header of the compiler or of the C library.
    is_of_system: bool,
    /// Everything that the file includes is known. Otherwise, only a name that is close to another one is a mistake.
    is_sure: bool,
}

fn written_as(word: Range<usize>, name: String) -> Fix {
    Fix {
        title: format!("write `{name}`"),
        edits: vec![(word, name)],
    }
}

/// Someone who types makes a few mistakes at a time. When there are more, it is the project that isn't understood: some names
/// are made by a macro, or by the build.
fn only_some(found: Vec<Diagnostic>, text: &[u8]) -> Vec<Diagnostic> {
    const MOST: usize = 4;
    let names: HashSet<&[u8]> = found.iter().map(|one| &text[one.range.clone()]).collect();
    if names.len() > MOST {
        Vec::new()
    } else {
        found
    }
}

impl<'n, 'c, 'p, 't> Doubts<'n, 'c, 'p, 't> {
    fn new(names: &'n Names<'c, 'p, 't>) -> Self {
        Self {
            names,
            missing: OnceCell::new(),
            old: OnceCell::new(),
            made: OnceCell::new(),
            unknown: OnceCell::new(),
        }
    }

    fn missing(&self) -> Option<&[Vec<&'p Condition>]> {
        self.missing.get_or_init(|| self.names.missing()).as_deref()
    }

    /// Whether everything that the file includes is known, so that a name that nothing declares is a mistake.
    fn is_complete(&self) -> bool {
        // `#ifdef A`, a header, `#else`, another one: when none of them is there, something is always missing.
        let is_enough = |missing: &Vec<&Condition>| missing.is_empty() || can_be_true(&[], missing);
        self.missing()
            .is_some_and(|missing| missing.iter().all(is_enough))
    }

    /// The same as `is_new` under an `#if`, when no header is missing for the same reason: `#ifdef HAVE_EPOLL` is often
    /// around an `#include` and around the code that needs it.
    fn is_new_when(&self, used: &Used, when: &Condition) -> bool {
        let mut reasons = HashSet::new();
        add_tested(when, &mut reasons);
        // `#ifdef HAVE_GETRANDOM`, or the name of a system that isn't this one.
        let name = self.names.project().name(used.name()).to_ascii_uppercase();
        let is_for_it = |word: &&str| {
            word.to_ascii_uppercase().contains(&name)
                || word.starts_with("__") && value(when) != Some(true)
        };
        if reasons.iter().any(is_for_it) {
            return false;
        }
        let is_same_reason = |missing: &&Condition| {
            let mut own = HashSet::new();
            add_tested(missing, &mut own);
            !own.is_disjoint(&reasons) && can_be_true(&[missing, when], &[])
        };
        value(when) != Some(false)
            && self.is_new(used)
            && !self.has_old_beside(&reasons)
            && self
                .missing()
                .is_some_and(|missing| !missing.iter().flatten().any(is_same_reason))
    }

    /// Whether the file already had some other names, in the code with the same reasons, that nothing declares.
    fn has_old_beside(&self, reasons: &HashSet<&str>) -> bool {
        let project = self.names.project();
        let unknown = self.unknown();
        let mut used = project.file(self.names.file).uses().iter();
        used.any(|one| {
            !one.is_local() && !one.is_test() && unknown.contains(&one.name()) && {
                let mut own = HashSet::new();
                add_tested(project.condition_at(self.names.file, one.start()), &mut own);
                !own.is_disjoint(reasons) && self.is_old(project.name(one.name()))
            }
        })
    }

    /// Whether the file already had this name when it was opened, without any declaration.
    pub(super) fn is_old(&self, name: &str) -> bool {
        let Names { text, before, .. } = self.names;
        let project = self.names.project();
        let path = project.file(self.names.file).path();
        let read = |before: &Before| Old::read(path, before.text, text, project.macros());
        let old = self.old.get_or_init(|| before.as_ref().map(read));
        let is_gone = || before.is_some_and(|before| (before.is_gone)(name));
        old.as_ref().is_some_and(|old| old.has(name)) && !is_gone()
    }

    /// Whether a name is a mistake even when a header is missing: it wasn't there before, and no other name of the
    /// file that isn't known looks like it, such as those of the library of this header.
    fn is_new(&self, used: &Used) -> bool {
        let names = self.names;
        let project = names.project();
        let name = project.name(used.name());
        let is_type = matches!(used.kind, UseKind::Struct | UseKind::Union | UseKind::Enum);
        if names.before.is_none() || is_type || self.is_old(name) {
            return false;
        }
        // `_wcsdup`: only a compiler or a library starts its names like this.
        if name.starts_with('_') {
            return false;
        }
        let mut others = self.unknown().iter().map(|&other| project.name(other));
        !others.any(|other| other != name && are_alike(name, other))
    }

    fn unknown(&self) -> &HashSet<NameId> {
        self.unknown.get_or_init(|| {
            let project = self.names.project();
            let system = self.names.known.code.system;
            let used = project.file(self.names.file).uses().iter();
            let used = used.filter(|one| !one.is_local() && is_name(one.kind));
            let all: HashSet<NameId> = used.map(Used::name).collect();
            let is_unknown = |one: &NameId| {
                let name = project.name(*one);
                project.declared_as(*one).is_empty()
                    && !system.is_some_and(|system| is_declared(system.project, name))
            };
            all.into_iter().filter(is_unknown).collect()
        })
    }

    /// Whether a macro can declare it, or something in the file that isn't understood.
    pub(super) fn can_be_declared(&self, used: &Used) -> bool {
        let Names {
            known, file, text, ..
        } = self.names;
        let project = self.names.project();
        let name = project.name(used.name());
        let mut same = project.file(*file).uses().iter();
        // `struct a` says what it is.
        let is_type = matches!(used.kind, UseKind::Struct | UseKind::Union | UseKind::Enum);
        let is_declared = |one: &Used| {
            let word = one.word();
            one.name() == used.name()
                && !one.is_in_macro()
                && !one.is_test()
                && text.get(word.clone()) == Some(name.as_bytes())
                && is_declaring(text, &word)
        };
        if !is_type && (same.any(is_declared) || is_declared_in_macro(text, name)) {
            return true;
        }
        let made = self.made.get_or_init(|| {
            let made = Made::read(known, *file, text);
            let names = self.unknown().iter().map(|name| project.name(*name));
            made.look_for(known, text, names);
            made
        });
        made.has(known, text, name)
    }
}

/// The words of the tests of a condition.
fn add_tested<'w>(when: &'w Condition, words: &mut HashSet<&'w str>) {
    match when {
        Condition::Always | Condition::Never => {}
        Condition::Defined(name) => {
            words.insert(name);
        }
        Condition::Test(text) => {
            let all = text.split(|one: char| !one.is_ascii_alphanumeric() && one != '_');
            words.extend(all.filter(|word| !word.is_empty() && *word != "defined"));
        }
        Condition::Not(inner) => add_tested(inner, words),
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter().for_each(|part| add_tested(part, words));
        }
    }
}

/// Whether something has this name. It can also be only the one of a parameter, such as `len`.
pub(super) fn is_declared(project: &Project, name: &str) -> bool {
    let Some(name) = project.find_name(name) else {
        return false;
    };
    // `#define uInt z_uInt`, before the declaration of `uInt`.
    let is_new_name = |file: &FileId| {
        let mut uses = project.file(*file).uses().iter();
        uses.any(|used| used.name() == name && used.is_whole_value())
    };
    !project.declared_as(name).is_empty() || project.used_in(name).iter().any(is_new_name)
}

pub fn is_name(kind: UseKind) -> bool {
    use UseKind::*;
    matches!(
        kind,
        Call | Value | Type | Struct | Union | Enum | ValueOrType
    )
}

/// No header declares them.
fn is_known_by_compiler(name: &str) -> bool {
    // `true` is a word of C23, and a name of `stdbool.h` before.
    const NAMES: [&str; 11] = [
        "defined", "asm", "typeof", "alignof", "alloca", "main", "nullptr", "linux", "bool",
        "true", "false",
    ];
    NAMES.contains(&name)
        || name.starts_with("_") && name[1..].starts_with(|one: char| one.is_ascii_uppercase())
}

/// Whether two paths differ by a typing mistake in the name of the file.
fn are_similar(one: &str, other: &str) -> bool {
    let split = |path: &'_ str| path.rfind('/').map_or(0, |at| at + 1);
    let (one_name, other_name) = (&one[split(one)..], &other[split(other)..]);
    if one[..split(one)] != other[..split(other)] {
        return false;
    }
    // `uart1.h` and `uart2.h` are two different files.
    let letters = |name: &str| name.replace(|one: char| one.is_ascii_digit(), "");
    if letters(one_name) == letters(other_name) {
        return false;
    }
    // Without the end, `.h`.
    let most = match one_name.len().saturating_sub(2) {
        0..=3 => return false,
        4..=8 => 1,
        _ => 2,
    };
    one_name.len().abs_diff(other_name.len()) <= most
        && distance(one_name.as_bytes(), other_name.as_bytes()) <= most
}

/// How many letters to add, to remove, to change, or to swap with the next one.
pub fn distance(one: &[u8], other: &[u8]) -> usize {
    let mut lines: Vec<Vec<usize>> = vec![(0..=other.len()).collect()];
    for row in 1..=one.len() {
        let mut line = vec![row; other.len() + 1];
        for column in 1..=other.len() {
            let is_same = one[row - 1] == other[column - 1];
            let changed = lines[row - 1][column - 1] + usize::from(!is_same);
            line[column] = changed
                .min(lines[row - 1][column] + 1)
                .min(line[column - 1] + 1);
            let is_swapped = row > 1
                && column > 1
                && one[row - 1] == other[column - 2]
                && one[row - 2] == other[column - 1];
            if is_swapped {
                line[column] = line[column].min(lines[row - 2][column - 2] + 1);
            }
        }
        lines.push(line);
    }
    lines[one.len()][other.len()]
}

/// The number of arguments between the first parentheses. `None` when something isn't clear.
pub(super) fn count_arguments(source: &Source, tokens: &[Token]) -> Option<usize> {
    let mut depth = 0;
    let mut commas = 0;
    let mut is_empty = true;
    for (at, token) in tokens.iter().enumerate() {
        let text = source.text(token);
        match &*text {
            b"(" | b"[" | b"{" => depth += 1,
            b")" | b"]" | b"}" => depth -= 1,
            b"," if depth == 1 => commas += 1,
            // An `#if` inside, or a call that isn't finished.
            b"#" | b";" if depth == 1 => return None,
            _ => {}
        }
        if at == 0 && *text != *b"(" {
            return None;
        }
        if depth == 0 {
            return Some(if is_empty { 0 } else { commas + 1 });
        }
        is_empty &= at == 0;
    }
    None
}

/// From `name(int a, int b)`.
fn count_parameters(code: &[u8]) -> Option<Count> {
    let source = Source::new(code);
    let tokens: Vec<Token> = source
        .tokens()
        .into_iter()
        .filter(|token| token.kind.is_significant())
        .collect();
    let count = count_arguments(&source, tokens.get(1..)?)?;
    let inside: Vec<_> = tokens[2..].iter().map(|token| source.text(token)).collect();
    match &inside.first()?[..] {
        // `int f()` says nothing, and neither does a macro.
        b")" => return None,
        b"void" if **inside.get(1)? == *b")" => {
            return Some(Count {
                least: 0,
                most: Some(0),
            });
        }
        _ => {}
    }
    // `int f(a, b) int a; { }`, or parameters that a macro gives.
    let mut depth = 1;
    let mut words = 0;
    for (token, text) in tokens[2..].iter().zip(&inside) {
        match &text[..] {
            b"(" => depth += 1,
            b")" => depth -= 1,
            _ => {}
        }
        if depth == 0 || depth == 1 && **text == *b"," {
            if words < 1 {
                return None;
            }
            words = 0;
            if depth == 0 {
                break;
            }
        } else if token.kind == TokenKind::Word || **text == *b"..." {
            words += 1;
        }
    }
    let is_open = inside
        .windows(2)
        .any(|two| *two[0] == *b"..." && *two[1] == *b")");
    Some(if is_open {
        Count {
            least: count - 1,
            most: None,
        }
    } else {
        Count {
            least: count,
            most: Some(count),
        }
    })
}
