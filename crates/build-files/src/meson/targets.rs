//! The programs and the libraries, and how their files are compiled.

use std::rc::Rc;

use super::evaluator::{Evaluator, inside};
use super::syntax::Arguments;
use super::value::{Cases, Link, Object, Parts, Source, Value};
use crate::conditions::{Conditions, When};
use crate::hash::{HashMap, HashSet};
use crate::make::{Compile, Product, add_option, is_source};
use crate::text::{Word, describe, has_unknown};
use crate::{Place, ProductKind};

#[derive(Debug)]
pub(super) struct Target {
    pub name: Rc<str>,
    /// The folder of its `meson.build`.
    pub folder: Rc<str>,
    /// The first of its files.
    pub path: Rc<str>,
    pub place: Place,
    /// With their paths, from the folder of the project.
    kinds: Vec<(When, ProductKind, Rc<str>)>,
    /// All that goes in it.
    parts: Parts,
}

/// The options that are followed by their value, in the same text or in the next one.
const WITH_VALUE: [&str; 8] = [
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "-imacros",
    "-I",
    "-D",
    "-U",
];

/// The languages of the files, and the argument with their options.
fn language_of(path: &str) -> (&'static str, &'static str) {
    match path.rsplit_once('.').map_or("", |(_, end)| end) {
        "cc" | "cpp" | "cxx" | "C" => ("cpp", "cpp_args"),
        "m" => ("objc", "objc_args"),
        "mm" => ("objcpp", "objcpp_args"),
        _ => ("c", "c_args"),
    }
}

impl Parts {
    /// The same, with the libraries that it asks for.
    pub fn add_all(&mut self, conditions: &mut Conditions, other: &Self, now: When) {
        if now == When::NEVER {
            return;
        }
        self.add(conditions, other, now);
        for (when, library) in &other.libraries {
            let when = conditions.and(*when, now);
            if when != When::NEVER {
                self.libraries.push((when, library.clone()));
            }
        }
    }
}

impl Evaluator<'_, '_> {
    /// What a target and `declare_dependency()` both have: the libraries, the folders and the objects.
    pub fn add_parts(&mut self, arguments: &Arguments, parts: &mut Parts, now: When) {
        let folders = self
            .named(arguments, "include_directories", now)
            .unwrap_or_default();
        for (when, value) in self.flat(folders) {
            match value {
                Value::Object(Object::Folders(paths, is_system)) => {
                    let paths = paths.iter().map(|path| (when, path.clone(), is_system));
                    parts.folders.extend(paths);
                }
                value @ Value::Text(_) => {
                    let paths = self.folders_of(value, when);
                    let paths = paths.into_iter().map(|(when, path)| (when, path, false));
                    parts.folders.extend(paths);
                }
                _ => {}
            }
        }
        for name in ["link_with", "link_whole"] {
            let links = self.named(arguments, name, now).unwrap_or_default();
            for (when, value) in self.flat(links) {
                match value {
                    Value::Object(Object::Target(number)) => {
                        parts.links.push((when, Link::Target(number)));
                    }
                    Value::Object(Object::Made(paths)) => {
                        let links = paths.iter().map(|path| (when, Link::Other(path.clone())));
                        parts.links.extend(links);
                    }
                    _ => {}
                }
            }
        }
        let objects = self.named(arguments, "objects", now).unwrap_or_default();
        for (when, value) in self.flat(objects) {
            if let Value::Object(Object::Objects(number, files)) = value {
                parts.objects.push((when, number, files));
            }
        }
        let libraries = self
            .named(arguments, "dependencies", now)
            .unwrap_or_default();
        for (when, value) in self.flat(libraries) {
            if let Value::Object(Object::Library(library)) = value {
                let when = self.conditions.and(when, library.found);
                if when != When::NEVER {
                    parts.add(self.conditions, &library.parts, when);
                }
            }
        }
    }

    pub fn add_target(&mut self, function: &str, arguments: &Arguments, now: When) -> Cases {
        let mut found = Vec::new();
        for (when, name) in self.first_text(arguments, now) {
            let number = self.add_one(function, arguments, &name, when);
            found.push((when, Value::Object(Object::Target(number))));
        }
        self.together(found, "a target")
    }

    /// The kinds of what a function makes, with their conditions.
    fn kinds(
        &mut self,
        function: &str,
        arguments: &Arguments,
        now: When,
    ) -> Vec<(When, ProductKind)> {
        match function {
            "executable" => vec![(now, ProductKind::Program)],
            "static_library" => vec![(now, ProductKind::StaticLibrary)],
            "shared_library" | "shared_module" => vec![(now, ProductKind::SharedLibrary)],
            "both_libraries" => vec![
                (now, ProductKind::SharedLibrary),
                (now, ProductKind::StaticLibrary),
            ],
            "library" => {
                let option = self.unknown_option("default_library");
                let value = |text: &str| Value::Text(text.into());
                let is_static = self.are_same(&option, &value("static"));
                let is_both = self.are_same(&option, &value("both"));
                let is_static_too = self.conditions.or(is_static, is_both);
                vec![
                    (
                        self.conditions.without(now, is_static),
                        ProductKind::SharedLibrary,
                    ),
                    (
                        self.conditions.and(now, is_static_too),
                        ProductKind::StaticLibrary,
                    ),
                ]
            }
            _ => {
                let mut found = Vec::new();
                for (when, kind) in self.named_texts(arguments, "target_type", now) {
                    let kind = kind.to_string();
                    if kind != "build_target" {
                        found.extend(self.kinds(&kind, arguments, when));
                    }
                }
                found
            }
        }
    }

    fn add_one(
        &mut self,
        function: &str,
        arguments: &Arguments,
        name: &Rc<str>,
        now: When,
    ) -> usize {
        let folder = self.folder.clone();
        let mut parts = Parts::default();
        let mut sources = Vec::new();
        for node in arguments.values.get(1..).unwrap_or_default() {
            sources.extend(self.sources_of(node, now));
        }
        let named = self.named(arguments, "sources", now).unwrap_or_default();
        for (when, value) in self.flat(named) {
            sources.extend(self.source(value, when));
        }
        self.add_parts(arguments, &mut parts, now);
        sources.append(&mut parts.sources);
        parts.sources = self.without_doubles(sources);
        let texts = |all: &mut Self, name: &str, usual: &str| -> Rc<str> {
            let texts = all.named(arguments, name, now).unwrap_or_default().0;
            let text = texts.iter().find_map(|(_, value)| match value {
                Value::Text(text) => Some(text.clone()),
                _ => None,
            });
            text.unwrap_or_else(|| usual.into())
        };
        let build = self.build_folder(&folder);
        let mut kinds: Vec<(When, ProductKind, Rc<str>)> = Vec::new();
        for (when, kind) in self.kinds(function, arguments, now) {
            let (before, after) = match kind {
                ProductKind::StaticLibrary => ("lib", "a"),
                ProductKind::Program => ("", ""),
                _ => ("lib", "so"),
            };
            let before = texts(self, "name_prefix", before);
            let after = texts(self, "name_suffix", after);
            let dot = if after.is_empty() { "" } else { "." };
            let shown = describe(self.conditions, name);
            let path = inside(&build, &format!("{before}{shown}{dot}{after}"));
            if when != When::NEVER {
                kinds.push((when, kind, path.into()));
            }
        }
        let is_own_folder = match self.named(arguments, "implicit_include_directories", now) {
            Some(value) => self.truth(&value),
            None => When::ALWAYS,
        };
        self.compile(arguments, &folder, &parts, is_own_folder, now);
        let path = kinds
            .first()
            .map_or_else(|| "".into(), |(_, _, path)| path.clone());
        self.targets.push(Target {
            name: name.clone(),
            folder,
            path,
            place: self.place.clone(),
            kinds,
            parts,
        });
        self.targets.len() - 1
    }

    /// Each file only once, with all its conditions.
    fn without_doubles(&mut self, sources: Vec<(When, Source)>) -> Vec<(When, Source)> {
        let mut found: Vec<(When, Source)> = Vec::with_capacity(sources.len());
        let mut places: HashMap<Rc<str>, usize> = HashMap::default();
        for (when, source) in sources {
            if when == When::NEVER {
                continue;
            }
            let (Source::File(path) | Source::Made(path)) = &source;
            match places.get(path) {
                Some(&at) => found[at].0 = self.conditions.or(found[at].0, when),
                None => {
                    places.insert(path.clone(), found.len());
                    found.push((when, source));
                }
            }
        }
        found
    }

    /// Adds how each file of a target is compiled.
    fn compile(
        &mut self,
        arguments: &Arguments,
        folder: &Rc<str>,
        parts: &Parts,
        is_own_folder: When,
        now: When,
    ) {
        let mut usual: HashMap<&'static str, Compile> = HashMap::default();
        for (when, source) in &parts.sources {
            let Source::File(path) = source else { continue };
            if !is_source(path) {
                continue;
            }
            let (language, argument) = language_of(path);
            if !usual.contains_key(language) {
                let mut one = Compile::new(self.place.clone());
                self.add_folder(&mut one, folder, false, is_own_folder);
                for (when, folder, is_system) in &parts.folders {
                    self.add_folder(&mut one, folder, *is_system, *when);
                }
                let project = self.scope.arguments.iter();
                let project = project.filter(|(_, other, _)| **other == *language);
                let mut options: Vec<_> = project
                    .map(|(when, _, text)| (*when, text.clone()))
                    .collect();
                options.extend(parts.options.iter().cloned());
                options.extend(self.named_texts(arguments, argument, now));
                self.add_options(&mut one, &options);
                one.merge(self.conditions, |folder| self.files.rivals(folder));
                usual.insert(language, one);
            }
            let mut one = usual[language].clone();
            one.when = self.conditions.and(*when, now);
            if one.when == When::NEVER {
                continue;
            }
            one.files = vec![Word::new(When::ALWAYS, path.clone())];
            self.compiled.push(one);
        }
    }

    /// The folder where the files are built comes before the one of the sources.
    fn add_folder(&mut self, found: &mut Compile, folder: &str, is_system: bool, when: When) {
        let option = if is_system { "-isystem" } else { "-I" };
        if when == When::NEVER {
            return;
        }
        if folder.starts_with('/') || has_unknown(folder) {
            return add_option(self.conditions, found, option, folder, when, || None);
        }
        let build = self.build_folder(folder);
        for path in [build, folder.to_owned()] {
            let text = if path.is_empty() { "." } else { &path };
            add_option(self.conditions, found, option, text, when, || {
                Some(path.clone())
            });
        }
    }

    fn add_options(&mut self, found: &mut Compile, options: &[(When, Rc<str>)]) {
        // The compiler runs in the folder where everything is built.
        let folder = self.build_folder(&self.top.clone());
        let mut open: Option<&str> = None;
        for (when, text) in options {
            let (option, value) = match open.take() {
                Some(option) => (option, &**text),
                None => {
                    let option = WITH_VALUE.iter().find(|option| text.starts_with(**option));
                    let Some(option) = option else { continue };
                    let value = &text[option.len()..];
                    if value.is_empty() {
                        open = Some(option);
                        continue;
                    }
                    (*option, value)
                }
            };
            if *when == When::NEVER {
                continue;
            }
            let path = || {
                let path = self.path_from(&folder, value)?;
                if !option.starts_with("-i") || option == "-isystem" || self.files.has(&path) {
                    return Some(path);
                }
                // `-include config.h`: searched as the other headers.
                let folders = found.folders.iter().filter_map(|one| one.path.as_deref());
                let paths = folders.map(|folder| inside(folder, value));
                let mut paths = paths.filter(|path| self.files.has(path));
                paths.next()
            };
            let path = path();
            add_option(self.conditions, found, option, value, *when, || path);
        }
    }

    /// The programs and the libraries, once everything is read.
    pub fn add_products(&mut self) {
        for number in 0..self.targets.len() {
            self.conditions.start_line();
            let mut files: Vec<Word> = Vec::new();
            let mut missing: Vec<Word> = Vec::new();
            for (when, source) in &self.targets[number].parts.sources {
                match source {
                    Source::File(path) if is_source(path) => {
                        files.push(Word::new(*when, path.clone()));
                    }
                    Source::Made(path) if is_source(path) => {
                        missing.push(Word::new(*when, path.clone()));
                    }
                    _ => {}
                }
            }
            let mut seen = HashSet::default();
            self.add_objects(number, When::ALWAYS, &mut files, &mut seen);
            files.sort_by(|one, other| one.text.cmp(&other.text));
            let kinds = self.targets[number].kinds.clone();
            for (when, kind, path) in kinds {
                let mut libraries: Vec<(Word, bool)> = Vec::new();
                let mut seen = HashSet::default();
                let is_static = kind == ProductKind::StaticLibrary;
                self.add_libraries(number, when, is_static, &mut libraries, &mut seen);
                let inside = |all: &mut Self, words: &[Word]| -> Vec<Word> {
                    let words = words.iter().map(|word| {
                        let here = all.conditions.inside(word.when, when);
                        Word::new(here, word.text.clone())
                    });
                    words.filter(|word| word.when != When::NEVER).collect()
                };
                let files = inside(self, &files);
                let missing = inside(self, &missing);
                for (word, _) in &mut libraries {
                    word.when = self.conditions.inside(word.when, when);
                }
                self.products.push(Product {
                    path,
                    kind,
                    place: self.targets[number].place.clone(),
                    when,
                    files,
                    libraries,
                    missing,
                });
            }
        }
    }

    /// The files of the other targets whose objects are in this one.
    fn add_objects(
        &mut self,
        number: usize,
        around: When,
        files: &mut Vec<Word>,
        seen: &mut HashSet<usize>,
    ) {
        if !seen.insert(number) {
            return;
        }
        for (when, other, only) in self.targets[number].parts.objects.clone() {
            let when = self.conditions.and(when, around);
            if when == When::NEVER {
                continue;
            }
            for (there, source) in self.targets[other].parts.sources.clone() {
                let Source::File(path) = source else { continue };
                let is_wanted = only.as_ref().is_none_or(|only| only.contains(&path));
                if !is_source(&path) || !is_wanted {
                    continue;
                }
                let here = self.conditions.and(when, there);
                match files.iter_mut().find(|word| word.text == path) {
                    Some(known) => known.when = self.conditions.or(known.when, here),
                    None => files.push(Word::new(here, path)),
                }
            }
            if only.is_none() {
                self.add_objects(other, when, files, seen);
            }
        }
    }

    /// The libraries of a target. A program is also linked with those of its static libraries.
    fn add_libraries(
        &mut self,
        number: usize,
        around: When,
        is_static: bool,
        found: &mut Vec<(Word, bool)>,
        seen: &mut HashSet<usize>,
    ) {
        for (when, link) in self.targets[number].parts.links.clone() {
            let when = self.conditions.and(when, around);
            if when == When::NEVER {
                continue;
            }
            let (path, is_inside) = match &link {
                Link::Target(other) => (self.targets[*other].path.clone(), true),
                Link::Other(name) => (name.clone(), name.contains('/')),
            };
            let known = found
                .iter_mut()
                .find(|(word, inside)| word.text == path && *inside == is_inside);
            match known {
                Some((word, _)) => word.when = self.conditions.or(word.when, when),
                None => found.push((Word::new(when, path), is_inside)),
            }
            if let Link::Target(other) = link
                && !is_static
                && seen.insert(other)
            {
                let kinds = &self.targets[other].kinds;
                let is_library = |(_, kind, _): &(When, ProductKind, Rc<str>)| {
                    *kind == ProductKind::StaticLibrary
                };
                if kinds.iter().any(is_library) {
                    self.add_libraries(other, when, false, found, seen);
                }
            }
        }
    }
}
