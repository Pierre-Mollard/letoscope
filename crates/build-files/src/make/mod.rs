//! Reads Makefiles. What is only true for a tool built on Make, such as Kbuild, has no place here.

mod automake;
mod commands;
pub(crate) mod evaluator;
mod functions;
mod inherited;
mod lines;
mod products;
mod python;
pub(crate) mod rules;
pub(crate) mod script;
pub(crate) mod shell;
pub(crate) mod targets;
pub(crate) mod template;
pub(crate) mod variables;
mod walk;

use std::collections::BTreeSet;
use std::rc::Rc;

use automake::Configured;
pub(crate) use commands::{
    Compile, FolderOption, MacroOption, WITH_VALUE, add_option, folder_kind, is_source, options,
};
use commands::{Done, Known, SubMake};
pub(crate) use evaluator::relative;
use evaluator::{Evaluator, Given, NamesRead};
pub(crate) use products::Product;
use products::{Step, Steps};
use targets::Target;
use variables::Variable;
use walk::Walk;

use crate::conditions::{Condition, Conditions, Configuration, Unknown, UnknownId, When};
use crate::files::Files;
use crate::hash::{HashMap, HashSet};
use crate::text::{Text, Word, are_same, has_unknown};
use crate::{Compiler, Framework, NotRead, Place};

/// The names of a Makefile in a folder, the first one that Make reads first.
const NAMES: [&str; 6] = [
    "GNUmakefile",
    "makefile",
    "Makefile",
    automake::NAME,
    "Makefile.in",
    python::NAME,
];

/// Where a Makefile runs when it is made to be started from another folder than its own.
const BUILD_FOLDER: &str = "build";

/// Beyond this, the Makefiles start each other in too many different ways.
const MAX_STARTS: usize = 4000;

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
    /// The number of the same one, read from its own folder.
    from_own: Option<usize>,
}

/// Whether a file is a Makefile, or a part of one, from its name.
fn is_makefile(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ends = [".mk", ".mak", ".make"];
    name.to_ascii_lowercase().contains("makefile") || ends.iter().any(|end| name.ends_with(end))
}

/// What a Makefile does.
struct Read {
    included: HashSet<Box<str>>,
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
    pub compiler: Option<&'static Compiler>,
    pub framework: Option<&'static Framework>,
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
        self.compiler = self.compiler.or(other.compiler);
        self.framework = self.framework.or(other.framework);
    }
}

/// `wants_targets` is for [`Found::targets`].
pub(crate) fn read(conditions: &mut Conditions, files: &Files, wants_targets: bool) -> Found {
    let root = conditions.unknown(Unknown::Text("the folder of the project".into()));
    let mut all = Makefiles {
        conditions,
        files,
        root,
        starts: Vec::new(),
        not_read: Vec::new(),
        names_read: Rc::default(),
        configured: HashMap::default(),
        included: HashSet::default(),
        targets: Vec::new(),
        with_targets: wants_targets.then(HashSet::default),
    };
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
    all.finish()
}

struct Makefiles<'p, 'c> {
    conditions: &'p mut Conditions<'c>,
    files: &'p Files<'p>,
    root: UnknownId,
    starts: Vec<Start>,
    not_read: Vec<NotRead>,
    /// The names of the variables that they read.
    names_read: Rc<NamesRead>,
    /// The folders where `../configure` writes the Makefiles, and the folder of this one.
    configured: HashMap<Rc<str>, Rc<str>>,
    /// The files that those that were read include.
    included: HashSet<Box<str>>,
    targets: Vec<Target>,
    /// The Makefiles whose targets are known. `None` when nobody wants them.
    with_targets: Option<HashSet<Rc<str>>>,
}

impl Makefiles<'_, '_> {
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
        let texts = texts.filter_map(|path| self.files.text(path));
        let mut names = BTreeSet::new();
        for text in texts {
            names.extend(evaluator::names_read(&text).map(Box::from));
        }
        self.names_read = Rc::new(NamesRead::new(names));
        self.leave_kbuild();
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

    /// Linux, U-Boot and others have their own tool, written with Make: Kbuild. It isn't read yet.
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
        let Read {
            included,
            mut done,
            exported,
            refused,
            mut not_read,
        } = self.read_from(number);
        self.included.extend(included);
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
            }
            self.start(number, found, &exported);
        }
        self.starts[number].compiled = done.compiled;
        self.starts[number].steps = done.steps;
        self.starts[number].refused = Some(refused);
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

    /// Reads a Makefile, from the folder where it is started.
    fn read_from(&mut self, number: usize) -> Read {
        let start = &self.starts[number];
        let (folder, file) = (start.folder.clone(), start.file.clone());
        let mut all = Evaluator::new(self.conditions, self.files, &folder, &file, self.root);
        all.names_read = self.names_read.clone();
        all.read(include_str!("usual.mk"), 1, When::ALWAYS);
        all.end_of_usual();
        let current = Text::literal(all.absolute(&folder));
        all.variables
            .insert("CURDIR".into(), Variable::done(current));
        for given in &start.environment {
            all.give(given, false);
        }
        for given in &start.variables {
            all.give(given, true);
        }
        if script::is_script(&file) {
            let mut done = Done::default();
            let mut known = Known::default();
            for ran in script::read(&mut all, &file) {
                commands::read(&mut all, ran, &mut known, &mut done);
            }
            return Read {
                exported: all.environment(),
                included: std::mem::take(&mut all.included),
                done,
                refused: When::NEVER,
                not_read: std::mem::take(&mut all.not_read),
            };
        }
        all.configured_from = self.configured.get(&folder).cloned();
        let source = all.configured_from.clone();
        let configured = Configured::find(self.files, source.as_deref().unwrap_or(&folder));
        all.configured = configured.map(Rc::new);
        all.is_automake = file.ends_with(automake::NAME);
        if all.is_automake {
            automake::start(&mut all);
        }
        let is_python = file.ends_with(python::NAME);
        if is_python {
            python::start(&mut all);
        }
        all.read_file(&file, When::ALWAYS);
        if all.is_automake {
            automake::finish(&mut all);
        }
        if is_python {
            python::finish(&mut all);
        }
        automake::add_links(&mut all);
        if let Some(known) = &mut self.with_targets
            && known.insert(file.clone())
        {
            self.targets.append(&mut targets::read(&mut all));
        }
        let targets = wanted(&mut all, start.targets.as_deref());
        let exported = all.environment();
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
        let included = std::mem::take(&mut all.included);
        Read {
            included,
            done,
            exported,
            refused: all.refused,
            not_read: std::mem::take(&mut all.not_read),
        }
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
        // `$(MAKE) CFLAGS=-g` in its own folder: another way to start the same thing.
        if *around.file == *file && *around.folder == *folder {
            return;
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
        let environment: Vec<_> = environment.to_vec();
        let same = self.starts.iter().position(|start| {
            *start.folder == *folder
                && *start.file == *file
                && start.targets.as_ref() == Some(&found.targets)
                && start.variables == variables
                && start.environment == environment
        });
        let number = same.unwrap_or_else(|| {
            self.starts.push(Start {
                folder: folder.into(),
                file: file.as_str().into(),
                variables,
                environment,
                targets: Some(found.targets),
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
        not_read.sort();
        not_read.dedup();
        Found {
            compiled: compiled.list,
            products,
            targets: self.targets,
            refused,
            not_read,
            compiler: None,
            framework: None,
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
