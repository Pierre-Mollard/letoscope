//! What a file has to include, to have the names that a function uses.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use c_linker::system::value;
use c_linker::{FileId, Kind, NameId, Place, View};
use c_parser::{Condition, Source, TokenKind, UseKind, is_header};

use super::Mover;
use crate::include::{AddedInclude, Includer};
use crate::{Code, fields_of_file};

/// The headers that a file sees each time that it is compiled, of the project and of the system.
pub(super) struct SureOf {
    own: HashSet<FileId>,
    system: HashSet<FileId>,
}

/// By file.
pub(super) type Sure = RefCell<HashMap<FileId, Rc<SureOf>>>;

/// Whether a name is in some code, outside of the comments.
fn has_name(code: &[u8], name: &[u8]) -> bool {
    let mut places = c_linker::words::words(code, name);
    places.next().is_some() && {
        let source = Source::new(code);
        let tokens = source.tokens();
        let mut names = tokens.iter().filter(|token| token.kind == TokenKind::Word);
        names.any(|token| *source.text(token) == *name)
    }
}

/// The macros that a condition tests with `defined`.
fn tested_in(when: &Condition, names: &mut Vec<String>) {
    match when {
        Condition::Defined(name) => names.push(name.clone()),
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter().for_each(|part| tested_in(part, names))
        }
        Condition::Not(_) | Condition::Always | Condition::Never | Condition::Test(_) => {}
    }
}

impl<'p> Mover<'_, 'p> {
    /// What the function uses, and that its new file has to see.
    pub(super) fn look_for_names(&mut self, range: Range<usize>) {
        self.look_in(self.old.file, range, &mut HashSet::new());
    }

    /// The names of a part of a file that the old one sees: the function, then the macros that it uses.
    pub(super) fn look_in(
        &mut self,
        file: FileId,
        range: Range<usize>,
        seen: &mut HashSet<(NameId, bool)>,
    ) {
        let project = self.project;
        let is_macro = file != self.old.file;
        let view = View::new(project, file);
        // A macro is read where it is used.
        let old = View::new(project, self.old.file);
        for used in view.file().uses() {
            let is_there = range.contains(&used.start())
                && !used.is_local()
                && used.kind != UseKind::FieldCall;
            let is_tag = matches!(used.kind, UseKind::Struct | UseKind::Union | UseKind::Enum);
            if !is_there || used.name() == self.one.name() || !seen.insert((used.name(), is_tag)) {
                continue;
            }
            let name = project.name(used.name());
            let links = match is_macro {
                true => Rc::new(old.links_to(used.name(), used.kind)),
                false => match view.links(used) {
                    Some(links) => links,
                    None => continue,
                },
            };
            let defined = links.list.iter().map(|link| link.place);
            let places: Vec<Place> = defined.chain(links.declared.iter().copied()).collect();
            // In a macro, a name can also be one of its own, or one that the build gives.
            let is_known = |place: &Place| project.sees(self.old.file, place.file);
            if is_macro && !places.is_empty() && !places.iter().any(is_known) {
                continue;
            }
            if places.is_empty() {
                self.need_from_system(self.new.file, name, used.kind);
                continue;
            }
            self.need(self.new.file, name, used.kind, &places);
            self.look_for_another(name, &places);
            for place in &places {
                let one = project.declared(*place);
                let is_there =
                    place.file == self.old.file || self.always_sees(self.old.file, place.file);
                if one.kind == Kind::Macro
                    && is_there
                    && value(&project.condition(*place)) != Some(false)
                {
                    self.look_in(place.file, one.range(), seen);
                }
            }
        }
    }

    /// Whether the function reads what is behind the pointer that is declared here: `*one`, or `one[1]`.
    fn is_behind(&self, declared: &[u8]) -> bool {
        let source = Source::new(&self.old.text[self.lines.clone()]);
        let tokens = source.tokens();
        let words = tokens.iter().filter(|token| token.kind.is_significant());
        let words: Vec<_> = words
            .map(|token| (token.kind, source.text(token)))
            .collect();
        let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
        let start = declared.iter().take_while(|byte| !is_letter(byte)).count();
        let name = declared[start..]
            .split(|byte| !is_letter(byte))
            .next()
            .unwrap_or_default();
        let is = |at: usize, text: &[u8]| words.get(at).is_some_and(|(_, word)| **word == *text);
        (2..words.len()).any(|at| {
            // `a * one` is a product, and `entry *one` its declaration.
            let is_value =
                words[at - 2].0 == TokenKind::Word && !is(at - 2, b"return") || is(at - 2, b")");
            is(at, name) && (is(at - 1, b"*") && !is_value || is(at + 1, b"["))
        })
    }

    /// The types whose size the function needs, `sizeof(entry)` and not `entry *`: only its file can have their content.
    pub(super) fn look_for_contents(&mut self) {
        let project = self.project;
        let view = View::new(project, self.old.file);
        let uses = view.file().uses().iter();
        let uses = uses.filter(|used| {
            let is_type = matches!(used.kind, UseKind::Type | UseKind::ValueOrType);
            is_type && !used.is_local() && self.lines.contains(&used.start())
        });
        let mut found = Vec::new();
        for used in uses {
            let name = project.name(used.name());
            let after = &self.old.text[(used.start() + name.len()).min(self.old.text.len())..];
            let after = after.trim_ascii_start();
            let is_pointer = after.starts_with(b"*") || after.starts_with(b"const");
            // `entry *one`, then `sizeof(*one)`
            if is_pointer && !self.is_behind(after.trim_ascii_start()) {
                continue;
            }
            let links = view.links(used).into_iter();
            let places: Vec<Place> = links
                .flat_map(|links| links.list.iter().map(|link| link.place).collect::<Vec<_>>())
                .collect();
            for place in places
                .into_iter()
                .filter(|place| place.file != self.old.file)
            {
                let range = project.declared(place).range();
                let tags = project.file(place.file).uses().iter();
                let tags = tags.filter(|tag| {
                    range.contains(&tag.start())
                        && matches!(tag.kind, UseKind::Struct | UseKind::Union)
                });
                for tag in tags {
                    let all = project.declared_as(tag.name()).iter().filter(|place| {
                        let one = project.declared(**place);
                        one.is_defined() && matches!(one.kind, Kind::Struct | Kind::Union)
                    });
                    let is_old = |place: &&Place| place.file == self.old.file;
                    let is_seen = |place: &Place| self.sees(self.new.file, place.file);
                    if all.clone().filter(is_old).count() > 0 && !all.clone().any(is_seen) {
                        found.push(name.to_owned());
                    }
                }
            }
        }
        self.only_here.extend(found);
    }

    /// A name that a file has to see, from where it can be.
    pub(super) fn need(&mut self, file: FileId, name: &str, kind: UseKind, places: &[Place]) {
        let project = self.project;
        let is_shared = |place: &Place| {
            let one = project.declared(*place);
            matches!(one.kind, Kind::Function | Kind::Variable) && !one.is_static()
        };
        let is_from_build = |place: &Place| project.declared(*place).is_from_build();
        // Where it can be seen from: not the `.c` file that defines it.
        let in_header = |place: &&Place| is_header(project.file(place.file).path());
        let mut headers: Vec<Place> = places.iter().filter(in_header).copied().collect();
        if places.iter().any(is_shared) && headers.is_empty() {
            let id = project.declared(places[0]).name();
            let all = project.declared_as(id).iter();
            headers = all
                .filter(in_header)
                .filter(|place| is_shared(place))
                .copied()
                .collect();
        }
        // `#define ALL_OF_IT` before the `#include`: each place needs a macro that only the old file has.
        let own = |place: &Place| {
            let mut names = Vec::new();
            tested_in(&project.condition(*place), &mut names);
            names.into_iter().find(|name| {
                let places = project
                    .find_name(name)
                    .map_or(&[][..], |id| project.declared_as(id));
                let has = |file: FileId| {
                    let mut own = places.iter().filter(|place| place.file == file);
                    own.any(|place| project.declared(*place).kind == Kind::Macro)
                };
                has(self.old.file) && !has(file)
            })
        };
        let own: Option<Vec<String>> = headers.iter().map(own).collect();
        if let Some(own) = own.filter(|own| !own.is_empty() && file != self.old.file) {
            self.only_here.extend(own);
            return;
        }
        let is_there = |place: &Place| self.sees(file, place.file);
        if headers.iter().any(is_there)
            || places.iter().any(is_there)
            || places.iter().all(is_from_build)
        {
            return;
        }
        // `close` can be a macro of the project for Windows, and here the one of the system.
        let is_own = |place: &Place| {
            let is_for_here = value(&project.condition(*place)) != Some(false);
            is_for_here && project.sees(self.like, place.file)
        };
        let is_of_system = || {
            self.known.code.system.and_then(|system| {
                Some(
                    !system
                        .project
                        .declared_as(system.project.find_name(name)?)
                        .is_empty(),
                )
            })
        };
        if !headers.iter().chain(places).any(is_own) && is_of_system() == Some(true) {
            return self.need_from_system(file, name, kind);
        }
        if headers.is_empty() {
            // A `.c` file can also be a part of the old one: `#include "ae_epoll.c"`.
            match places
                .iter()
                .any(|place| project.sees(self.like, place.file))
            {
                true => _ = self.only_here.insert(name.to_owned()),
                false => self.miss(file, name),
            }
            return;
        }
        if !headers.iter().any(|&place| self.include(file, place)) {
            self.miss(file, name);
        }
    }

    /// What a file always sees.
    pub(super) fn sure_of(&self, file: FileId) -> Rc<SureOf> {
        if let Some(found) = self.sure.borrow().get(&file) {
            return found.clone();
        }
        let system = self.known.code.system.map(|system| system.linked());
        let found = Rc::new(SureOf {
            own: self.project.surely_seen_from(file),
            system: system.map_or_else(HashSet::new, |system| {
                system.surely_seen_from(self.project, file)
            }),
        });
        self.sure.borrow_mut().entry(file).or_insert(found).clone()
    }

    pub(super) fn always_sees(&self, file: FileId, header: FileId) -> bool {
        file == header || self.sure_of(file).own.contains(&header)
    }

    pub(super) fn miss(&mut self, file: FileId, name: &str) {
        let path = self.project.file(file).path();
        self.left
            .push(format!("{path} has to include something for `{name}`"));
    }

    /// Whether a file sees a header, with the includes that are added. When the old file always sees it, this one has to do it too.
    pub(super) fn sees(&self, file: FileId, header: FileId) -> bool {
        let is_always = file != self.like && self.always_sees(self.like, header);
        let has = |file: FileId| match is_always {
            true => self.always_sees(file, header),
            false => self.project.sees(file, header),
        };
        let mut added = self
            .includes
            .get(&file)
            .into_iter()
            .flatten()
            .flat_map(|(_, files)| files);
        has(file) || added.any(|&one| one == header || has(one))
    }

    /// Adds the header of a declaration to a file.
    pub(super) fn include(&mut self, file: FileId, place: Place) -> bool {
        let Some(text) = self.text_of(file) else {
            return false;
        };
        let end = if file == self.old.file {
            self.lines.start
        } else {
            text.len()
        };
        let includer = Includer::new(self.known, file, &text, end);
        let best = includer.for_project(place).map(|found| {
            let leads_to = includer.leads_to(file, &found.path, found.text.contains('"'));
            (found, leads_to)
        });
        let found = best.or_else(|| {
            // What the old file does.
            self.as_old(&includer, file, |path, is_local| {
                let leads_to = includer.leads_to(file, path, is_local);
                let gives = |one: &FileId| {
                    self.project.sees(*one, place.file) && !self.project.sees(*one, file)
                };
                let count = leads_to
                    .iter()
                    .map(|&one| self.project.headers_of(one).count())
                    .sum();
                (!leads_to.is_empty() && leads_to.iter().all(gives)).then_some((count, leads_to))
            })
        });
        let Some((found, leads_to)) = found else {
            return false;
        };
        // A header that needs this one can't be in it.
        let is_header = is_header(self.project.file(file).path());
        let needs_file = |header: &FileId| {
            let Some(user) = self.user_of(*header) else {
                return false;
            };
            let missing = self.missing_names(file, *header, user);
            let mut places = missing.iter().flat_map(|(_, _, places)| places);
            places.any(|place| self.project.sees(place.file, file))
        };
        if is_header && leads_to.iter().any(needs_file) {
            return false;
        }
        self.add(file, found, leads_to);
        true
    }

    pub(super) fn include_file(&mut self, file: FileId, header: FileId) {
        const TRIED: usize = 20;
        let places: Vec<Place> = self.project.places(header).take(TRIED).collect();
        // As the new file does it, or as the others.
        let like = std::mem::replace(&mut self.like, self.new.file);
        if !places.iter().any(|&place| self.include(file, place)) {
            let path = |file: FileId| self.project.file(file).path();
            self.left
                .push(format!("{} has to include {}", path(file), path(header)));
        }
        self.like = like;
    }

    pub(super) fn add(&mut self, file: FileId, found: AddedInclude, leads_to: Vec<FileId>) {
        if found.is_out_of_reach {
            let path = self.project.file(file).path();
            self.left.push(format!(
                "the build files don't give {} to {path} yet",
                found.path
            ));
        }
        // A header can need another one before it, without saying it.
        for &header in &leads_to {
            self.prepare(file, header);
        }
        let all = self.includes.entry(file).or_default();
        if !all.iter().any(|(one, _)| one.path == found.path) {
            all.push((found, leads_to));
        }
    }

    /// The names that a header, and those that it brings, use outside of their macros without seeing them: something else has to be
    /// included before it. `user` is a file that includes this header.
    fn missing_names(
        &self,
        file: FileId,
        header: FileId,
        user: FileId,
    ) -> Vec<(NameId, UseKind, Vec<Place>)> {
        /// With more, a header is one of a large project, that is made to be included alone.
        const MOST: usize = 200;
        let project = self.project;
        let view = View::new(project, user);
        let system = self.known.code.system;
        let of_system = system.map(|system| self.known.seen_of_system(&system.linked(), header));
        let brought = project.headers_of(header).chain([header]);
        let brought: Vec<FileId> = brought.filter(|&one| !project.sees(file, one)).collect();
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        for one in brought.into_iter().take(MOST) {
            for used in project.file(one).uses() {
                let is_out = used.is_local() || used.is_in_macro() || used.is_test();
                let is_tag = matches!(
                    used.kind,
                    UseKind::FieldCall | UseKind::Struct | UseKind::Union | UseKind::Enum
                );
                if is_out || is_tag || !seen.insert(used.name()) {
                    continue;
                }
                // `uint64_t`, that a project can also have for old compilers.
                let known = system.and_then(|system| {
                    let id = system.project.find_name(project.name(used.name()))?;
                    Some(system.project.declared_as(id)).filter(|places| !places.is_empty())
                });
                if let Some(known) = known {
                    let is_there = |place: &Place| {
                        of_system
                            .as_ref()
                            .is_some_and(|seen| seen.contains(&place.file))
                    };
                    // The types only: a function can be a macro that isn't used here.
                    if used.kind == UseKind::Type && !known.iter().any(is_there) {
                        found.push((used.name(), used.kind, Vec::new()));
                    }
                    continue;
                }
                let links = view.links_to(used.name(), used.kind);
                let places: Vec<Place> = links
                    .list
                    .iter()
                    .map(|link| link.place)
                    .chain(links.declared)
                    .collect();
                let is_there = |place: &Place| project.sees(header, place.file);
                if !places.is_empty() && !places.iter().any(is_there) {
                    found.push((used.name(), used.kind, places));
                }
            }
        }
        found
    }

    /// A file that includes a header, to know what this one needs.
    fn user_of(&self, header: FileId) -> Option<FileId> {
        let project = self.project;
        let is_source = |other: &FileId| !is_header(project.file(*other).path());
        let mut users = [self.old.file, self.new.file]
            .into_iter()
            .chain(project.files().filter(is_source));
        users.find(|&user| project.sees(user, header))
    }

    fn prepare(&mut self, file: FileId, header: FileId) {
        if !self.prepared.insert((file, header)) || self.project.is_first_somewhere(header) {
            return;
        }
        let Some(user) = self.user_of(header) else {
            return;
        };
        // Nothing is wrong when it can't be found: the other files do the same.
        let (left, only_here) = (self.left.len(), self.only_here.clone());
        let like = std::mem::replace(&mut self.like, user);
        for (name, kind, places) in self.missing_names(file, header, user) {
            let name = self.project.name(name);
            match places.is_empty() {
                true => self.need_from_system(file, name, kind),
                false => self.need(file, name, kind, &places),
            }
        }
        self.like = like;
        self.left.truncate(left);
        self.only_here = only_here;
    }

    /// A `static` function of the file can have the same name as one of the headers that it didn't have.
    pub(super) fn look_for_statics(&mut self, file: FileId) {
        let project = self.project;
        let added: Vec<FileId> = self
            .includes
            .get(&file)
            .into_iter()
            .flatten()
            .flat_map(|(_, files)| files.clone())
            .collect();
        for place in project.places(file) {
            let one = project.declared(place);
            if one.kind != Kind::Function || !one.is_static() {
                continue;
            }
            let others = project.declared_as(one.name()).iter().filter(|other| {
                let is_new = added.iter().any(|&header| project.sees(header, other.file))
                    && !project.sees(file, other.file);
                is_new && !project.declared(**other).is_static()
            });
            if let Some(other) = others.last() {
                let path = |file: FileId| project.file(file).path();
                let line = format!(
                    "{} has its own `{}`, and {} another one",
                    path(file),
                    project.name(one.name()),
                    path(other.file)
                );
                if !self.left.contains(&line) {
                    self.left.push(line);
                }
            }
        }
    }

    /// Without those that another one brings.
    pub(super) fn needed_ones(
        &self,
        includes: Vec<(AddedInclude, Vec<FileId>)>,
    ) -> Vec<AddedInclude> {
        let is_brought = |number: usize| {
            let own = &includes[number].1;
            includes.iter().enumerate().any(|(other, (_, files))| {
                let brings = |one: &FileId| files.iter().any(|&file| self.project.sees(file, *one));
                let is_other = own.iter().all(|one| !files.contains(one));
                other != number && is_other && !own.is_empty() && own.iter().all(brings)
            })
        };
        let kept = (0..includes.len()).filter(|&number| !is_brought(number));
        let mut kept: Vec<AddedInclude> = kept.map(|number| includes[number].0.clone()).collect();
        // The first ones of a file have an empty line around them, and only one is needed for all of them.
        for number in 1..kept.len() {
            let (first, next) = kept.split_at_mut(number);
            let (first, next) = (&mut first[number - 1].text, &mut next[0].text);
            if first.ends_with("\n\n") {
                first.pop();
            }
            if let Some(line) = next.strip_prefix('\n') {
                *next = line.to_owned();
            }
        }
        kept
    }

    pub(super) fn need_from_system(&mut self, file: FileId, name: &str, kind: UseKind) {
        let Some(system) = self.known.code.system else {
            return;
        };
        let project = system.project;
        // `struct flock` isn't `flock`.
        let is_tag = |kind: Kind| matches!(kind, Kind::Struct | Kind::Union | Kind::Enum);
        let wants_tag = matches!(kind, UseKind::Struct | UseKind::Union | UseKind::Enum);
        let own = project
            .find_name(name)
            .map_or(&[][..], |id| project.declared_as(id));
        let own: Vec<Place> = own
            .iter()
            .copied()
            .filter(|&place| is_tag(project.declared(place).kind) == wants_tag)
            .collect();
        let mut headers: Vec<FileId> = own.iter().map(|place| place.file).collect();
        let linked = system.linked();
        let old = self.sure_of(self.like);
        let was_seen = |header: &FileId| old.system.contains(header);
        let is_sure = headers.iter().any(was_seen);
        let maybe = self.known.seen_of_system(&linked, self.like);
        if !is_sure && !headers.iter().any(|header| maybe.contains(header)) {
            // The compiler has its own names. The others can come from a macro, such as `cos` or `isdigit`.
            if name.starts_with("__") {
                return;
            }
            let read = |file: &FileId| (self.known.code.read)(project.file(*file).path());
            let has_word =
                |file: &FileId| read(file).is_some_and(|text| has_name(&text, name.as_bytes()));
            headers = maybe.iter().copied().filter(has_word).collect();
        }
        let is_there = |header: &FileId| match is_sure {
            true => self.sure_of(file).system.contains(header),
            false => self.known.seen_of_system(&linked, file).contains(header),
        };
        // From one of the headers of the project that are added.
        let added = self
            .includes
            .get(&file)
            .into_iter()
            .flatten()
            .flat_map(|(_, files)| files);
        let is_brought = added.clone().any(|&one| {
            headers
                .iter()
                .any(|header| self.sure_of(one).system.contains(header))
        });
        if headers.is_empty() || is_brought || headers.iter().any(is_there) {
            return;
        }
        let Some(text) = self.text_of(file) else {
            return;
        };
        let includer = Includer::new(self.known, file, &text, text.len());
        let added = includer.for_standard(name);
        let added = added.or_else(|| {
            own.iter()
                .find_map(|&place| includer.for_system(&system, place))
        });
        let added = added.or_else(|| {
            self.as_old(&includer, file, |path, _| {
                let header = project.find_file(system.header(path)?)?;
                let count = project.headers_of(header).count();
                let gives = headers.iter().any(|&one| project.sees(header, one));
                gives.then_some((count, Vec::new()))
            })
            .map(|(added, _)| added)
        });
        match added {
            Some(added) => self.add(file, added, Vec::new()),
            None => self.miss(file, name),
        }
    }

    /// The smallest of the headers that the old file includes and that `gives` accepts: its size, and what it is for the project.
    pub(super) fn as_old(
        &self,
        includer: &Includer,
        file: FileId,
        gives: impl Fn(&str, bool) -> Option<(usize, Vec<FileId>)>,
    ) -> Option<(AddedInclude, Vec<FileId>)> {
        if file == self.like {
            return None;
        }
        let includes = self.project.file(self.like).includes().iter();
        let found = includes.filter_map(|one| Some((gives(&one.path, one.is_local)?, one)));
        let ((_, leads_to), one) = found.min_by_key(|((count, _), _)| *count)?;
        Some((includer.for_path(&one.path, one.is_local)?, leads_to))
    }

    /// The structures whose fields it uses, without always saying their names.
    pub(super) fn look_for_fields(&mut self, code: &Code) {
        let project = self.project;
        let fields = fields_of_file(code, self.old.path, self.old.text).unwrap_or_default();
        let mut wanted: BTreeMap<FileId, Place> = BTreeMap::new();
        let lines = self.lines.clone();
        let own = fields.into_iter();
        for (word, found) in own.filter(|(word, _)| lines.contains(&word.start)) {
            let mut files = found
                .places
                .iter()
                .filter_map(|place| Some((project.find_file(&place.path)?, place.word.start)));
            // One of them is enough, and a field of the function itself is there.
            let Some((file, at)) = files.next() else {
                continue;
            };
            let is_inside = file == self.old.file && self.lines.contains(&at);
            if is_inside || file == self.new.file || self.sees(self.new.file, file) {
                continue;
            }
            let around = project.places(file).filter(|&place| {
                let one = project.declared(place);
                matches!(one.kind, Kind::Struct | Kind::Union | Kind::Typedef)
                    && one.range().contains(&at)
            });
            let name = String::from_utf8_lossy(&self.old.text[word]).into_owned();
            match around.max_by_key(|&place| project.declared(place).range().len()) {
                Some(place) => _ = wanted.entry(file).or_insert(place),
                None => self.miss(self.new.file, &name),
            }
        }
        for place in wanted.into_values() {
            let name = project.name_of(place).to_owned();
            self.need(self.new.file, &name, UseKind::Struct, &[place]);
        }
    }

    pub(super) fn text_of(&self, file: FileId) -> Option<Arc<[u8]>> {
        (self.known.code.read)(self.project.file(file).path())
    }
}
