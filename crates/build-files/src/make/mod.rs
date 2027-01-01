//! Reads Makefiles. What is only true for a tool built on Make, such as Kbuild, has no place here.

mod automake;
mod commands;
pub(crate) mod evaluator;
mod functions;
mod inherited;
pub(crate) mod lines;
pub(crate) mod links;
mod products;
pub(crate) mod rules;
pub(crate) mod script;
pub(crate) mod shell;
pub(crate) mod targets;
pub(crate) mod template;
pub(crate) mod variables;
mod walk;

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use automake::Configured;
pub(crate) use commands::{
    Compile, FolderOption, MacroOption, WITH_VALUE, add_option, folder_kind, is_source, options,
};
use commands::{Done, Known, SubMake};
pub(crate) use evaluator::relative;
use evaluator::{Evaluator, Given, NamesRead, Saved, TooBig};
use links::{Link, Links};
pub(crate) use products::Product;
use products::{Step, Steps};
use targets::Target;
use variables::Variable;
use walk::Walk;

use crate::conditions::{Condition, Conditions, Configuration, Test, Unknown, UnknownId, When};
use crate::files::Files;
use crate::hash::{HashMap, HashSet};
use crate::text::{Text, Word, are_same, can_be_same, has_unknown};
use crate::{NotRead, Place};

/// The names of a Makefile in a folder, the first one that Make reads first.
const NAMES: [&str; 5] = [
    "GNUmakefile",
    "makefile",
    "Makefile",
    automake::NAME,
    "Makefile.in",
];

/// Where a Makefile runs when it is made to be started from another folder than its own.
const BUILD_FOLDER: &str = "build";

/// Beyond this, the Makefiles start each other in too many different ways.
const MAX_STARTS: usize = 8000;

/// How many shared files can be left out, because their conditions take too much memory.
const MOST_TOO_BIG: usize = 4;

/// How many times the Makefiles that create links are read: a link can lead to what the next one needs.
const MAX_ROUNDS: usize = 5;

/// How many times the same script is read, with different arguments.
const MOST_OF_SCRIPT: usize = 64;

/// A Makefile, and how Make is started on it.
#[derive(Debug, Default)]
struct Start {
    folder: Rc<str>,
    file: Rc<str>,
    /// Those of the command line.
    variables: Vec<Given>,
    /// Those that another Makefile exports.
    environment: Vec<Given>,
    /// The targets to make. `None` for all of them.
    targets: Option<Vec<Word>>,
    /// The Makefiles that start it, and when.
    from: Vec<(usize, When)>,
    compiled: Vec<Compile>,
    steps: Vec<Step>,
    /// The configurations that it refuses.
    refused: Option<When>,
    /// For one that is read again as if it was started from a build folder: only what it does in these
    /// configurations is kept.
    limit: Option<When>,
    /// What its rules make with a command that can create a link, from the folder of the project.
    linked: Vec<Rc<str>>,
    is_read: bool,
    /// Only its usual options are read, and what the most different one of them is: see [`Evaluator::is_usual`].
    usual: Option<Rc<str>>,
    /// The number of the same one, read from its own folder.
    from_own: Option<usize>,
}

/// Whether a file is a Makefile, or a part of one, from its name.
pub(crate) fn is_makefile(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ends = [".mk", ".mak", ".make"];
    name.to_ascii_lowercase().contains("makefile") || ends.iter().any(|end| name.ends_with(end))
}

/// What a Makefile does.
struct Read {
    /// It has to be read with its usual options only.
    needs_usual: bool,
    /// The value of the option that is the most different, in this case.
    choice: Rc<str>,
    /// See [`Evaluator::growth`].
    growth: HashMap<Box<str>, usize>,
    included: HashSet<Box<str>>,
    missing: HashSet<Box<str>>,
    not_included: HashSet<Box<str>>,
    linked: Vec<Rc<str>>,
    done: Done,
    exported: Vec<Given>,
    refused: When,
    not_read: Vec<NotRead>,
}

/// What the Makefiles of a project compile.
#[derive(Default)]
pub(crate) struct Found {
    /// Each one has only one file.
    pub compiled: Vec<Compile>,
    pub products: Vec<Product>,
    pub targets: Vec<Target>,
    /// The configurations that each Makefile refuses.
    pub refused: Vec<(Rc<str>, Condition)>,
    pub not_read: Vec<NotRead>,
    /// See [`crate::Build::choice`].
    pub choice: Option<Box<str>>,
}

impl Found {
    /// Adds what the files of another tool make.
    pub fn join(&mut self, mut other: Self) {
        self.compiled.append(&mut other.compiled);
        self.products.append(&mut other.products);
        self.products
            .sort_by(|one, other| one.path.cmp(&other.path));
        self.refused.append(&mut other.refused);
        self.not_read.append(&mut other.not_read);
    }
}

/// `wants_targets` is for [`Found::targets`].
/// `chosen` is for [`crate::Build::read_chosen`].
pub(crate) fn read(
    conditions: &mut Conditions,
    files: &Files,
    wants_targets: bool,
    chosen: &[(Box<str>, Box<str>)],
) -> Found {
    let mut too_big = TooBig {
        chosen: chosen.to_vec(),
        ..TooBig::default()
    };
    loop {
        match read_without(conditions, files, wants_targets, &too_big) {
            Ok(mut found) => {
                found.choice = too_big.choice;
                return found;
            }
            Err(file) => {
                let text = files.text(&file).unwrap_or_default();
                too_big.add(file, &text);
                too_big.choice = most_different(files);
            }
        }
        // Everything is read again without it: nothing stays of these conditions.
        *conditions = conditions.with_same_names();
    }
}

/// The option that the most Makefiles set in their own way: `BOARD`, for `BOARD ?= native` here and `BOARD ?= uno` there.
fn most_different(files: &Files) -> Option<Box<str>> {
    let mut values: BTreeMap<Box<str>, BTreeSet<Box<str>>> = BTreeMap::new();
    for path in files.paths().filter(|path| is_makefile(path)) {
        let text = files.text(path).unwrap_or_default();
        for found in text.lines().filter_map(evaluator::assignment) {
            let is_name = !found.value.is_empty() && !found.value.contains(['$', '/', ' ']);
            if found.how == evaluator::Assign::Default && is_name {
                let known = values.entry(found.name.into()).or_default();
                known.insert(found.value.into());
            }
        }
    }
    let values = values
        .into_iter()
        .map(|(name, values)| (values.len(), name));
    let most = values.filter(|(count, _)| *count > 1).max();
    most.map(|(_, name)| name)
}

/// Reads them without some shared files. The error is another one that has to be left out: a Makefile takes all the memory because
/// of it, and the others would not be read.
fn read_without(
    conditions: &mut Conditions,
    files: &Files,
    wants_targets: bool,
    too_big: &TooBig,
) -> Result<Found, Box<str>> {
    let too_big = Rc::new(too_big.clone());
    let root = conditions.unknown(Unknown::Text("the folder of the project".into()));
    let mut all = Makefiles::new(conditions, files, root, Links::default(), wants_targets);
    all.too_big = too_big.clone();
    all.read_all();
    if let Some(file) = all.new_too_big() {
        return Err(file);
    }
    let missing = std::mem::take(&mut all.missing);
    let makers = all.link_makers(&missing);
    let scripts = all.scripts_with_links();
    if makers.is_empty() && scripts.is_empty() {
        return Ok(all.finish());
    }
    let list = find_links(all.conditions, files, root, &makers, &scripts);
    let links = Links::new(all.conditions, files, list);
    let mut missing = missing.iter();
    if !missing.any(|path| !links.follow(all.conditions, files, path).is_empty()) {
        return Ok(all.finish());
    }
    drop(all);
    let mut all = Makefiles::new(conditions, files, root, links, wants_targets);
    all.too_big = too_big;
    all.read_all();
    Ok(all.finish())
}

/// The links that some Makefiles and some scripts create. A link can lead to the file that says how to create another one, so
/// they are read until nothing new is found.
fn find_links(
    conditions: &mut Conditions,
    files: &Files,
    root: UnknownId,
    makers: &HashSet<Rc<str>>,
    scripts: &[Rc<str>],
) -> Vec<Link> {
    // Their conditions are not kept: they would take a lot of memory for nothing.
    let mut own = conditions.with_same_names();
    let mut list: Vec<Link> = Vec::new();
    let add = |list: &mut Vec<Link>, found: Vec<Link>| {
        let before = list.len();
        for link in found {
            if !list.contains(&link) {
                list.push(link);
            }
        }
        list.len() > before
    };
    let mut reader = Makefiles::new(&mut own, files, root, Links::default(), false);
    for path in scripts {
        let found = reader.links_of_script(path);
        add(&mut list, found);
    }
    drop(reader);
    for _ in 0..MAX_ROUNDS {
        let links = Links::new(&mut own, files, list.clone());
        let mut reader = Makefiles::new(&mut own, files, root, links, false);
        reader.only = Some(makers.clone());
        reader.read_all();
        let found = std::mem::take(&mut reader.found_links);
        if !add(&mut list, found) {
            break;
        }
    }
    conditions.add_names_of(&own);
    list
}

impl<'p, 'c> Makefiles<'p, 'c> {
    fn new(
        conditions: &'p mut Conditions<'c>,
        files: &'p Files<'p>,
        root: UnknownId,
        links: Links,
        wants_targets: bool,
    ) -> Self {
        Self {
            conditions,
            files,
            root,
            links: Rc::new(links),
            found_links: Vec::new(),
            missing: HashSet::default(),
            not_included: HashSet::default(),
            only: None,
            too_big: Rc::default(),
            growth: None,
            starts: Vec::new(),
            not_read: Vec::new(),
            names_read: Rc::default(),
            configured: HashMap::default(),
            included: HashSet::default(),
            targets: Vec::new(),
            known: HashMap::default(),
            with_targets: wants_targets.then(HashSet::default),
        }
    }

    fn read_all(&mut self) {
        let all = self;
        all.find();
        let mut next = 0;
        let mut has_tried = false;
        while next < all.starts.len() {
            if all.conditions.are_many() {
                all.leave_rest(next);
                break;
            }
            if !all.is_part(next) {
                all.read(next);
            }
            next += 1;
            if next == all.starts.len() && !has_tried {
                has_tried = true;
                all.try_build_folders();
            }
        }
        all.conditions.end_lines();
    }

    /// The shared file that makes one Makefile take most of the memory, when there is not enough left for the others.
    fn new_too_big(&self) -> Option<Box<str>> {
        if !self.conditions.are_many() || self.too_big.files.len() >= MOST_TOO_BIG {
            return None;
        }
        let (most, growth) = self.growth.as_ref()?;
        // Without it, the others would still not have enough.
        if most * 2 < self.conditions.size() {
            return None;
        }
        // Of those that have nearly all of it, the most outside: what is in it would be too big too. But not a file that only a few
        // Makefiles need, around the one that all of them include: `Makefile.include`.
        let files = growth.iter().filter(|(_, grown)| **grown * 5 >= most * 4);
        let mut files: Vec<_> = files.collect();
        files.sort_by(|one, other| (other.1, one.0).cmp(&(one.1, other.0)));
        let mut files = files
            .into_iter()
            .map(|(file, _)| (file, self.users_of(file)));
        let first = files.next()?;
        let (file, _) = files.fold(first, |best, other| match other.1 > best.1 * 4 {
            true => other,
            false => best,
        });
        Some(file.clone())
    }

    /// How many Makefiles include a file, from its name.
    fn users_of(&self, file: &str) -> usize {
        let name = file.rsplit('/').next().unwrap_or(file);
        let is_include = |line: &str| {
            let mut words = line.split_whitespace();
            matches!(words.next(), Some("include" | "-include" | "sinclude"))
                && words.any(|word| word.rsplit('/').next() == Some(name))
        };
        let texts = self.files.paths().filter(|path| is_makefile(path));
        let texts = texts.filter_map(|path| self.files.text(path));
        texts.filter(|text| text.lines().any(is_include)).count()
    }

    /// The Makefiles with a rule that makes a missing file, or a folder around it, with a command that can create a link.
    fn link_makers(&self, missing: &HashSet<Box<str>>) -> HashSet<Rc<str>> {
        let can_be = |place: &str| {
            missing.iter().any(|path| {
                let mut names = path.split('/');
                place.split('/').all(|wanted| {
                    names.next().is_some_and(|name| {
                        wanted == name
                            || (has_unknown(wanted) || has_unknown(name))
                                && can_be_same(wanted, name)
                    })
                })
            })
        };
        let makers = self.starts.iter().filter(|start| {
            let mut places = start.linked.iter();
            places.any(|place| can_be(place))
        });
        makers.map(|start| start.file.clone()).collect()
    }

    /// The scripts that can make a file that the Makefiles include, when nothing starts them: `./configure.sh board`.
    fn scripts_with_links(&self) -> Vec<Rc<str>> {
        let names = self.not_included.iter();
        let names = names.map(|path| path.rsplit('/').next().unwrap_or(path));
        let names: HashSet<&str> = names.filter(|name| !has_unknown(name)).collect();
        if names.is_empty() {
            return Vec::new();
        }
        let scripts = self.files.paths().filter(|path| {
            script::is_script(path) && {
                let text = self.files.text(path).unwrap_or_default();
                let mut links = text.lines().filter(|line| line.contains("ln -"));
                links.next().is_some() && names.iter().any(|name| text.contains(name))
            }
        });
        scripts.map(Rc::from).collect()
    }

    fn links_of_script(&mut self, path: &str) -> Vec<Link> {
        let mut all = Evaluator::new(self.conditions, self.files, "", path, self.root);
        let (mut known, mut done) = (Known::default(), Done::default());
        for ran in script::read(&mut all, path) {
            commands::read(&mut all, ran, &mut known, &mut done);
        }
        done.links
    }
}

/// What is the same for all the Makefiles.
struct Shared {
    root: UnknownId,
    names_read: Rc<NamesRead>,
    links: Rc<Links>,
    too_big: Rc<TooBig>,
}

/// A Makefile that is already read, and what it was started with.
struct KnownStart {
    variables: Vec<Given>,
    environment: Vec<Given>,
    is_usual: bool,
    configured_from: Option<Rc<str>>,
    saved: Saved,
}

struct Makefiles<'p, 'c> {
    conditions: &'p mut Conditions<'c>,
    files: &'p Files<'p>,
    root: UnknownId,
    /// The links that the build creates, from the readings before this one.
    links: Rc<Links>,
    found_links: Vec<Link>,
    /// What is asked and not in the project.
    missing: HashSet<Box<str>>,
    not_included: HashSet<Box<str>>,
    /// When only some Makefiles are read, with the scripts that they start.
    only: Option<HashSet<Rc<str>>>,
    /// The files that are not read, because their conditions take too much memory.
    too_big: Rc<TooBig>,
    /// For the Makefile whose conditions grow the most: how much, and how much with each file that it includes.
    growth: Option<(usize, HashMap<Box<str>, usize>)>,
    starts: Vec<Start>,
    not_read: Vec<NotRead>,
    /// The names of the variables that they read.
    names_read: Rc<NamesRead>,
    /// The folders where `../configure` writes the Makefiles, and the folder of this one.
    configured: HashMap<Rc<str>, Rc<str>>,
    /// The files that those that were read include.
    included: HashSet<Box<str>>,
    targets: Vec<Target>,
    /// What was read of each Makefile, by its file and its folder: a project often starts the same one for many targets.
    known: HashMap<(Rc<str>, Rc<str>), Vec<KnownStart>>,
    /// The Makefiles whose targets are known. `None` when nobody wants them.
    with_targets: Option<HashSet<Rc<str>>>,
}

impl<'c> Makefiles<'_, 'c> {
    /// Each Makefile is read from its own folder: the first one can start the others from a script.
    fn find(&mut self) {
        let mut known = HashSet::default();
        for name in NAMES {
            for path in self.files.paths() {
                let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
                // Automake makes a `Makefile` beside its file: another one is for something else.
                let is_first = file == name && known.insert(folder);
                if is_first || file == name && name == automake::NAME {
                    self.starts.push(Start {
                        folder: folder.into(),
                        file: path.into(),
                        ..Start::default()
                    });
                }
            }
        }
        // The build often starts with one: `build.sh`. Those of the other folders only count when something starts them.
        let scripts = self.files.paths();
        let scripts = scripts.filter(|path| !path.contains('/') && script::is_script(path));
        self.starts.extend(scripts.map(|path| Start {
            file: path.into(),
            ..Start::default()
        }));
        self.starts.sort_by(|one, other| one.file.cmp(&other.file));
        let texts = self.files.paths().filter(|path| is_makefile(path));
        let mut names = BTreeSet::new();
        // Whether each one is the folder of the project: never when one Makefile says something else.
        let mut of_project: BTreeMap<Box<str>, bool> = BTreeMap::new();
        for path in texts {
            let Some(text) = self.files.text(path) else {
                continue;
            };
            names.extend(evaluator::names_read(&text).map(Box::from));
            for (name, inside) in evaluator::proofs(&text) {
                let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                let is_there = |folder| {
                    let path = crate::files::joined(folder, inside);
                    path.is_some_and(|path| self.files.has(&path))
                };
                let is_top = is_there("");
                if is_top || is_there(folder) {
                    *of_project.entry(name.into()).or_insert(true) &= is_top;
                }
            }
        }
        let of_project = of_project.into_iter().filter(|(_, is_top)| *is_top);
        let of_project = of_project.map(|(name, _)| name).collect();
        self.names_read = Rc::new(NamesRead::new(names, of_project));
        self.leave_kbuild();
        if let Some(only) = &self.only {
            self.starts.retain(|start| only.contains(&start.file));
        }
        let given = self
            .conditions
            .configuration()
            .map(Configuration::command_line);
        for (name, value) in given.into_iter().flatten() {
            for start in &mut self.starts {
                start.variables.push(Given {
                    name: name.as_str().into(),
                    when: When::ALWAYS,
                    value: Text::literal(value.as_str()),
                });
            }
        }
    }

    /// The conditions already take too much memory. What was read stays.
    fn leave_rest(&mut self, next: usize) {
        let left = self
            .starts
            .drain(next..)
            .filter(|start| start.from.is_empty());
        let files: Vec<_> = left.map(|start| start.file).collect();
        let Some(first) = files.first() else {
            return;
        };
        self.not_read.push(NotRead {
            place: Place {
                file: (&**first).into(),
                line: 0,
            },
            reason: format!(
                "this Makefile and {} others: there are too many options",
                files.len() - 1
            ),
        });
    }

    /// Kbuild is another tool, written with Make: it is read apart.
    fn leave_kbuild(&mut self) {
        let scripts = self.files.paths().filter_map(|path| {
            let folder = path.strip_suffix("scripts/Makefile.build")?;
            (folder.is_empty() || folder.ends_with('/')).then_some(folder)
        });
        for folder in scripts {
            let count = self.starts.len();
            self.starts.retain(|start| !start.file.starts_with(folder));
            let count = count - self.starts.len();
            self.not_read.push(NotRead {
                place: Place {
                    file: format!("{folder}scripts/Makefile.build").into(),
                    line: 0,
                },
                reason: format!("{count} Makefiles of Kbuild, which is not read yet"),
            });
        }
    }

    /// Whether another Makefile includes this one, and nothing starts it: `tests/Makefile` in FFmpeg.
    fn is_part(&self, number: usize) -> bool {
        let start = &self.starts[number];
        start.targets.is_none() && start.limit.is_none() && self.included.contains(&*start.file)
    }

    fn read(&mut self, number: usize) {
        self.starts[number].is_read = true;
        let size = self.conditions.size();
        let Read {
            needs_usual,
            choice,
            growth,
            included,
            missing,
            not_included,
            linked,
            mut done,
            exported,
            refused,
            mut not_read,
        } = self.read_from(number);
        if needs_usual {
            // `make -C tests/a clean`: this Makefile is also read alone, with its usual options.
            let start = &self.starts[number];
            let is_alone = |other: &Start| {
                other.targets.is_none() && other.file == start.file && other.folder == start.folder
            };
            if start.targets.is_some() && self.starts.iter().any(is_alone) {
                return;
            }
            self.starts[number].usual = Some("".into());
            for (name, value) in &self.too_big.chosen {
                self.starts[number].variables.push(Given {
                    name: (**name).into(),
                    when: When::ALWAYS,
                    value: Text::literal(&**value),
                });
            }
            return self.read(number);
        }
        if self.starts[number].usual.is_some() && self.starts[number].from.is_empty() {
            self.starts[number].usual = Some(choice.clone());
            let limit = self.when_usual(&choice);
            done.limit(self.conditions, limit);
        }
        let grown = self.conditions.size() - size;
        if self.growth.as_ref().is_none_or(|(most, _)| *most < grown) {
            self.growth = Some((grown, growth));
        }
        self.included.extend(included);
        self.missing.extend(missing);
        self.not_included.extend(not_included);
        self.found_links.append(&mut done.links);
        if let Some(limit) = self.starts[number].limit {
            // The rest is already known from its own folder. Without any file, it is not the right one.
            let compiled = done.when_compiled(self.conditions);
            let limit = self.conditions.and(limit, compiled);
            done.limit(self.conditions, limit);
        } else {
            self.not_read.append(&mut not_read);
        }
        for found in &mut done.makes {
            // The variables of the command line are also given to the Makefiles started from this one.
            for given in &self.starts[number].variables {
                if !found.variables.iter().any(|other| other.name == given.name) {
                    found.variables.push(given.clone());
                }
            }
        }
        for (folder, source) in done.configured.drain(..) {
            self.configured.insert(folder.into(), source.into());
        }
        for found in done.makes {
            // A script that starts itself, with other arguments, does nothing new.
            if let Some(file) = found.file.as_deref().filter(|file| script::is_script(file)) {
                let same = self.starts.iter().filter(|start| *start.file == *file);
                if *file == *self.starts[number].file || same.count() >= MOST_OF_SCRIPT {
                    continue;
                }
            } else if self.only.is_some() {
                continue;
            }
            self.start(number, found, &exported);
        }
        self.starts[number].linked = linked;
        self.starts[number].compiled = done.compiled;
        self.starts[number].steps = done.steps;
        // With its usual options, what a Makefile checks is often what the user has to install or to give.
        self.starts[number].refused = Some(match self.starts[number].usual {
            Some(_) => When::NEVER,
            None => refused,
        });
    }

    /// `cd build && make -f ../Makefile`: some Makefiles are made to be started from a build folder.
    /// They compile nothing from their own one, so they are read again from there. A script often starts
    /// them: nothing then says the name of the folder, but it changes nothing for the files.
    fn try_build_folders(&mut self) {
        for number in 0..self.starts.len() {
            let start = &self.starts[number];
            let (folder, file) = (start.folder.clone(), start.file.clone());
            let text = self.files.text(&file).unwrap_or_default();
            if script::is_script(&file)
                || start.targets.is_some()
                // It starts the Makefiles that compile its files.
                || start.usual.is_some()
                || !text.contains("..")
                || self.is_part(number)
            {
                continue;
            }
            // Where nothing is compiled.
            let valid = self.conditions.not(start.refused.unwrap_or(When::NEVER));
            let compiled = commands::when_compiled(self.conditions, &start.compiled);
            let limit = self.conditions.without(valid, compiled);
            if limit == When::NEVER {
                continue;
            }
            // Another Makefile can say the folder.
            let mut others = self.starts.iter();
            let other = others.find(|other| other.file == file && other.folder != folder);
            let folder = match (other, &*folder) {
                (Some(other), _) => other.folder.clone(),
                (None, "") => BUILD_FOLDER.into(),
                (None, folder) => format!("{folder}/{BUILD_FOLDER}").into(),
            };
            self.starts.push(Start {
                folder,
                file,
                limit: Some(limit),
                from_own: Some(number),
                ..Start::default()
            });
        }
    }

    fn shared(&self) -> Shared {
        Shared {
            root: self.root,
            names_read: self.names_read.clone(),
            links: self.links.clone(),
            too_big: self.too_big.clone(),
        }
    }

    /// What a Makefile or a script gets before it is read.
    fn evaluator<'e>(
        conditions: &'e mut Conditions<'c>,
        files: &'e Files<'e>,
        shared: &Shared,
        start: &Start,
    ) -> Evaluator<'e, 'c> {
        let (folder, file) = (&start.folder, &start.file);
        let mut all = Evaluator::new(conditions, files, folder, file, shared.root);
        all.names_read = shared.names_read.clone();
        all.links = shared.links.clone();
        all.too_big = shared.too_big.clone();
        all.is_usual = start.usual.is_some();
        all.read(include_str!("usual.mk"), 1, When::ALWAYS);
        all.end_of_usual();
        let current = Text::literal(all.absolute(folder));
        all.variables
            .insert("CURDIR".into(), Variable::done(current));
        for given in &start.environment {
            all.give(given, false);
            // Make gives it to those that it starts too.
            all.export(&given.name, given.when);
        }
        for given in &start.variables {
            all.give(given, true);
        }
        all
    }

    fn read_script(&mut self, number: usize) -> Read {
        let file = self.starts[number].file.clone();
        let (shared, start) = (self.shared(), &self.starts[number]);
        let mut all = Self::evaluator(self.conditions, self.files, &shared, start);
        let mut done = Done::default();
        let mut known = Known::default();
        for ran in script::read(&mut all, &file) {
            commands::read(&mut all, ran, &mut known, &mut done);
        }
        Read {
            exported: all.environment(),
            needs_usual: false,
            choice: "".into(),
            growth: HashMap::default(),
            included: std::mem::take(&mut all.included),
            missing: std::mem::take(&mut all.missing),
            not_included: std::mem::take(&mut all.not_included),
            linked: Vec::new(),
            done,
            refused: When::NEVER,
            not_read: std::mem::take(&mut all.not_read),
        }
    }

    /// Reads a Makefile, from the folder where it is started.
    fn read_from(&mut self, number: usize) -> Read {
        let start = &self.starts[number];
        let (folder, file) = (start.folder.clone(), start.file.clone());
        if script::is_script(&file) {
            return self.read_script(number);
        }
        let shared = self.shared();
        let configured_from = self.configured.get(&folder).cloned();
        let key = (file.clone(), folder.clone());
        let is_same = |known: &&KnownStart| {
            known.is_usual == start.usual.is_some()
                && known.configured_from == configured_from
                && known.variables == start.variables
                && known.environment == start.environment
        };
        let same = self.known.entry(key).or_default();
        let mut all = match same.iter().find(is_same) {
            Some(known) => Evaluator::saved(self.conditions, self.files, &known.saved),
            None => {
                let mut all = Self::evaluator(self.conditions, self.files, &shared, start);
                all.configured_from = configured_from.clone();
                let source = configured_from.as_deref().unwrap_or(&folder);
                all.configured = Configured::find(all.files, source).map(Rc::new);
                all.is_automake = file.ends_with(automake::NAME);
                if all.is_automake {
                    automake::start(&mut all);
                }
                all.read_file(&file, When::ALWAYS);
                if all.is_automake {
                    automake::finish(&mut all);
                }
                automake::add_links(&mut all);
                // The one that nothing starts is read only once.
                if start.targets.is_some() {
                    same.push(KnownStart {
                        variables: start.variables.clone(),
                        environment: start.environment.clone(),
                        is_usual: start.usual.is_some(),
                        configured_from,
                        saved: all.save(),
                    });
                }
                all
            }
        };
        if let Some(known) = &mut self.with_targets
            && known.insert(file.clone())
        {
            self.targets.append(&mut targets::read(&mut all));
        }
        let targets = wanted(&mut all, start.targets.as_deref());
        // What a rule gives to its commands isn't exported.
        let is_usual = all.is_usual;
        let mut exported = match is_usual {
            true => Vec::new(),
            false => all.environment(),
        };
        let mut walk = Walk::new(&mut all);
        for target in targets {
            walk.target(&target.text, target.when, 0);
        }
        let ran = std::mem::take(&mut walk.found);
        let mut done = Done::default();
        let mut known = Known::default();
        for ran in ran {
            commands::read(&mut all, ran, &mut known, &mut done);
        }
        if is_usual && !done.makes.is_empty() {
            exported = all.environment();
        }
        let included = std::mem::take(&mut all.included);
        let choice = self.too_big.choice.as_ref();
        let choice = choice.and_then(|name| all.value(name, When::ALWAYS).always());
        Read {
            needs_usual: all.needs_usual,
            choice: choice.unwrap_or_default().trim().into(),
            growth: std::mem::take(&mut all.growth),
            included,
            missing: std::mem::take(&mut all.missing),
            not_included: std::mem::take(&mut all.not_included),
            linked: all.linked_targets(),
            done,
            exported,
            refused: all.refused,
            not_read: std::mem::take(&mut all.not_read),
        }
    }

    /// When only the usual options of a Makefile are there: `BOARD = native`, that it says itself, or no `BOARD` at all.
    fn when_usual(&mut self, value: &str) -> When {
        let Some(name) = self.too_big.choice.clone().filter(|_| !value.is_empty()) else {
            let test = Test::Other("make has no option".into());
            return self.conditions.test(test);
        };
        let option = self.conditions.unknown(Unknown::Option(name));
        self.conditions.is(option, value)
    }

    /// Adds a Makefile that another one starts.
    fn start(&mut self, from: usize, found: SubMake, environment: &[Given]) {
        let folder = &*found.folder;
        let inside = |name: &str| match folder {
            "" => name.to_owned(),
            _ => format!("{folder}/{name}"),
        };
        let usual = || {
            NAMES
                .iter()
                .map(|name| inside(name))
                .find(|path| self.files.has(path))
        };
        let file = found.file.clone().filter(|file| self.files.has(file));
        // `../configure` writes it: its text is the one of `../Makefile.in`.
        let configured = || {
            let source = self.configured.get(folder)?;
            let names = NAMES.iter().map(|name| match &**source {
                "" => (*name).to_owned(),
                source => format!("{source}/{name}"),
            });
            names.into_iter().find(|path| self.files.has(path))
        };
        let Some(file) = file.or_else(usual).or_else(configured) else {
            return;
        };
        let around = &self.starts[from];
        let (usual, own_folder) = (around.usual.clone(), around.folder.clone());
        // `$(MAKE) CFLAGS=-g` in its own folder: another way to start the same thing.
        if *around.file == *file && *around.folder == *folder {
            return;
        }
        // With its usual options, an application often starts itself for something else, `make flash`, or the same tools as the others.
        if usual.is_some() {
            let is_script = script::is_script(&file);
            let is_known = |start: &Start| {
                *start.file == *file
                    && start.usual.is_some()
                    && (is_script || *start.folder == *folder && start.targets.is_none())
            };
            if self.starts.iter().any(is_known) {
                return;
            }
            // `make -C sys`, then `make -C sys clean`: what it does without any target says the most.
            let is_same = |start: &Start| {
                *start.file == *file && *start.folder == *folder && start.usual == usual
            };
            if let Some(number) = self.starts.iter().position(is_same) {
                let is_read = self.starts[number].is_read;
                let known = &mut self.starts[number];
                if found.targets.is_empty() && !is_read {
                    known.targets = Some(Vec::new());
                }
                if known.targets.as_ref().is_some_and(Vec::is_empty) || !found.targets.is_empty() {
                    known.from.push((from, found.when));
                    return;
                }
            }
        }
        let mut variables: Vec<Given> = Vec::new();
        for given in found.variables {
            match variables.iter_mut().find(|other| other.name == given.name) {
                Some(known) => {
                    known.when = self.conditions.or(known.when, given.when);
                    known.value.append(given.value);
                }
                None => variables.push(given),
            }
        }
        variables.sort_by(|one, other| one.name.cmp(&other.name));
        let mut environment: Vec<_> = environment.to_vec();
        for given in found.environment {
            environment.retain(|other| other.name != given.name);
            environment.push(given);
        }
        environment.sort_by(|one, other| one.name.cmp(&other.name));
        // With its usual options, each application gives its own values to the parts that they share: the first one is enough.
        let is_shared = usual.is_some() && *own_folder != *folder;
        let same = self.starts.iter().position(|start| {
            *start.folder == *folder
                && *start.file == *file
                && start.targets.as_ref() == Some(&found.targets)
                && start.usual == usual
                && (is_shared || start.variables == variables && start.environment == environment)
        });
        let number = same.unwrap_or_else(|| {
            self.starts.push(Start {
                folder: folder.into(),
                file: file.as_str().into(),
                variables,
                environment,
                targets: Some(found.targets),
                usual,
                ..Start::default()
            });
            self.starts.len() - 1
        });
        if self.starts.len() <= MAX_STARTS {
            self.starts[number].from.push((from, found.when));
        } else {
            self.starts.truncate(MAX_STARTS);
        }
    }

    /// Puts together what all of them compile.
    fn finish(self) -> Found {
        let conditions = self.conditions;
        // When each one is started. They can start each other in a circle.
        let mut whens: Vec<_> = self
            .starts
            .iter()
            .map(|start| start.targets.is_none())
            .collect();
        let mut whens: Vec<_> = whens
            .drain(..)
            .map(|is_first| if is_first { When::ALWAYS } else { When::NEVER })
            .collect();
        let mut has_changed = true;
        while has_changed {
            has_changed = false;
            for (number, start) in self.starts.iter().enumerate() {
                for &(from, when) in &start.from {
                    let when = conditions.and(whens[from], when);
                    let when = conditions.or(whens[number], when);
                    has_changed |= when != whens[number];
                    whens[number] = when;
                }
            }
        }
        // When a Makefile compiles each file because another one starts it: this one gives the right
        // options, and reading the Makefile alone says nothing more.
        let mut known: HashMap<(Rc<str>, Rc<str>), When> = HashMap::default();
        for (start, &around) in self.starts.iter().zip(&whens) {
            // A script is only one way to start it.
            let mut from = start.from.iter();
            if from.all(|&(from, _)| script::is_script(&self.starts[from].file)) {
                continue;
            }
            for one in &start.compiled {
                let when = conditions.and(one.when, around);
                for file in &one.files {
                    let when = conditions.and(when, file.when);
                    let place = (start.file.clone(), file.text.clone());
                    let known = known.entry(place).or_insert(When::NEVER);
                    *known = conditions.or(*known, when);
                }
            }
            for step in &start.steps {
                let when = conditions.and(step.when, around);
                for output in &step.outputs {
                    let when = conditions.and(when, output.when);
                    let place = (start.file.clone(), output.text.clone());
                    let known = known.entry(place).or_insert(When::NEVER);
                    *known = conditions.or(*known, when);
                }
            }
        }
        // Where a build folder is the right one, its own folder gives programs without any file.
        let mut moved: HashMap<usize, When> = HashMap::default();
        for start in &self.starts {
            if let Some(own) = start.from_own {
                moved.insert(own, commands::when_compiled(conditions, &start.compiled));
            }
        }
        let mut compiled = Ways::default();
        let mut steps = Steps::default();
        let mut refused = Vec::new();
        for (number, (start, around)) in self.starts.into_iter().zip(whens).enumerate() {
            let is_first = start.targets.is_none();
            let not_valid = start.refused.unwrap_or(When::NEVER);
            let moved = moved.get(&number).copied().unwrap_or(When::NEVER);
            if is_first && start.from_own.is_none() && not_valid != When::NEVER {
                refused.push((start.file.clone(), conditions.describe(not_valid)));
            }
            let valid = conditions.not(not_valid);
            if valid == When::NEVER {
                continue;
            }
            for step in &start.steps {
                let inputs = step.inputs.clone().into();
                let when = conditions.and(step.when, around);
                let when = conditions.without(when, moved);
                for output in &step.outputs {
                    let mut when = conditions.and(when, output.when);
                    let place = (start.file.clone(), output.text.clone());
                    if is_first && let Some(&known) = known.get(&place) {
                        when = conditions.without(when, known);
                    }
                    when = conditions.simplify(when, valid);
                    if when != When::NEVER {
                        steps.add(conditions, &output.text, when, step, &inputs);
                    }
                }
            }
            for one in start.compiled {
                for file in &one.files {
                    let mut one = one.for_file(conditions, file, around);
                    if is_first
                        && let Some(&known) = known.get(&(start.file.clone(), file.text.clone()))
                    {
                        one.when = conditions.without(one.when, known);
                    }
                    one.simplify(conditions, valid);
                    if one.when != When::NEVER {
                        compiled.add(conditions, one);
                    }
                }
            }
        }
        let products = steps.products(conditions, self.files);
        let mut not_read = self.not_read;
        not_read.extend(self.too_big.files.iter().map(|file| NotRead {
            place: Place {
                file: file.clone(),
                line: 0,
            },
            reason: "too many options: the Makefiles that include it are read without it".into(),
        }));
        not_read.sort();
        not_read.dedup();
        Found {
            compiled: compiled.list,
            products,
            targets: self.targets,
            refused,
            not_read,
            choice: None,
        }
    }
}

/// The ways to compile each file, without repeating one.
#[derive(Default)]
pub(crate) struct Ways {
    pub list: Vec<Compile>,
    of_file: HashMap<Rc<str>, Vec<usize>>,
}

impl Ways {
    pub fn add(&mut self, conditions: &mut Conditions, one: Compile) {
        let known = self.of_file.entry(one.files[0].text.clone()).or_default();
        for &at in known.iter() {
            if self.list[at].join(conditions, &one) {
                return;
            }
        }
        known.push(self.list.len());
        self.list.push(one);
    }
}

/// The targets to make: all of them, those that are asked, or the first one of the Makefile.
fn wanted(all: &mut Evaluator, asked: Option<&[Word]>) -> Vec<Word> {
    let Some(asked) = asked else {
        return all.rules.targets().cloned().collect();
    };
    if asked.is_empty() {
        let mut left = When::ALWAYS;
        let mut found = Vec::new();
        for target in all.rules.first.clone() {
            let when = all.conditions.and(left, target.when);
            left = all.conditions.without(left, target.when);
            if when != When::NEVER {
                found.push(Word::new(when, target.text));
            }
        }
        return found;
    }
    let mut found = Vec::new();
    for target in asked {
        let is_known = all.rules.is_target(&target.text);
        let is_like = |all: &mut Evaluator, other: &Word| {
            // `lib/lib$(NAME).a` can be `lib/liba.a`.
            has_unknown(&other.text)
                && are_same(all.conditions, &other.text, &target.text) != When::NEVER
        };
        if is_known {
            found.push(target.clone());
            continue;
        }
        let others: Vec<_> = all.rules.targets().cloned().collect();
        let others: Vec<_> = others
            .into_iter()
            .filter(|other| is_like(all, other))
            .collect();
        if others.is_empty() {
            found.push(target.clone());
        }
        for other in others {
            let when = all.conditions.and(other.when, target.when);
            found.push(Word::new(when, other.text));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is compiled when `big.mk` takes too much memory: `a.c when BOARD = uno: src/uno`.
    fn without_big(files: &[(&str, &str)], chosen: &[(&str, &str)]) -> (Vec<String>, Found) {
        let read = |path: &str| {
            let mut files = files.iter();
            let found = files.find(|(other, _)| *other == path);
            found.map(|(_, text)| (*text).to_owned())
        };
        let list = Files::new(files.iter().map(|(path, _)| *path), &read);
        let mut conditions = Conditions::new(None);
        let chosen = chosen.iter();
        let mut too_big = TooBig {
            chosen: chosen
                .map(|&(name, value)| (name.into(), value.into()))
                .collect(),
            ..TooBig::default()
        };
        too_big.add("big.mk".into(), &read("big.mk").expect("it is there"));
        too_big.choice = most_different(&list);
        let found = read_without(&mut conditions, &list, false, &too_big);
        let found = found.expect("nothing else is too big");
        let shown = found.compiled.iter().map(|one| {
            let folders = one.folders.iter().map(|folder| &*folder.text);
            let folders: Vec<&str> = folders.collect();
            let mut text = one.files[0].text.to_string();
            if one.when != When::ALWAYS {
                text += &format!(" when {}", conditions.describe(one.when));
            }
            format!("{text}: {}", folders.join(" "))
        });
        let mut shown: Vec<String> = shown.collect();
        shown.sort();
        (shown, found)
    }

    /// Two applications with their own usual board, and a file that would read all the boards. It starts what compiles them, and
    /// a part that they share, two Makefiles further.
    const BOARDS: &[(&str, &str)] = &[
        ("one/Makefile", "BOARD ?= uno\ninclude ../big.mk\n"),
        ("one/main.c", ""),
        ("two/Makefile", "BOARD ?= due\ninclude ../big.mk\n"),
        ("two/main.c", ""),
        (
            "big.mk",
            "export INCLUDES = -Iboards/$(BOARD)\nall:\n\tPARTS=\"core\" \"$(MAKE)\" -C $(CURDIR) -f ../app.mk\n",
        ),
        (
            "app.mk",
            "all: main.o\n\t$(MAKE) -C ../$(PARTS)\nmain.o: main.c\n\tcc $(INCLUDES) -c main.c\n",
        ),
        (
            "core/Makefile",
            "core.o: core.c\n\tcc $(INCLUDES) -c core.c\n",
        ),
        ("core/core.c", ""),
    ];

    #[test]
    fn usual_board_of_each_application() {
        let (shown, found) = without_big(BOARDS, &[]);
        let own = |shown: &&String| !shown.starts_with("core") && !shown.ends_with(": ");
        let own: Vec<_> = shown.iter().filter(own).collect();
        assert_eq!(
            own,
            [
                "one/main.c when BOARD = uno: boards/uno",
                "two/main.c when BOARD = due: boards/due",
            ]
        );
        let core = shown.iter().filter(|one| one.starts_with("core/core.c"));
        let core: String = core.cloned().collect();
        assert!(
            core.contains("boards/uno") && core.contains("boards/due"),
            "{core}"
        );
        assert_eq!(&*found.not_read[0].place.file, "big.mk");
    }

    #[test]
    fn chosen_board() {
        let (shown, _) = without_big(BOARDS, &[("BOARD", "mega")]);
        let mains = shown.iter().filter(|one| one.contains("main.c when"));
        let mains: Vec<_> = mains.collect();
        assert_eq!(
            mains,
            [
                "one/main.c when BOARD = mega: boards/mega",
                "two/main.c when BOARD = mega: boards/mega",
            ]
        );
    }

    /// A part that is read alone needs what the file that is left out gives: nobody knows the folders of its headers.
    #[test]
    fn part_read_alone() {
        let files = [
            ("Makefile", "a.o: a.c\n\tcc $(FLAGS) $(OTHER) -c a.c\n"),
            ("a.c", ""),
            ("big.mk", "export FLAGS += -Iinclude\n"),
        ];
        let (shown, found) = without_big(&files, &[]);
        assert_eq!(shown, ["a.c: "]);
        assert_eq!(found.compiled[0].unknown.len(), 3);
    }
}
