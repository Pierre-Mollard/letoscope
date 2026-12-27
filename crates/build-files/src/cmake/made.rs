//! What the targets make, once all the files are read.

use std::cmp::Reverse;
use std::rc::Rc;

use super::esp_idf::{self, Asked, Named};
use super::evaluator::{Evaluator, KnownFolder};
use super::expressions::{Around, OBJECTS};
use super::targets::{Kind, file_owner, folder_owner};
use super::value::{hidden_letter, plain};

use crate::conditions::When;
use crate::hash::HashMap;
use crate::make::{
    Compile, FolderOption, Found, MacroOption, Product, WITH_VALUE, Ways, add_option, folder_kind,
    is_source,
};
use crate::text::{Text, Word, has_unknown, only_unknown};
use crate::{FolderKind, Part, ProductKind};

/// The object libraries that use each other, in a row.
const MAX_DEPTH: usize = 20;

/// The properties of a file that say how it is compiled.
const OF_FILE: [&str; 5] = [
    "COMPILE_DEFINITIONS",
    "INCLUDE_DIRECTORIES",
    "COMPILE_FLAGS",
    "COMPILE_OPTIONS",
    "HEADER_FILE_ONLY",
];

/// The properties of a target, with what it gives to those that use it.
pub(super) const SOURCES: (&str, &str) = ("SOURCES", "INTERFACE_SOURCES");
pub(super) const INCLUDE_DIRECTORIES: (&str, &str) =
    ("INCLUDE_DIRECTORIES", "INTERFACE_INCLUDE_DIRECTORIES");
pub(super) const COMPILE_DEFINITIONS: (&str, &str) =
    ("COMPILE_DEFINITIONS", "INTERFACE_COMPILE_DEFINITIONS");
pub(super) const COMPILE_OPTIONS: (&str, &str) = ("COMPILE_OPTIONS", "INTERFACE_COMPILE_OPTIONS");

/// What a target is linked with.
#[derive(Clone, Debug)]
pub(super) struct Link {
    pub when: When,
    pub to: Linked,
    /// It is only linked: its folders and its macros are not used.
    pub is_only_linked: bool,
    /// The target asks for it, and not only another library.
    pub is_direct: bool,
    /// It is not one of those that ESP-IDF gives to all its components.
    pub is_listed: bool,
    /// ESP-IDF gives all the components to this one.
    pub is_from_all: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Linked {
    Target(usize),
    /// `m`, or the path of a library.
    Other(Rc<str>),
}

/// The links of a target, while they are searched.
struct Search {
    found: Vec<Link>,
    /// When each target is already there, and whether it is only linked.
    known: HashMap<(usize, bool), When>,
    /// What a static library needs is only linked by a program.
    is_linked: bool,
    /// The project that is built: the names of the components of ESP-IDF depend on it.
    project: Rc<str>,
    /// The same for the components of ESP-IDF itself.
    shared: Rc<str>,
    /// The configuration that `shared` has, and the one of the project.
    configs: Option<(usize, usize)>,
    /// Only these configurations matter.
    around: When,
}

impl Search {
    fn new(components: &Named, project: Rc<str>, around: When) -> Self {
        let shared = components.shared(&project);
        let configs = components.config(&shared).zip(components.config(&project));
        Self {
            found: Vec::new(),
            configs: configs.filter(|(shared, own)| shared != own),
            known: HashMap::default(),
            is_linked: false,
            project,
            shared,
            around,
        }
    }
}

/// The files of a target.
#[derive(Default)]
struct Sources {
    /// Those that it compiles.
    own: Vec<Word>,
    /// Those of the object libraries that it uses.
    others: Vec<Word>,
    missing: Vec<Word>,
}

impl Evaluator<'_, '_> {
    /// Adds the files that are compiled, and what is made with them.
    pub fn finish(&mut self, file: &str, found: &mut Found, ways: &mut Ways) {
        self.finish_part(file, found, ways, Part::ALL);
    }

    /// The same for some of the targets.
    pub fn finish_part(&mut self, file: &str, found: &mut Found, ways: &mut Ways, part: Part) {
        let refused = std::mem::take(&mut self.refused);
        for when in refused.into_iter().filter(|_| part.number == 0) {
            let refused = self.conditions.describe(when);
            found.refused.push((file.into(), refused));
        }
        let parts = match part.count {
            1 => vec![0; self.targets.len()],
            count => self.parts(count),
        };
        for (number, of_part) in parts.into_iter().enumerate() {
            let folder = &self.targets[number].folder;
            let is_left_out = |without: &str| {
                let inside = folder.strip_prefix(without);
                inside.is_some_and(|inside| inside.is_empty() || inside.starts_with('/'))
            };
            if of_part != part.number || part.without.is_some_and(is_left_out) {
                continue;
            }
            self.place = self.targets[number].place.clone();
            self.folder = self.targets[number].folder.clone();
            let around = self.valid;
            self.valid = self.valid_for.get(&number).copied().unwrap_or(around);
            self.add_made(number, around, found, ways);
            self.valid = around;
        }
        found.not_read.append(&mut self.not_read);
    }

    /// Shares the targets between several parts, which take nearly the same time. Those that compile the same file are
    /// together: what they say of it is then put together.
    fn parts(&mut self, count: usize) -> Vec<usize> {
        /// How long a target is, compared with one file.
        const TARGET: usize = 5;
        fn first(same: &[usize], mut at: usize) -> usize {
            while same[at] != at {
                at = same[at];
            }
            at
        }
        let mut same: Vec<usize> = (0..self.targets.len()).collect();
        let mut sizes: Vec<usize> = vec![0; same.len()];
        let mut of_file: HashMap<Rc<str>, usize> = HashMap::default();
        for number in 0..same.len() {
            let around = Around {
                target: Some(number),
                ..Around::default()
            };
            let words = self.values_of_target(number, SOURCES.0, around);
            if !words.is_empty() {
                sizes[number] = TARGET + words.len();
            }
            for word in words.iter() {
                let folder = &self.targets[number].folder;
                let file: Rc<str> = match self.path_from(folder, &word.text) {
                    Some(path) => path.into(),
                    None => word.text.clone(),
                };
                let other = *of_file.entry(file).or_insert(number);
                let (one, other) = (first(&same, number), first(&same, other));
                same[one.max(other)] = one.min(other);
            }
        }
        let mut groups: Vec<(usize, usize)> = (0..same.len()).map(|number| (0, number)).collect();
        for (number, size) in sizes.into_iter().enumerate() {
            groups[first(&same, number)].0 += size;
        }
        // The longest ones first, each one for the part that has the least to do.
        groups.sort_by_key(|&(size, number)| (Reverse(size), number));
        let mut left = vec![0; count];
        let mut parts = vec![0; same.len()];
        for (size, number) in groups {
            let least = (0..count).min_by_key(|&part| left[part]).unwrap_or(0);
            left[least] += size;
            parts[number] = least;
        }
        (0..same.len())
            .map(|number| parts[first(&same, number)])
            .collect()
    }

    /// `known` is what everybody knows. What is only true for this target is said once, for what it makes.
    fn add_made(&mut self, number: usize, known: When, found: &mut Found, ways: &mut Ways) {
        let target = self.targets[number].clone();
        let is_compiled = |kind: &Kind| !matches!(kind, Kind::Interface | Kind::Imported);
        let mut when = When::NEVER;
        for (here, _) in target.kinds.iter().filter(|(_, kind)| is_compiled(kind)) {
            when = self.conditions.or(when, *here);
        }
        if when == When::NEVER {
            return;
        }
        let links = self.links(number);
        let sources = self.sources(number, &links, 0);
        let mut options: HashMap<&'static str, Compile> = HashMap::default();
        // The files that are there in the same configurations have the same options.
        let mut same: HashMap<(&'static str, When), Compile> = HashMap::default();
        for file in &sources.own {
            let language = language_of(&file.text);
            let is_alone = self.has_own_options(&file.text, &target.folder);
            if let Some(same) = same.get(&(language, file.when)).filter(|_| !is_alone) {
                let mut one = same.clone();
                one.files = vec![Word::new(When::ALWAYS, file.text.clone())];
                ways.add(self.conditions, one);
                continue;
            }
            if !options.contains_key(language) {
                let mut usual = self.options_of(number, &links, language);
                usual.merge(self.conditions, |folder| self.files.rivals(folder));
                options.insert(language, usual);
            }
            let mut one = options[language].clone();
            one.when = self.conditions.and(when, file.when);
            if is_alone {
                let around = Around {
                    target: Some(number),
                    language,
                    depth: 0,
                };
                let used = self.add_options_of_file(&file.text, around, &mut one);
                one.when = self.conditions.and(one.when, used);
                one.merge(self.conditions, |folder| self.files.rivals(folder));
            }
            one.simplify(self.conditions, self.valid);
            if self.valid != known {
                one.when = self.conditions.and(one.when, self.valid);
                one.when = self.conditions.simplify(one.when, known);
            }
            if one.when == When::NEVER {
                continue;
            }
            if !is_alone {
                same.insert((language, file.when), one.clone());
            }
            one.files = vec![Word::new(When::ALWAYS, file.text.clone())];
            ways.add(self.conditions, one);
        }
        let direct = links.iter().filter(|link| link.is_direct).cloned();
        let direct: Vec<_> = direct.collect();
        // A static library isn't linked: it only says what it needs.
        let direct = self.libraries(&direct);
        let is_static = |(_, kind): &(When, Kind)| *kind == Kind::Static;
        let libraries = match target.kinds.iter().all(is_static) {
            true => Vec::new(),
            false => self.libraries(&links),
        };
        for (when, kind) in target.kinds {
            let kind = match kind {
                Kind::Program => ProductKind::Program,
                Kind::Static => ProductKind::StaticLibrary,
                Kind::Shared | Kind::Module => ProductKind::SharedLibrary,
                Kind::Object | Kind::Interface | Kind::Imported => continue,
            };
            for path in self.paths_of(number, kind).iter() {
                let when = self.conditions.and(when, path.when);
                let when = self.conditions.and(when, self.valid);
                if when == When::NEVER {
                    continue;
                }
                let shown = self.conditions.simplify(when, known);
                let mut files: Vec<Word> = Vec::new();
                for file in sources.own.iter().chain(&sources.others) {
                    self.add_word(&mut files, file, when);
                }
                files.sort_by(|one, other| one.text.cmp(&other.text));
                let mut missing = Vec::new();
                for file in &sources.missing {
                    self.add_word(&mut missing, file, when);
                }
                let mut linked: Vec<(Word, bool)> = Vec::new();
                let is_static = kind == ProductKind::StaticLibrary;
                for (library, is_inside) in if is_static { &direct } else { &libraries } {
                    let mut one = Vec::new();
                    self.add_word(&mut one, library, when);
                    linked.extend(one.into_iter().map(|word| (word, *is_inside)));
                }
                found.products.push(Product {
                    path: path.text.clone(),
                    kind,
                    place: target.place.clone(),
                    when: shown,
                    files,
                    libraries: linked,
                    missing,
                });
            }
        }
    }

    /// Adds a word to a list where each one is only once, for who knows that `known` is true.
    fn add_word(&mut self, list: &mut Vec<Word>, word: &Word, known: When) {
        let mut when = self.conditions.simplify(word.when, known);
        if when == When::NEVER {
            return;
        }
        match list.iter_mut().find(|other| other.text == word.text) {
            Some(other) => {
                if when != other.when {
                    when = self.conditions.or(other.when, when);
                    other.when = self.conditions.simplify(when, known);
                }
            }
            None => list.push(Word::new(when, word.text.clone())),
        }
    }

    /// The same, where nothing is known: the word is only there in some configurations.
    fn add_when(&mut self, list: &mut Vec<Word>, word: &Word, now: When) {
        let when = self.conditions.and(word.when, now);
        if when == When::NEVER {
            return;
        }
        match list.iter_mut().find(|other| other.text == word.text) {
            Some(other) => other.when = self.conditions.or(other.when, when),
            None => list.push(Word::new(when, word.text.clone())),
        }
    }

    // The links.

    /// All that a target is linked with: what it asks for, then what its libraries give to those that use them.
    pub fn links(&mut self, number: usize) -> Rc<[Link]> {
        if let Some(known) = self.links.get(&number) {
            return known.clone();
        }
        let is_program = |kind: &Kind| matches!(kind, Kind::Program | Kind::Shared | Kind::Module);
        let mut kinds = self.targets[number].kinds.iter();
        let is_linked = kinds.any(|(_, kind)| is_program(kind));
        let project = self.components.project_of(&self.targets[number].folder);
        let around = self.kinds_for.get(&number).copied().unwrap_or(When::ALWAYS);
        let mut search = Search::new(&self.components, project, around);
        search.is_linked = is_linked;
        // Two components of ESP-IDF often need each other.
        search.known.insert((number, false), When::ALWAYS);
        self.add_links(number, When::ALWAYS, true, false, &mut search);
        let found: Rc<[Link]> = search.found.into();
        self.links.insert(number, found.clone());
        found
    }

    fn add_links(
        &mut self,
        from: usize,
        now: When,
        is_first: bool,
        is_only_linked: bool,
        search: &mut Search,
    ) {
        let mut names = vec![("INTERFACE_LINK_LIBRARIES", is_only_linked, now)];
        if is_first {
            names = vec![("LINK_LIBRARIES", false, now)];
        } else if search.is_linked {
            let when = self.when_static(from);
            let when = self.conditions.and(when, now);
            names.push(("LINK_LIBRARIES", true, when));
        }
        let project = match self.is_of(from, &search.project) {
            true => search.project.clone(),
            false => search.shared.clone(),
        };
        for (name, is_only_linked, now) in names {
            for asked in self.asked_in(from, name, &project, search.around).iter() {
                let when = self.conditions.and(asked.when, now);
                if when != When::NEVER {
                    let to = match (&asked.to, search.configs) {
                        (Linked::Target(to), Some((shared, own))) if *to == shared => {
                            Linked::Target(own)
                        }
                        (to, _) => to.clone(),
                    };
                    let link = Link {
                        when,
                        to,
                        is_only_linked,
                        is_direct: is_first,
                        is_listed: asked.is_listed,
                        is_from_all: asked.is_from_all,
                    };
                    let Linked::Target(target) = link.to else {
                        search.found.push(link);
                        continue;
                    };
                    if target == from {
                        continue;
                    }
                    // What is used is also linked.
                    let used = search.known.get(&(target, false)).copied();
                    let mut before = used.unwrap_or(When::NEVER);
                    if is_only_linked && let Some(&linked) = search.known.get(&(target, true)) {
                        before = self.conditions.or(before, linked);
                    }
                    let when = self.conditions.without(when, before);
                    if is_first {
                        // Maybe another one already brought it, but the target also asks for it.
                        search.found.push(link);
                    } else if when != When::NEVER {
                        search.found.push(Link { when, ..link });
                    }
                    if when == When::NEVER {
                        continue;
                    }
                    let all = search
                        .known
                        .entry((target, is_only_linked))
                        .or_insert(When::NEVER);
                    *all = self.conditions.or(*all, when);
                    self.add_links(target, when, false, is_only_linked, search);
                }
            }
        }
    }

    /// Whether a target is one of a project.
    fn is_of(&mut self, target: usize, project: &Rc<str>) -> bool {
        let folder = &self.targets[target].folder;
        let known = self.projects_of.entry(target);
        *known.or_insert_with(|| self.components.project_of(folder)) == *project
    }

    /// What a target asks for, when only some configurations matter.
    fn asked_in(
        &mut self,
        from: usize,
        name: &'static str,
        project: &Rc<str>,
        around: When,
    ) -> Rc<[Link]> {
        if around == When::ALWAYS {
            return self.asked(from, name, project);
        }
        let key = ((from, name, project.clone()), around);
        if let Some(known) = self.asked_in.get(&key) {
            return known.clone();
        }
        let mut found = self.asked(from, name, project).to_vec();
        for link in &mut found {
            link.when = self.conditions.inside(link.when, around);
        }
        found.retain(|link| link.when != When::NEVER);
        let found: Rc<[Link]> = found.into();
        self.asked_in.insert(key, found.clone());
        found
    }

    /// What a property of a target asks for: the targets and the libraries, by their names.
    pub fn asked(&mut self, from: usize, name: &'static str, project: &Rc<str>) -> Rc<[Link]> {
        let key = (from, name, project.clone());
        if let Some(known) = self.asked.get(&key) {
            return known.clone();
        }
        let around_folder = std::mem::replace(&mut self.folder, project.clone());
        let around = Around {
            target: Some(from),
            ..Around::default()
        };
        let mut found = Vec::new();
        for word in self.values_of_target(from, name, around).iter() {
            let is_listed = !esp_idf::is_common(&word.text);
            let is_from_all = &*word.text == esp_idf::ALL;
            let links = self.linked(&word.text, word.when).into_iter();
            found.extend(links.map(|(when, to)| Link {
                when,
                to,
                is_only_linked: false,
                is_direct: false,
                is_listed,
                is_from_all,
            }));
        }
        self.folder = around_folder;
        let found: Rc<[Link]> = found.into();
        self.asked.insert(key, found.clone());
        found
    }

    /// The values of a property of a target. Most of them are the same for all those that read it.
    fn values_of_target(
        &mut self,
        number: usize,
        name: &'static str,
        around: Around,
    ) -> Rc<[Word]> {
        if let Some(known) = self.values.get(&(number, name)) {
            return known.clone();
        }
        let owner = self.targets[number].owner.clone();
        let Some(value) = self.property(&owner, name) else {
            let nothing: Rc<[Word]> = Rc::new([]);
            self.values.insert((number, name), nothing.clone());
            return nothing;
        };
        let found: Rc<[Word]> = self.values_of(&value, around).into();
        if !value.pieces.iter().any(|piece| piece.text.contains("$<")) {
            self.values.insert((number, name), found.clone());
        }
        found
    }

    /// When what a target asks for is linked by the program that uses it: it isn't linked itself.
    fn when_static(&mut self, number: usize) -> When {
        let mut found = When::NEVER;
        for (when, kind) in &self.targets[number].kinds {
            if matches!(kind, Kind::Static | Kind::Object) {
                found = self.conditions.or(found, *when);
            }
        }
        found
    }

    /// The targets or the library that a name is.
    fn linked(&mut self, name: &str, now: When) -> Vec<(When, Linked)> {
        let name = name.trim_start_matches("::@");
        if let Some(asked) = self.components.asked(name, &self.folder) {
            let target = |number| (now, Linked::Target(number));
            return match asked {
                Asked::One(Ok(number)) => vec![target(number)],
                Asked::One(Err(name)) => vec![(now, Linked::Other(name))],
                Asked::Maybe(number) => number.map(target).into_iter().collect(),
                Asked::All(all) => all.into_iter().map(target).collect(),
            };
        }
        if let Some(&number) = self.target_names.get(name) {
            let real = self.targets[number].real.clone();
            if real.is_empty() {
                return vec![(now, Linked::Target(number))];
            }
            let mut found = Vec::new();
            // `uv` can be a library in some configurations, and another name for `uv_a` in the others.
            let mut own = When::NEVER;
            for (when, _) in &self.targets[number].kinds {
                own = self.conditions.or(own, *when);
            }
            let own = self.conditions.and(own, now);
            if own != When::NEVER {
                found.push((own, Linked::Target(number)));
            }
            for (when, name) in real {
                let when = self.conditions.and(when, now);
                if when == When::NEVER {
                    continue;
                }
                match self.target_of(&name) {
                    Some(number) => found.push((when, Linked::Target(number))),
                    None => found.push((when, Linked::Other(name))),
                }
            }
            return found;
        }
        let library = match name.strip_prefix("-l") {
            Some(library) => library,
            None if name.starts_with('-') || name.starts_with(OBJECTS) => return Vec::new(),
            None => name,
        };
        vec![(now, Linked::Other(library.into()))]
    }

    /// The names of the libraries, and whether the project makes them.
    fn libraries(&mut self, links: &[Link]) -> Vec<(Word, bool)> {
        let mut found: Vec<(Word, bool)> = Vec::new();
        let mut add = |all: &mut Self, word: Word, is_inside: bool| {
            let known = found.iter_mut().find(|(other, _)| other.text == word.text);
            match known {
                Some((known, _)) => known.when = all.conditions.or(known.when, word.when),
                None => found.push((word, is_inside)),
            }
        };
        for link in links.iter().filter(|link| link.is_listed) {
            let number = match &link.to {
                Linked::Target(number) => *number,
                Linked::Other(name) => {
                    // The folder of the project says nothing in the name of a library.
                    let path = self.path_from("", name).filter(|_| name.contains('/'));
                    let name: Rc<str> = match path {
                        Some(path) => path.into(),
                        None => plain(name).into(),
                    };
                    add(self, Word::new(link.when, name), false);
                    continue;
                }
            };
            for (when, kind) in self.targets[number].kinds.clone() {
                let when = self.conditions.and(when, link.when);
                let kind = match kind {
                    _ if when == When::NEVER => continue,
                    Kind::Static => ProductKind::StaticLibrary,
                    Kind::Shared | Kind::Module => ProductKind::SharedLibrary,
                    Kind::Imported => {
                        let name = self.targets[number].name.clone();
                        add(self, Word::new(when, name), false);
                        continue;
                    }
                    Kind::Program | Kind::Object | Kind::Interface => continue,
                };
                for path in self.paths_of(number, kind).iter() {
                    let when = self.conditions.and(when, path.when);
                    if when != When::NEVER {
                        add(self, Word::new(when, path.text.clone()), true);
                    }
                }
            }
        }
        found
    }

    // The files.

    fn sources(&mut self, number: usize, links: &[Link], depth: usize) -> Sources {
        let mut found = Sources::default();
        let around = Around {
            target: Some(number),
            ..Around::default()
        };
        let mut words = self.all_values(number, SOURCES, true, around);
        // An object library that is linked gives its files.
        for link in links.iter().filter(|link| link.is_direct) {
            if let Linked::Target(target) = link.to {
                for (when, kind) in self.targets[target].kinds.clone() {
                    let when = self.conditions.and(when, link.when);
                    if kind == Kind::Object && when != When::NEVER {
                        let name = &self.targets[target].name;
                        words.push(Word::new(when, format!("{OBJECTS}{name}")));
                    }
                }
            }
        }
        for word in words {
            if let Some(name) = word.text.strip_prefix(OBJECTS) {
                let target = self.target_of(name).filter(|_| depth < MAX_DEPTH);
                let Some(target) = target else {
                    let missing = Word::new(word.when, format!("the objects of {name}"));
                    found.missing.push(missing);
                    continue;
                };
                let links = self.links(target);
                let inside = self.sources(target, &links, depth + 1);
                let exists = self.targets[target].when;
                let when = self.conditions.and(word.when, exists);
                for file in inside.own.iter().chain(&inside.others) {
                    self.add_when(&mut found.others, file, when);
                }
                for file in &inside.missing {
                    self.add_when(&mut found.missing, file, when);
                }
                continue;
            }
            let path = self.path_from("", &word.text);
            let is_there = path.as_ref().is_some_and(|path| self.files.has(path));
            let text = plain(&word.text);
            let is_object = text.ends_with(".o") || text.ends_with(".obj");
            // A file that is not known can be anything.
            let is_known = !has_unknown(text.rsplit('/').next().unwrap_or(&text));
            if is_known && !is_source(&text) && !is_object {
                continue;
            }
            let (list, text) = match path {
                Some(path) if is_there => (&mut found.own, path),
                Some(path) => (&mut found.missing, path),
                None => (&mut found.missing, self.shown_path(&word.text)),
            };
            let word = Word::new(word.when, text);
            match list.iter_mut().find(|other| other.text == word.text) {
                Some(other) => other.when = self.conditions.or(other.when, word.when),
                None => list.push(word),
            }
        }
        found
    }

    /// The values of a property, with those that its libraries give.
    pub fn all_values(
        &mut self,
        number: usize,
        (own, given): (&'static str, &'static str),
        is_own: bool,
        around: Around,
    ) -> Vec<Word> {
        let name = if is_own { own } else { given };
        let mut found = self.values_of_target(number, name, around).to_vec();
        let links = match is_own {
            true => self.links(number),
            false => {
                let project = self.components.project_of(&self.folder);
                let mut search = Search::new(&self.components, project, When::ALWAYS);
                self.add_links(number, When::ALWAYS, false, false, &mut search);
                search.found.into()
            }
        };
        for link in links.iter().filter(|link| !link.is_only_linked) {
            let Linked::Target(target) = link.to else {
                continue;
            };
            for word in self.values_of_target(target, given, around).iter() {
                let when = self.conditions.and(word.when, link.when);
                if when != When::NEVER {
                    found.push(Word::new(when, word.text.clone()));
                }
            }
        }
        found
    }

    // The options.

    /// What is given to all the files of a target in a language.
    fn options_of(&mut self, number: usize, links: &[Link], language: &str) -> Compile {
        let target = self.targets[number].clone();
        let around = Around {
            target: Some(number),
            language,
            depth: 0,
        };
        let folder = folder_owner(&target.folder);
        let mut found = Compile::new(target.place.clone());

        // The macros.
        for (when, kind) in &target.kinds {
            if matches!(kind, Kind::Shared | Kind::Module) {
                let own = self.property(&target.owner, "DEFINE_SYMBOL");
                let name = own.and_then(|name| name.always());
                let name = name.unwrap_or_else(|| {
                    let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
                    let letters = target.name.chars();
                    let letters = letters.map(|one| if is_part(one) { one } else { '_' });
                    format!("{}_EXPORTS", letters.collect::<String>()).into()
                });
                found.macros.push(MacroOption {
                    when: *when,
                    name,
                    value: Some("1".into()),
                });
            }
        }
        let mut macros = match self.property(&folder, "COMPILE_DEFINITIONS") {
            Some(value) => self.values_of(&value, around),
            None => Vec::new(),
        };
        macros.extend(self.all_values(number, COMPILE_DEFINITIONS, true, around));
        self.add_macros(&mut found, macros);

        // The folders.
        let current = self.property(&folder, "CMAKE_INCLUDE_CURRENT_DIR");
        if let Some(value) = current {
            let when = self.is_value_true(&value);
            for path in [self.built(&target.folder), self.absolute(&target.folder)] {
                self.add_folder_option(&mut found, "-I", &path, when);
            }
        }
        let mut system = match self.property(&target.owner, "SYSTEM_DIRECTORIES") {
            Some(value) => self.values_of(&value, around),
            None => Vec::new(),
        };
        for link in links.iter().filter(|link| !link.is_only_linked) {
            let Linked::Target(linked) = link.to else {
                continue;
            };
            let kinds = &self.targets[linked].kinds;
            let is_imported = kinds.iter().any(|(_, kind)| *kind == Kind::Imported);
            let name = match is_imported {
                true => INCLUDE_DIRECTORIES.1,
                false => "INTERFACE_SYSTEM_DIRECTORIES",
            };
            for word in self.values_of_target(linked, name, around).iter() {
                let when = self.conditions.and(word.when, link.when);
                system.push(Word::new(when, word.text.clone()));
            }
        }
        for word in self.all_values(number, INCLUDE_DIRECTORIES, true, around) {
            let mut is_system = When::NEVER;
            for other in system.iter().filter(|other| other.text == word.text) {
                is_system = self.conditions.or(is_system, other.when);
            }
            let usual = self.conditions.without(word.when, is_system);
            let is_system = self.conditions.and(word.when, is_system);
            self.add_folder_option(&mut found, "-I", &word.text, usual);
            self.add_folder_option(&mut found, "-isystem", &word.text, is_system);
        }

        // The compiler looks at these ones last.
        found.folders.sort_by_key(|folder| folder.kind);

        // The other options, as they are written.
        let kind = self.build_type(around);
        let flags = format!("CMAKE_{language}_FLAGS");
        if let Some(value) = self.property(&folder, &flags) {
            self.add_flags(&mut found, &value, around, When::ALWAYS);
        } else {
            let value = self.value(&flags, When::ALWAYS);
            self.add_flags(&mut found, &value, around, When::ALWAYS);
        }
        for (name, _) in super::evaluator::BUILD_FLAGS {
            let mut when = When::NEVER;
            for choice in self.exact_choices(&kind) {
                let one = match only_unknown(&choice.text) {
                    Some(option) => self.is_build_type(option, name),
                    None if choice.text.eq_ignore_ascii_case(name) => When::ALWAYS,
                    None => When::NEVER,
                };
                let one = self.conditions.and(one, choice.when);
                when = self.conditions.or(when, one);
            }
            if let Some(value) = self.property(&folder, &format!("{flags}_{name}")) {
                self.add_flags(&mut found, &value, around, when);
            }
        }
        if let Some(value) = self.property(&target.owner, "COMPILE_FLAGS") {
            let value = Text::list(self.values_of(&value, around));
            self.add_flags(&mut found, &value, around, When::ALWAYS);
        }
        let options = self.all_values(number, COMPILE_OPTIONS, true, around);
        self.add_flags(&mut found, &Text::list(options), around, When::ALWAYS);
        found
    }

    /// `CMAKE_BUILD_TYPE` is `Release`, or another one.
    fn is_build_type(&mut self, option: crate::conditions::UnknownId, name: &str) -> When {
        let usual = match name {
            "DEBUG" => "Debug",
            "RELEASE" => "Release",
            "RELWITHDEBINFO" => "RelWithDebInfo",
            _ => "MinSizeRel",
        };
        self.conditions.is(option, usual)
    }

    /// Whether some options are only for this file.
    fn has_own_options(&self, file: &str, folder: &str) -> bool {
        let owner = file_owner(&self.absolute(file), folder);
        let mut names = OF_FILE.iter();
        names.any(|&name| self.properties.contains_key(&(owner.clone(), name.into())))
    }

    /// Adds what is only for one file. Gives when it is compiled.
    fn add_options_of_file(&mut self, file: &str, around: Around, found: &mut Compile) -> When {
        let folder = around
            .target
            .map(|target| self.targets[target].folder.clone());
        let owner = file_owner(&self.absolute(file), &folder.unwrap_or_default());
        if let Some(value) = self.property(&owner, "COMPILE_DEFINITIONS") {
            let words = self.values_of(&value, around);
            self.add_macros(found, words);
        }
        if let Some(value) = self.property(&owner, "INCLUDE_DIRECTORIES") {
            for word in self.values_of(&value, around) {
                self.add_folder_option(found, "-I", &word.text, word.when);
            }
        }
        for name in ["COMPILE_FLAGS", "COMPILE_OPTIONS"] {
            if let Some(value) = self.property(&owner, name) {
                let value = Text::list(self.values_of(&value, around));
                self.add_flags(found, &value, around, When::ALWAYS);
            }
        }
        let Some(value) = self.property(&owner, "HEADER_FILE_ONLY") else {
            return When::ALWAYS;
        };
        let is_header = self.is_value_true(&value);
        self.conditions.not(is_header)
    }

    fn add_macros(&mut self, found: &mut Compile, mut words: Vec<Word>) {
        // CMake writes them in the order of the alphabet: the last one is the good one when there are several.
        words.sort_by(|one, other| one.text.cmp(&other.text));
        for word in words {
            let text = plain(&word.text);
            let text = text.strip_prefix("-D").unwrap_or(&text);
            if !text.is_empty() {
                add_option(self.conditions, found, "-D", text, word.when, || None);
            }
        }
    }

    fn add_folder_option(&mut self, found: &mut Compile, option: &str, path: &str, when: When) {
        if when == When::NEVER || path.is_empty() {
            return;
        }
        // Most of the targets have the same folders.
        if let Some(known) = self.folder_texts.get(path) {
            let kind = folder_kind(option).unwrap_or(FolderKind::Usual);
            return found.folders.push(FolderOption {
                when,
                kind,
                text: known.text.clone(),
                path: known.path.clone(),
            });
        }
        let known = || self.path_from("", path);
        let text = plain(path);
        let text = text.trim_start_matches(crate::text::mark(self.root));
        let text = text.trim_start_matches('/');
        let is_inside = text.len() < path.len();
        let text = if is_inside && text.is_empty() {
            "."
        } else {
            text
        };
        add_option(self.conditions, found, option, text, when, known);
        if let Some(last) = found.folders.last() {
            let known = KnownFolder {
                text: last.text.clone(),
                path: last.path.clone(),
            };
            self.folder_texts.insert(path.into(), known);
        }
    }

    /// Adds options that are written as in a command: `-DA -I b`.
    fn add_flags(&mut self, found: &mut Compile, value: &Text, around: Around, now: When) {
        let space = hidden_letter(' ');
        let mut text = Text::default();
        for piece in &value.pieces {
            text.push(
                piece.when,
                piece.text.replace(space, " ").replace("SHELL:", ""),
            );
        }
        // An option whose value is the next word.
        let mut open: Vec<(&str, When)> = Vec::new();
        for word in self.words(&text) {
            let mut left = self.conditions.and(word.when, now);
            let known: String = plain(&word.text)
                .chars()
                .filter(|one| !"\"\\".contains(*one))
                .collect();
            for (option, there) in std::mem::take(&mut open) {
                let here = self.conditions.and(left, there);
                if here != When::NEVER {
                    self.add_flag(found, option, &known, around, here);
                    left = self.conditions.without(left, here);
                }
            }
            if left == When::NEVER {
                continue;
            }
            if only_unknown(&known).is_some() {
                found.unknown.push(Word::new(left, known));
            } else if let Some(option) = WITH_VALUE.iter().find(|option| **option == known) {
                open.push((option, left));
            } else if let Some((option, value)) = with_its_value(&known) {
                self.add_flag(found, option, value, around, left);
            }
        }
    }

    fn add_flag(
        &mut self,
        found: &mut Compile,
        option: &str,
        value: &str,
        around: Around,
        when: When,
    ) {
        // The compiler runs in the folder where the target is built.
        let target = around
            .target
            .map(|target| self.targets[target].folder.clone());
        let folder = self.built(&target.unwrap_or_default());
        let path = || self.path_from("", &self.whole_path(&folder, value));
        add_option(self.conditions, found, option, value, when, path);
    }

    /// Whether a value is `ON`, `1`...
    fn is_value_true(&mut self, value: &Text) -> When {
        let mut found = When::NEVER;
        for choice in self.exact_choices(value) {
            let text = choice.text.trim();
            let one = match only_unknown(text) {
                Some(option) => self.conditions.is_on(option, false),
                None if crate::conditions::is_on(text) => When::ALWAYS,
                None => When::NEVER,
            };
            let one = self.conditions.and(one, choice.when);
            found = self.conditions.or(found, one);
        }
        found
    }

    // The names of what is made.

    /// The paths of a program or a library, as Linux names them.
    fn paths_of(&mut self, number: usize, kind: ProductKind) -> Rc<[Word]> {
        if let Some(known) = self.paths.get(&(number, kind)) {
            return known.clone();
        }
        let found: Rc<[Word]> = self.find_paths(number, kind).into();
        self.paths.insert((number, kind), found.clone());
        found
    }

    fn find_paths(&mut self, number: usize, kind: ProductKind) -> Vec<Word> {
        let target = self.targets[number].clone();
        let around = Around {
            target: Some(number),
            ..Around::default()
        };
        let (start, end, place) = match kind {
            ProductKind::StaticLibrary => ("lib", ".a", "ARCHIVE"),
            ProductKind::SharedLibrary => ("lib", ".so", "LIBRARY"),
            _ => ("", "", "RUNTIME"),
        };
        let owner = &target.owner;
        let usual = self.built(&target.folder);
        let folder = [&*format!("{place}_OUTPUT_DIRECTORY")];
        let folder = self.first_property(owner, &folder, &usual, around);
        let names = [&*format!("{place}_OUTPUT_NAME"), "OUTPUT_NAME"];
        let name = self.first_property(owner, &names, &target.name, around);
        let start = self.first_property(owner, &["PREFIX"], start, around);
        let end = self.first_property(owner, &["SUFFIX"], end, around);
        let mut path = folder;
        path.push(When::ALWAYS, "/");
        path.append(start);
        path.append(name);
        path.append(end);
        let mut found = Vec::new();
        for choice in self.exact_choices(&path) {
            let base = self.built(&target.folder);
            let whole = self.whole_path(&base, &choice.text);
            let text = self.path_from("", &whole);
            let text = text.unwrap_or_else(|| self.shown_path(&whole));
            found.push(Word::new(choice.when, text));
        }
        found
    }

    /// The value of the first property that is there, or the usual one.
    fn first_property(&mut self, owner: &str, names: &[&str], usual: &str, around: Around) -> Text {
        let mut found = Text::default();
        let mut left = When::ALWAYS;
        for name in names {
            let Some(value) = self.property(owner, name) else {
                continue;
            };
            let defined = self.when_property(owner, name, When::ALWAYS);
            let here = self.conditions.and(left, defined);
            let value = Text::list(self.values_of(&value, around)).tight(self.conditions);
            found.append(value.when(self.conditions, here));
            left = self.conditions.without(left, defined);
        }
        found.push(left, usual);
        found
    }
}

/// `-DA` or `-Isrc`, cut in two.
fn with_its_value(text: &str) -> Option<(&'static str, &str)> {
    let mut options = WITH_VALUE[..4].iter().chain(&["-iquote"]);
    let option = options.find(|option| text.starts_with(**option))?;
    Some((option, &text[option.len()..]))
}

fn language_of(file: &str) -> &'static str {
    match file.rsplit_once('.').map(|(_, end)| end) {
        Some("c") => "C",
        Some("S" | "s") => "ASM",
        Some("m") => "OBJC",
        Some("mm") => "OBJCXX",
        _ => "CXX",
    }
}
