//! Reads the lines of a Makefile in order, as Make does, but for all the configurations at once: both
//! sides of an `ifeq` are read, each with its condition.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ops::Bound;
use std::rc::Rc;

use super::automake::Configured;
use super::inherited::{Inherited, Names};
use super::lines::{Line, joined as joined_lines, lines};
use super::links::{Links, common};
use super::rules::{Recipe, Rule, Rules, TargetVariable};
use super::template::{Part, Template, find_outside};
use super::variables::{Body, Origin, Stored, Variable};
use crate::conditions::{Conditions, Test, Unknown, UnknownId, When};
use crate::files::{Files, joined};
use crate::hash::{HashMap, HashSet};
use crate::text::{
    Text, Word, are_same, describe, has_unknown, mark, only_unknown, text_of, unknown_of,
};
use crate::{NotRead, Place};

/// Beyond this, something calls itself.
const MAX_DEPTH: usize = 120;

/// A Makefile with more files than this includes them again and again.
const MAX_FILES: usize = 5000;

/// The variables that one line can use, with all those that they use.
const MAX_WORK: usize = 1_000_000;

/// How many files an `include` can be, through a link. With more, only what most of them say is read.
const MAX_LINKED: usize = 128;

/// How many lists can have the same start: `OBJS-yes`, `OBJS-no`...
const MAX_LISTS: usize = 64;

pub(crate) struct Evaluator<'p, 'c> {
    pub conditions: &'p mut Conditions<'c>,
    pub files: &'p Files<'p>,
    /// Where Make runs, from the folder of the project.
    pub folder: Rc<str>,
    /// The Makefile that is read.
    pub file: Box<str>,
    /// The folder of the project: nobody knows where it is.
    pub root: UnknownId,
    pub variables: HashMap<Rc<str>, Variable>,
    /// The arguments of the calls, the variables of `foreach`, and those of a target.
    pub scopes: Vec<Rc<Scope>>,
    /// When each variable comes from the command line, `make CFLAGS=-g`: the Makefile can't change it.
    given: HashMap<Rc<str>, When>,
    /// The variables that the other Makefiles started from this one can see.
    exported: HashMap<Rc<str>, When>,
    /// `export` alone: all of them, except those of `unexport`.
    exports_all: When,
    unexported: HashMap<Rc<str>, When>,
    pub rules: Rules,
    /// The configurations that `$(error)` refuses.
    pub refused: When,
    pub not_read: Vec<NotRead>,
    /// The rules that receive the next lines that start with a tab.
    open: Vec<(When, usize)>,
    pub place: Place,
    pub depth: usize,
    /// The files that include the one that is read, and itself.
    reading: Vec<Box<str>>,
    /// How many files were read.
    count: usize,
    /// The files that it includes.
    pub included: HashSet<Box<str>>,
    /// The variables whose value is being replaced: one that needs itself has none.
    expanding: Vec<Rc<str>>,
    /// How many variables were replaced for the line that is read.
    pub work: usize,
    /// In a recipe, `$(eval)` comes too late to change what is compiled.
    pub is_recipe: bool,
    /// The options that have only a few useful values in the name of a variable: `obj-$(CONFIG_A)` is
    /// then `obj-y`, `obj-m` or `obj-`. The other options are then empty in a name.
    pub in_names: Option<InNames>,
    /// The files that the build makes first, and that are supposed to be there: a command that compares their dates finds
    /// nothing.
    pub up_to_date: &'static [&'static str],
    /// The names of the variables that the Makefiles of the project read, in order.
    pub names_read: Rc<NamesRead>,
    /// The files that are missing in some configurations, for those who know which ones really count.
    pub doubts: Option<Vec<(When, NotRead)>>,
    /// The name of a variable is being replaced.
    is_name: bool,
    /// The number of the variables that the target of a recipe has, when a recipe is read. Those that come
    /// with the target, such as `$@`, are then in the second scope.
    pub recipe: Option<usize>,
    /// Whether `$@`, `$<` or another one was read.
    uses_target: Cell<bool>,
    /// How many problems were found, even those that are already reported.
    problems: usize,
    /// The folder of `./configure`, when it isn't the one where Make runs.
    pub configured_from: Option<Rc<str>>,
    /// What `configure.ac` says, when the project has one.
    pub configured: Option<Rc<Configured>>,
    /// The file is one of Automake: it has its own `if`.
    pub is_automake: bool,
    /// Where each variable of Automake gets its first value.
    pub assigned: HashMap<Rc<str>, Place>,
    /// The options that are a folder of the project: `$(SRC_PATH)`.
    sources: HashMap<UnknownId, Rc<str>>,
    /// What the targets give to those that they need, and what is read of it.
    pub inherited: Inherited,
    /// The links that the build creates.
    pub links: Rc<Links>,
    /// The files and the folders that are asked and not in the project, from its folder. A link can lead to them.
    pub missing: HashSet<Box<str>>,
    pub too_big: Rc<TooBig>,
    /// Only the usual options are read, as `make` alone does: nobody gives any. The files that are too big can then be read.
    pub is_usual: bool,
    /// One of the files that are too big was needed.
    pub needs_usual: bool,
    /// How much the conditions grow with each file that is included, those inside it too.
    pub growth: HashMap<Box<str>, usize>,
    /// The configurations where the links lead to what the `include`s need: `include chip/Make.defs` says which folders `chip` can be.
    pub linked: When,
    /// Those of an `include`.
    pub not_included: HashSet<Box<str>>,
    /// The values already found for the recipes, by name.
    values: HashMap<Rc<str>, Vec<KnownValue>>,
}

/// The value of a variable in a recipe. The variables don't change any more there, so it is the same for all
/// the targets, unless it uses the name of the target, or something else that a target gives.
#[derive(Clone)]
struct KnownValue {
    now: When,
    recipe: usize,
    read: Names,
    value: Text,
    /// How many variables it needs.
    work: usize,
}

/// The shared files that are not read, because their conditions take too much memory.
#[derive(Clone, Debug, Default)]
pub(crate) struct TooBig {
    pub files: HashSet<Box<str>>,
    /// The variables that they set. Without these files, they look like options that the user doesn't give.
    pub names: HashSet<Box<str>>,
    /// The option whose usual value is not the same in all the Makefiles: `BOARD ?= native`.
    pub choice: Option<Box<str>>,
    /// The options that the user chose, instead of the usual ones.
    pub chosen: Vec<(Box<str>, Box<str>)>,
}

impl TooBig {
    pub fn add(&mut self, path: Box<str>, text: &str) {
        let found = text.lines().filter_map(|line| assignment(line.trim()));
        self.names.extend(found.map(|found| found.name.into()));
        self.files.insert(path);
    }
}

/// See [`Evaluator::in_names`].
#[derive(Clone, Debug)]
pub(crate) struct InNames {
    /// How these options start.
    pub start: &'static str,
    /// Any other value is taken as empty.
    pub values: &'static [&'static str],
    /// The options that can only have the first one.
    pub switches: Rc<HashSet<Box<str>>>,
}

/// A variable that comes from outside of the Makefile.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Given {
    pub name: Rc<str>,
    pub when: When,
    pub value: Text,
}

/// Some variables that hide the others.
pub(crate) type Scope = HashMap<Rc<str>, Variable>;

/// An `ifeq` that is open.
struct OpenIf {
    around: When,
    /// The configurations of the previous sides.
    taken: When,
    now: When,
}

/// How a variable gets its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Assign {
    /// `=`
    Later,
    /// `:=`
    Now,
    /// `+=`
    Append,
    /// `?=`
    Default,
    /// `!=`
    Shell,
}

/// `override CFLAGS += -g`
#[derive(Clone, Debug)]
pub(crate) struct Assignment<'t> {
    pub name: &'t str,
    pub how: Assign,
    pub value: &'t str,
    pub is_override: bool,
    pub is_exported: bool,
}

/// The name of each field of an [`Evaluator`], besides what it shares with the other ones. The compiler refuses a field that is
/// forgotten.
macro_rules! saved {
    ($($field:ident: $kind:ty,)*) => {
        /// What a Makefile says once it is read, before any target is made.
        pub(crate) struct Saved {
            $($field: $kind,)*
        }

        impl<'p, 'c> Evaluator<'p, 'c> {
            pub fn save(&self) -> Saved {
                let Self { conditions: _, files: _, $($field,)* } = self;
                Saved { $($field: $field.clone(),)* }
            }

            /// The same Makefile again, without reading it.
            pub fn saved(
                conditions: &'p mut Conditions<'c>,
                files: &'p Files<'p>,
                saved: &Saved,
            ) -> Self {
                Self { conditions, files, $($field: saved.$field.clone(),)* }
            }
        }
    };
}

saved! {
    folder: Rc<str>,
    file: Box<str>,
    root: UnknownId,
    variables: HashMap<Rc<str>, Variable>,
    scopes: Vec<Rc<Scope>>,
    given: HashMap<Rc<str>, When>,
    exported: HashMap<Rc<str>, When>,
    exports_all: When,
    unexported: HashMap<Rc<str>, When>,
    rules: Rules,
    refused: When,
    not_read: Vec<NotRead>,
    open: Vec<(When, usize)>,
    place: Place,
    depth: usize,
    reading: Vec<Box<str>>,
    count: usize,
    included: HashSet<Box<str>>,
    expanding: Vec<Rc<str>>,
    work: usize,
    is_recipe: bool,
    in_names: Option<InNames>,
    up_to_date: &'static [&'static str],
    names_read: Rc<NamesRead>,
    doubts: Option<Vec<(When, NotRead)>>,
    is_name: bool,
    recipe: Option<usize>,
    uses_target: Cell<bool>,
    problems: usize,
    configured_from: Option<Rc<str>>,
    configured: Option<Rc<Configured>>,
    is_automake: bool,
    assigned: HashMap<Rc<str>, Place>,
    sources: HashMap<UnknownId, Rc<str>>,
    inherited: Inherited,
    links: Rc<Links>,
    missing: HashSet<Box<str>>,
    too_big: Rc<TooBig>,
    is_usual: bool,
    needs_usual: bool,
    growth: HashMap<Box<str>, usize>,
    linked: When,
    not_included: HashSet<Box<str>>,
    values: HashMap<Rc<str>, Vec<KnownValue>>,
}

impl<'p, 'c> Evaluator<'p, 'c> {
    pub fn new(
        conditions: &'p mut Conditions<'c>,
        files: &'p Files<'p>,
        folder: &str,
        file: &str,
        root: UnknownId,
    ) -> Self {
        Self {
            conditions,
            files,
            folder: folder.into(),
            file: file.into(),
            root,
            variables: HashMap::default(),
            scopes: Vec::new(),
            given: HashMap::default(),
            exported: HashMap::default(),
            exports_all: When::NEVER,
            unexported: HashMap::default(),
            rules: Rules::default(),
            refused: When::NEVER,
            not_read: Vec::new(),
            open: Vec::new(),
            place: Place::default(),
            depth: 0,
            reading: Vec::new(),
            count: 0,
            included: HashSet::default(),
            expanding: Vec::new(),
            work: 0,
            is_recipe: false,
            in_names: None,
            up_to_date: &[],
            names_read: Rc::default(),
            doubts: None,
            is_name: false,
            recipe: None,
            uses_target: Cell::new(false),
            problems: 0,
            configured_from: None,
            configured: None,
            is_automake: false,
            assigned: HashMap::default(),
            sources: HashMap::default(),
            inherited: Inherited::default(),
            links: Rc::default(),
            missing: HashSet::default(),
            not_included: HashSet::default(),
            linked: When::ALWAYS,
            too_big: Rc::default(),
            is_usual: false,
            needs_usual: false,
            growth: HashMap::default(),
            values: HashMap::default(),
        }
    }

    /// Reports something that can't be read without running it.
    pub fn report(&mut self, reason: impl Into<String>) {
        self.problems += 1;
        let found = NotRead {
            place: self.place.clone(),
            reason: reason.into(),
        };
        if !self.not_read.contains(&found) {
            self.not_read.push(found);
        }
    }

    /// The same for a path that is not known. When the user chooses it with an option, there is nothing
    /// to say: what the Makefiles use without this option is read.
    pub fn report_path(&mut self, reason: &str, path: &str, when: When) {
        let first = path.chars().find_map(unknown_of);
        let first = first.map(|unknown| self.conditions.get(unknown));
        if !matches!(first, Some(Unknown::Option(_))) {
            let shown = describe(self.conditions, path);
            let reason = format!("{reason}: {shown}");
            let place = self.place.clone();
            match &mut self.doubts {
                Some(doubts) => doubts.push((when, NotRead { place, reason })),
                None => self.report(reason),
            }
        }
    }

    /// Reads a file of the project.
    pub fn read_file(&mut self, path: &str, when: When) -> bool {
        let Some(text) = self.files.text(path) else {
            return false;
        };
        if !self.is_usual && self.too_big.files.contains(path) {
            self.needs_usual = true;
            self.included.insert(path.into());
            return true;
        }
        self.count += 1;
        let size = self.conditions.size();
        if self.reading.iter().any(|other| **other == *path) || self.count > MAX_FILES {
            // `include *.mk` in one of them.
            self.report(format!("a file that includes itself: {path}"));
            return true;
        }
        if !self.reading.is_empty() {
            self.included.insert(path.into());
        }
        self.reading.push(path.into());
        let is_as_written = !path.ends_with(".in") && !self.is_automake;
        let text = if !is_as_written {
            let configured = self.configured.clone();
            with_configured(self.conditions, configured.as_deref(), &text).into()
        } else {
            text
        };
        let list: Rc<str> = "MAKEFILE_LIST".into();
        let shown = relative(&self.folder, path);
        let known = self.variables.entry(list).or_default();
        known.add_space();
        known.add(when, Body::Done(shown.into()));
        known.define(self.conditions, when, true);
        let around = std::mem::replace(
            &mut self.place,
            Place {
                file: path.into(),
                line: 0,
            },
        );
        self.close_rules(when);
        match is_as_written {
            true => {
                let cut = self.files.cut(path, &text);
                self.find_sources_in(&cut.proofs());
                self.read_lines(&mut cut.lines(), false, when);
            }
            false => {
                self.find_sources_in(&proofs(&text).collect::<Vec<_>>());
                self.read(&text, 1, when);
            }
        }
        self.close_rules(when);
        self.place = around;
        self.reading.pop();
        if !self.reading.is_empty() {
            let grown = self.conditions.size() - size;
            *self.growth.entry(path.into()).or_default() += grown;
        }
        true
    }

    /// Reads some lines. The first one has this number.
    pub fn read(&mut self, text: &str, first: usize, when: When) {
        self.read_lines(&mut lines(text, first.max(1)), first == 0, when);
    }

    fn read_lines<'t>(
        &mut self,
        mut all: &mut dyn Iterator<Item = Line<'t>>,
        is_eval: bool,
        when: When,
    ) {
        if self.depth > MAX_DEPTH {
            return self.report("too many files or calls inside each other");
        }
        self.depth += 1;
        let mut ifs: Vec<OpenIf> = Vec::new();
        while let Some(line) = all.next() {
            if self.conditions.are_many() {
                ifs.clear();
                break;
            }
            if !is_eval {
                self.place.line = line.number;
                self.work = 0;
                self.conditions.start_line();
            }
            let now = ifs.last().map_or(when, |last| last.now);
            if line.raw.starts_with('\t') {
                if now == When::NEVER && !self.open.is_empty() {
                    continue;
                }
                if self.has_open_rule(now) {
                    self.add_command(&line, now);
                    continue;
                }
            }
            let code = line.code();
            let code = code.trim();
            let (word, rest) = first_word(code);
            match word {
                "" => {}
                "ifeq" | "ifneq" | "ifdef" | "ifndef" => {
                    let is_true = self.condition(word, rest, now);
                    ifs.push(OpenIf {
                        around: now,
                        taken: is_true,
                        now: self.conditions.and(now, is_true),
                    });
                }
                // Automake: `if HAVE_ZLIB`, `if !WIN32`.
                "if" if self.is_automake => {
                    let name = rest.trim();
                    let (name, is_not) = match name.strip_prefix('!') {
                        Some(name) => (name.trim(), true),
                        None => (name, false),
                    };
                    let mut is_true = When::ALWAYS;
                    if now != When::NEVER {
                        let unknown = Unknown::Configure(name.into());
                        let unknown = self.conditions.unknown(unknown);
                        is_true = self.conditions.is_on(unknown, false);
                    }
                    if is_not {
                        is_true = self.conditions.not(is_true);
                    }
                    ifs.push(OpenIf {
                        around: now,
                        taken: is_true,
                        now: self.conditions.and(now, is_true),
                    });
                }
                "else" => {
                    let Some(mut last) = ifs.pop() else {
                        self.report("`else` without its `ifeq`");
                        continue;
                    };
                    let left = self.conditions.without(last.around, last.taken);
                    let (word, rest) = first_word(rest);
                    let is_true = match word {
                        "ifeq" | "ifneq" | "ifdef" | "ifndef" => self.condition(word, rest, left),
                        _ => When::ALWAYS,
                    };
                    last.now = self.conditions.and(left, is_true);
                    last.taken = self.conditions.or(last.taken, is_true);
                    ifs.push(last);
                }
                "endif" => {
                    if ifs.pop().is_none() {
                        self.report("`endif` without its `ifeq`");
                    }
                }
                _ if is_define(code) => self.define(code, &mut all, now),
                _ if now == When::NEVER => {}
                _ => self.line(code, &line, now),
            }
        }
        if !ifs.is_empty() {
            self.report("an `ifeq` without its `endif`");
        }
        self.depth -= 1;
    }

    /// When a line such as `ifeq ($(A),b)` is true. `now` is the condition around it.
    fn condition(&mut self, word: &str, rest: &str, now: When) -> When {
        if now == When::NEVER {
            return When::NEVER;
        }
        let is_true = match word {
            "ifdef" | "ifndef" => {
                let name = self.expand_name(&self.files.known(rest).template, now);
                let mut found = When::NEVER;
                for name in self.words(&name) {
                    let when = self.conditions.and(name.when, now);
                    if when != When::NEVER {
                        let has_text = self.has_text(&name.text, when);
                        let has_text = self.conditions.and(has_text, name.when);
                        found = self.conditions.or(found, has_text);
                    }
                }
                found
            }
            _ => {
                let Some((one, other)) = compared(rest) else {
                    self.report(format!("a test that is not understood: {word} {rest}"));
                    return self.conditions.test(Test::Other(rest.into()));
                };
                let mut one = self.expand(&self.files.known(one).template, now);
                let mut other = self.expand(&self.files.known(other).template, now);
                if self.in_names.is_some() {
                    // `ifeq ($(CONFIG_CPU),"armv8")`: here, the text of an option has no quotes.
                    for piece in one.pieces.iter_mut().chain(&mut other.pieces) {
                        if piece.text.contains('"') {
                            piece.text = piece.text.replace('"', "").into();
                        }
                    }
                }
                self.are_equal(&one, &other, now)
            }
        };
        if matches!(word, "ifneq" | "ifndef") {
            self.conditions.not(is_true)
        } else {
            is_true
        }
    }

    /// When two texts are the same, in the configurations of `now`.
    pub fn are_equal(&mut self, one: &Text, other: &Text, now: When) -> When {
        for (one, other) in [(one, other), (other, one)] {
            if one.pieces.iter().all(|piece| piece.text.trim().is_empty()) {
                let filled = other.is_filled(self.conditions);
                return self.conditions.not(filled);
            }
        }
        let choices = one.choices(self.conditions);
        let (Some(ones), Some(others)) = (choices, other.choices(self.conditions)) else {
            let one = one.describe(self.conditions);
            let other = other.describe(self.conditions);
            return self
                .conditions
                .test(Test::Other(format!("{one} = {other}").into()));
        };
        let mut equal = When::NEVER;
        for one in &ones {
            let here = self.conditions.and(one.when, now);
            for other in &others {
                let both = self.conditions.and(here, other.when);
                if both == When::NEVER {
                    continue;
                }
                let is_same = are_same(self.conditions, &one.text, &other.text);
                let both = self.conditions.and(both, is_same);
                equal = self.conditions.or(equal, both);
            }
        }
        equal
    }

    /// A line that is not a condition.
    fn line(&mut self, code: &str, line: &Line, now: When) {
        let (word, rest) = first_word(code);
        match word {
            "include" | "-include" | "sinclude" => {
                self.close_rules(now);
                return self.include(rest, word == "include", now);
            }
            "vpath" => return self.vpath(rest, now),
            "undefine" => {
                let name = self.expand(&self.files.known(rest).template, now).always();
                if let Some(name) = name
                    && let Some(known) = self.variables.get_mut(name.trim())
                {
                    known.clear(self.conditions, now);
                }
                return;
            }
            "export" | "unexport" if assignment(code).is_none() => {
                let is_export = word == "export";
                if rest.is_empty() {
                    let all = self.exports_all;
                    self.exports_all = match is_export {
                        true => self.conditions.or(all, now),
                        false => self.conditions.without(all, now),
                    };
                }
                let names = self.expand(&self.files.known(rest).template, now);
                for name in self.words(&names) {
                    let when = self.conditions.and(name.when, now);
                    let hidden = self.unexported.entry(name.text.clone());
                    let hidden = hidden.or_insert(When::NEVER);
                    *hidden = match is_export {
                        true => self.conditions.without(*hidden, when),
                        false => self.conditions.or(*hidden, when),
                    };
                    if is_export {
                        self.export(&name.text, when);
                        // Without any value yet, it gets an empty one: a next `?=` changes nothing.
                        self.assign_empty(&name.text, when);
                    } else if let Some(known) = self.exported.get_mut(&name.text) {
                        *known = self.conditions.without(*known, when);
                    }
                }
                return;
            }
            _ => {}
        }
        if let Some(found) = assignment(code) {
            self.close_rules(now);
            return self.assign_line(&found, now);
        }
        // The recipe can contain a `#`: it is only a comment for the shell.
        let raw = joined_lines(line.raw);
        if let Some(colon) = find_outside(code, ':') {
            return self.rule(code, colon, raw.trim(), now);
        }
        // `$(call make_rule,a)` can give a whole line.
        let text = self.expand(&self.files.known(code).template, now);
        let filled = text.is_filled(self.conditions);
        if self.conditions.and(filled, now) == When::NEVER {
            return;
        }
        for choice in self.exact_choices(&text) {
            let when = self.conditions.and(choice.when, now);
            if when != When::NEVER && choice.text.contains([':', '=']) {
                self.read(&escaped(&choice.text), 0, when);
            }
        }
    }

    fn assign_line(&mut self, found: &Assignment, now: When) {
        let name = self.expand_name(&self.files.known(found.name).template, now);
        let names = self.words(&name);
        let names = names
            .into_iter()
            .flat_map(|name| self.lists(name))
            .collect::<Vec<_>>();
        for name in names {
            let when = self.conditions.and(name.when, now);
            if when == When::NEVER {
                continue;
            }
            if found.is_exported {
                self.export(&name.text, when);
            }
            if self.is_automake && !self.assigned.contains_key(&name.text) {
                self.assigned.insert(name.text.clone(), self.place.clone());
            }
            let when = self.not_given(&name.text, when, found.is_override);
            if when != When::NEVER {
                self.assign(&name.text, found.how, found.value, when, false);
            }
        }
    }

    /// Gives the same value to many evaluations, from what another Makefile exports. `known` is the variable that it becomes.
    pub fn give_again(&mut self, given: &Given, known: &mut Option<Variable>) {
        let is_new = !self.variables.contains_key(&given.name);
        if let Some(known) = known.as_ref().filter(|_| is_new) {
            self.variables.insert(given.name.clone(), known.clone());
            return;
        }
        self.give(given, false);
        if is_new {
            *known = self.variables.get(&given.name).cloned();
        }
    }

    /// Gives a value to a variable from the command line, or from what another Makefile exports.
    pub fn give(&mut self, given: &Given, is_command_line: bool) {
        // Where it isn't given, the usual value of Make stays: `ld` for `LD`.
        let mut variable = self.variables.remove(&given.name).unwrap_or_default();
        variable.clear(self.conditions, given.when);
        variable.add_text(self.conditions, given.when, given.value.clone());
        variable.define(self.conditions, given.when, is_command_line);
        let origin = match is_command_line {
            true => Origin::User,
            false => Origin::Environment,
        };
        variable.origins.push((given.when, origin));
        self.variables.insert(given.name.clone(), variable);
        if is_command_line {
            self.given.insert(given.name.clone(), given.when);
        }
    }

    /// When a Makefile can change a variable.
    pub fn not_given(&mut self, name: &str, when: When, is_override: bool) -> When {
        match self.given.get(name) {
            Some(&given) if !is_override => self.conditions.without(when, given),
            _ => when,
        }
    }

    pub fn export(&mut self, name: &Rc<str>, when: When) {
        let known = self.exported.entry(name.clone()).or_insert(When::NEVER);
        *known = self.conditions.or(*known, when);
    }

    /// Gives an empty value to a variable, where nothing gives it.
    fn assign_empty(&mut self, name: &Rc<str>, when: When) {
        let option = self.option_id(name);
        let given = match self.in_names {
            None if !self.is_usual => self.conditions.is_set(option),
            // The options are known: it isn't one.
            _ => When::NEVER,
        };
        let variable = self.variables.entry(name.clone()).or_default();
        let missing = self.conditions.without(when, variable.defined.0);
        let without = self.conditions.without(missing, given);
        let given = self.conditions.and(missing, given);
        if given != When::NEVER {
            variable.add(given, Body::Done(text_of(self.conditions, option).into()));
            variable.origins.push((given, Origin::User));
        }
        variable.define(self.conditions, missing, false);
        variable.simple.0 = self.conditions.or(variable.simple.0, without);
    }

    /// The variables given to the Makefiles that this one starts, with their values.
    pub fn environment(&mut self) -> Vec<Given> {
        let mut names: Vec<_> = self
            .exported
            .iter()
            .map(|(name, when)| (name.clone(), *when))
            .collect();
        if self.exports_all != When::NEVER {
            let is_name = |name: &str| {
                let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
                name.chars().all(is_part) && !name.starts_with(|one: char| one.is_ascii_digit())
            };
            let all: Vec<_> = self
                .variables
                .keys()
                .filter(|name| is_name(name))
                .cloned()
                .collect();
            for name in all {
                // Not those that Make knows by itself.
                let known = &self.variables[&name];
                let mut when = self.conditions.and(known.defined.0, self.exports_all);
                if let Some(&hidden) = self.unexported.get(&name) {
                    when = self.conditions.without(when, hidden);
                }
                for &(origin, _) in known
                    .origins
                    .iter()
                    .filter(|(_, from)| *from == Origin::Usual)
                {
                    when = self.conditions.without(when, origin);
                }
                match names.iter_mut().find(|(other, _)| *other == name) {
                    Some((_, known)) => *known = self.conditions.or(*known, when),
                    None => names.push((name, when)),
                }
            }
        }
        names.retain(|(name, when)| {
            *when != When::NEVER && !matches!(&**name, "CURDIR" | "MAKEFILE_LIST")
        });
        names.sort();
        // A function with an `$(error)` is not called.
        let around = std::mem::replace(&mut self.is_recipe, true);
        let mut found = Vec::with_capacity(names.len());
        for (name, when) in names {
            let value = self.value(&name, when);
            let value = value.when(self.conditions, when);
            // In one piece when nothing changes it: the next Makefiles read it again and again.
            let value = match value.always() {
                Some(text) => Text::literal(text),
                None => value,
            };
            found.push(Given { name, when, value });
        }
        self.is_recipe = around;
        found
    }

    /// Gives a value to a variable. In a scope, only the innermost one is changed.
    pub fn assign(&mut self, name: &Rc<str>, how: Assign, value: &str, when: When, in_scope: bool) {
        let known = if in_scope {
            self.find(name).cloned()
        } else {
            self.variables.remove(name)
        };
        let mut variable = known.unwrap_or_default();
        match how {
            Assign::Later => {
                variable.clear(self.conditions, when);
                variable.add(when, Body::Raw(self.files.known(value)));
                variable.define(self.conditions, when, false);
                variable.is_assigned |= !self.is_default(name, when);
            }
            Assign::Now | Assign::Shell => {
                // The old value can be a part of the new one: `A := $(A) b`.
                if !in_scope {
                    self.variables.insert(name.clone(), variable.clone());
                }
                let mut text = self.expand(&self.files.known(value).template, when);
                if how == Assign::Shell {
                    text = self.shell(&text, value);
                }
                variable.clear(self.conditions, when);
                variable.add_text(self.conditions, when, text);
                variable.define(self.conditions, when, true);
                variable.is_assigned |= !self.is_default(name, when);
            }
            Assign::Append => {
                let missing = self.conditions.without(when, variable.defined.0);
                // With known options, the other names are only used by the Makefiles.
                let can_be_given = self.in_names.is_none();
                if missing != When::NEVER && !variable.is_assigned && can_be_given {
                    let given = self.option(name);
                    variable.add_text(self.conditions, missing, given);
                }
                variable.define(self.conditions, missing, false);
                variable.is_from_makefile(self.conditions, when);
                variable.add_space();
                let now = self.conditions.and(when, variable.simple.0);
                let later = self.conditions.without(when, variable.simple.0);
                if now != When::NEVER {
                    if !in_scope {
                        self.variables.insert(name.clone(), variable.clone());
                    }
                    let text = self.expand(&self.files.known(value).template, now);
                    variable.add_text(self.conditions, now, text);
                }
                variable.add(later, Body::Raw(self.files.known(value)));
            }
            Assign::Default => {
                let missing = self.conditions.without(when, variable.defined.0);
                let option = self.option_id(name);
                // With known options, it isn't one.
                let is_option = self.in_names.is_none()
                    && !self.is_usual
                    && !self.is_part_of_names(value, missing);
                let given = match is_option {
                    true => self.conditions.is_set(option),
                    false => When::NEVER,
                };
                let without = self.conditions.without(missing, given);
                let given = self.conditions.and(missing, given);
                variable.add(without, Body::Raw(self.files.known(value)));
                if given != When::NEVER {
                    variable.add(given, Body::Done(text_of(self.conditions, option).into()));
                    variable.origins.push((given, Origin::User));
                }
                variable.define(self.conditions, missing, false);
            }
        }
        if in_scope && let Some(scope) = self.scopes.last_mut() {
            Rc::make_mut(scope).insert(name.clone(), variable);
        } else {
            self.variables.insert(name.clone(), variable);
        }
    }

    /// `OBJEXT ?= .o`, `DELIM ?= /`: an extension or a separator is a part of the names that the Makefiles write. Nobody gives
    /// another one, and each path would have one more form.
    fn is_part_of_names(&mut self, value: &str, when: When) -> bool {
        if value.trim().is_empty() || value.len() > 40 {
            return false;
        }
        let value = self
            .expand(&self.files.known(value).template, when)
            .always();
        value.is_some_and(|value| {
            let value = value.trim();
            let extension = value.strip_prefix('.');
            matches!(value, "/" | "\\")
                || extension.is_some_and(|name| {
                    let is_short = (1..=4).contains(&name.len());
                    is_short && name.bytes().all(|one| one.is_ascii_alphanumeric())
                })
        })
    }

    /// Whether a variable is only set when the user doesn't give it: `ifndef A`, then `A = 1`, is the
    /// same as `A ?= 1`.
    fn is_default(&mut self, name: &str, when: When) -> bool {
        if when == When::ALWAYS {
            return false;
        }
        let option = self.option_id(name);
        let empty = self.conditions.is_empty(option);
        self.conditions.without(when, empty) == When::NEVER
    }

    fn option_id(&mut self, name: &str) -> UnknownId {
        self.conditions.unknown(Unknown::Option(name.into()))
    }

    /// The value of a variable that no Makefile gives.
    fn option(&mut self, name: &str) -> Text {
        let is_number = name.bytes().all(|byte| byte.is_ascii_digit());
        // Those that Make gives itself.
        let is_known = name.starts_with(['.', '@', '<', '^', '+', '?', '*', '%', '|'])
            || matches!(name, "MAKEFLAGS" | "MAKECMDGOALS" | "MFLAGS" | "MAKELEVEL")
            || name.contains(char::is_whitespace)
            // A shell can't give `SME-OBJS`: it is a list of the Makefiles, that is still empty.
            || self.in_names.is_none() && name.contains('-');
        if is_number || is_known || has_unknown(name) {
            return Text::default();
        }
        let option = self.option_id(name);
        if self.is_usual && !self.sources.contains_key(&option) {
            return Text::default();
        }
        if let Some(known) = self.in_names.as_ref().filter(|_| self.is_name) {
            let mut found = Text::default();
            // Without a value, nobody can say which variable it is.
            let is_known = name.starts_with(known.start);
            let count = match known.switches.contains(name) {
                true => 1,
                false => known.values.len(),
            };
            for value in known.values[..count].iter().filter(|_| is_known) {
                let when = self.conditions.is(option, value);
                found.push(when, *value);
            }
            return found;
        }
        Text::unknown(self.conditions, option)
    }

    /// The name of a variable, which can contain others.
    fn expand_name(&mut self, name: &Template, now: When) -> Text {
        let around = std::mem::replace(&mut self.is_name, true);
        let found = self.expand(name, now);
        self.is_name = around;
        found
    }

    /// `OBJS-$(CONFIG_A)` is `OBJS-yes` when a Makefile reads this one: the value comes from the project.
    fn lists(&mut self, name: Word) -> Vec<Word> {
        let Some((start, option)) = ends_with_option(&name.text) else {
            return vec![name];
        };
        let values = self.names_read.values_after(start);
        let found: Vec<Word> = values
            .iter()
            .filter_map(|value| {
                let is_it = self.conditions.is(option, value);
                let when = self.conditions.and(name.when, is_it);
                (when != When::NEVER).then(|| Word::new(when, format!("{start}{value}")))
            })
            .collect();
        for list in &found {
            // Without the option, it is empty: the user doesn't give it.
            let variable = self.variables.entry(list.text.clone()).or_default();
            variable.is_assigned = true;
        }
        if found.is_empty() { vec![name] } else { found }
    }

    /// The other way: `$(SRCS_$(BOARD))` is one of the variables that a Makefile sets, such as `SRCS_nano`.
    fn choices_of_list(&mut self, name: &Word) -> Vec<Word> {
        let Some((start, option)) = ends_with_option(&name.text) else {
            return Vec::new();
        };
        let names = self.variables.keys();
        let names = names.filter(|other| {
            let is_list =
                other.len() > start.len() && other.starts_with(start) && !has_unknown(other);
            // `OBJ-extra`, in `OBJ-extra = $(OBJ-$(ARCH))`, can't be the one of the option.
            is_list && !self.expanding.contains(other)
        });
        let mut names: Vec<Rc<str>> = names.cloned().collect();
        if names.len() > MAX_LISTS {
            return Vec::new();
        }
        names.sort();
        let names = names.into_iter().filter_map(|other| {
            let is_it = self.conditions.is(option, &other[start.len()..]);
            let when = self.conditions.and(name.when, is_it);
            (when != When::NEVER).then_some(Word::new(when, other))
        });
        names.collect()
    }

    pub fn find(&self, name: &str) -> Option<&Variable> {
        self.inherited.reads(name);
        let mut scopes = self.scopes.iter().enumerate().rev();
        let found = scopes.find_map(|(at, scope)| Some((at, scope.get(name)?)));
        if let Some((at, found)) = found {
            if at == 1 {
                self.uses_target.set(true);
            }
            return Some(found);
        }
        self.variables.get(name)
    }

    /// `define NAME`, until its `endef`.
    fn define<'t>(&mut self, code: &str, all: &mut impl Iterator<Item = Line<'t>>, now: When) {
        let mut body = String::new();
        let mut depth = 1;
        for line in all {
            let code = line.code();
            let (word, _) = first_word(code.trim());
            if word == "define" {
                depth += 1;
            } else if word == "endef" {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            if !body.is_empty() {
                body.push('\n');
            }
            body += line.raw;
        }
        if now == When::NEVER {
            return;
        }
        self.close_rules(now);
        let mut rest = code;
        let mut is_override = false;
        let mut is_exported = false;
        loop {
            let (word, after) = first_word(rest);
            is_override |= word == "override";
            is_exported |= word == "export";
            rest = after;
            if word == "define" {
                break;
            }
        }
        // `define NAME :=`
        let (name, how) = match assignment(rest) {
            Some(found) => (found.name, found.how),
            None => (rest, Assign::Later),
        };
        let found = Assignment {
            name,
            how,
            value: &body,
            is_override,
            is_exported,
        };
        self.assign_line(&found, now);
    }

    /// `include $(ARCH)/Makefile`: the project has the folders that the option can be. `false` when it isn't that.
    fn include_choices(&mut self, name: &str, when: When) -> bool {
        // The folder of the project is not an option.
        let is_option = |one: &char| {
            unknown_of(*one).is_some_and(|unknown| self.source_folder(unknown, "").is_none())
        };
        let mut options = name.chars().filter(is_option);
        let (Some(option), None) = (options.next(), options.next()) else {
            return false;
        };
        let is_part = |part: &str| part.starts_with(option) && part.chars().count() == 1;
        let folder = name.rsplit_once('/').map_or("", |(folder, _)| folder);
        if !folder.split('/').any(is_part) || name.contains(['*', '?', '[']) {
            return false;
        }
        let Some(pattern) = self.made_path(&self.folder, &name.replace(option, "*")) else {
            return false;
        };
        let Some(at) = pattern.split('/').position(|part| part == "*") else {
            return false;
        };
        let files = self.files.matching(&pattern);
        let files: Vec<String> = files.into_iter().map(str::to_owned).collect();
        if files.is_empty() || files.len() > MAX_LISTS {
            return false;
        }
        let option = unknown_of(option).expect("it is one");
        for file in files {
            let value = file.split('/').nth(at).unwrap_or_default();
            let is_it = self.conditions.is(option, value);
            let when = self.conditions.and(when, is_it);
            if when != When::NEVER {
                self.read_file(&file, when);
            }
        }
        true
    }

    fn include(&mut self, names: &str, is_needed: bool, now: When) {
        let names = self.expand(&self.files.known(names).template, now);
        for name in self.words(&names) {
            let when = self.conditions.and(name.when, now);
            if when == When::NEVER {
                continue;
            }
            self.find_sources(&name.text);
            if self.include_choices(&name.text, when) {
                continue;
            }
            let is_found = self.path(&name.text).is_some_and(|path| {
                if path.contains(['*', '?', '[']) {
                    let mut is_found = false;
                    for file in self.files.matching(&path) {
                        is_found |= self.read_file(file, when);
                    }
                    return is_found;
                }
                // `./configure` can make it.
                self.read_file(&path, when) || self.read_file(&format!("{path}.in"), when)
            });
            if !is_found && self.include_linked(&name.text, is_needed, when) {
                continue;
            }
            if !is_found && is_needed {
                self.report_path("a file that is not in the project", &name.text, when);
            }
        }
    }

    /// `include chip/Make.defs`, when `chip` is a link that the build creates.
    fn include_linked(&mut self, name: &str, is_needed: bool, when: When) -> bool {
        let folder = self.folder.clone();
        let found = self.follow_from(&folder, name);
        if found.is_empty()
            && let Some(path) = self.made_path(&folder, name)
        {
            self.not_included.insert(path.into());
        }
        if is_needed && (1..=MAX_LINKED).contains(&found.len()) {
            let mut there = self.conditions.not(when);
            for word in found.iter() {
                there = self.conditions.or(there, word.when);
            }
            self.linked = self.conditions.and(self.linked, there);
        }
        if found.len() <= MAX_LINKED {
            let mut is_found = false;
            for word in found.iter() {
                let when = self.conditions.and(when, word.when);
                is_found |= when != When::NEVER && self.read_file(&word.text, when);
            }
            return is_found;
        }
        let texts: Vec<_> = found
            .iter()
            .filter_map(|word| self.files.text(&word.text))
            .collect();
        self.report(format!(
            "a link to one of {} files: only what most of them say is read: {}",
            texts.len(),
            describe(self.conditions, name)
        ));
        self.read(&common(&texts), 0, when);
        true
    }

    /// `include $(SRC_PATH)/ffbuild/common.mak`: when this file is in the project, the option is the folder of
    /// the project. A file without its folder says nothing: `$(ARCH)/Makefile` is not the first Makefile.
    fn find_sources(&mut self, path: &str) {
        let Some((first, inside)) = path.split_once('/') else {
            return;
        };
        let Some(unknown) = only_unknown(first) else {
            return;
        };
        let is_option = matches!(
            self.conditions.get(unknown),
            Unknown::Option(name) if !is_installed(name)
        );
        if !is_option || !inside.contains('/') || self.sources.contains_key(&unknown) {
            return;
        }
        // Usually, a project is built in its own folder.
        let folders = [self.folder.clone(), "".into()];
        let mut folders = folders.into_iter();
        let is_there = |folder: &Rc<str>| {
            let path = joined(folder, inside);
            path.is_some_and(|path| self.files.has(&path))
        };
        if let Some(folder) = folders.find(is_there) {
            self.sources.insert(unknown, folder);
        }
    }

    /// The same for all the lines of a file: an `include` can prove what the one before it needs.
    fn find_sources_in(&mut self, proofs: &[(&str, &str)]) {
        for &(name, inside) in proofs {
            if self.find(name).is_none() {
                let option = self.option_id(name);
                let path = format!("{}/{inside}", mark(option));
                self.find_sources(&path);
            }
        }
        // The other Makefiles use the same name for the same thing.
        if self.reading.len() == 1 {
            for name in self.names_read.clone().of_project.iter() {
                if self.find(name).is_none() {
                    let option = self.option_id(name);
                    self.sources.entry(option).or_insert_with(|| "".into());
                }
            }
        }
    }

    /// The folder that an unknown is, for a command that runs in another one.
    fn source_folder<'a>(&'a self, unknown: UnknownId, folder: &'a str) -> Option<&'a str> {
        match self.conditions.get(unknown) {
            // `@srcdir@`: usually, the project is built in its own folder.
            Unknown::Configure(name) if !is_installed(name) => {
                // `@top_srcdir@`, `@abs_top_builddir@`
                if name.contains("top_")
                    && let Some(known) = &self.configured
                {
                    return Some(&known.top);
                }
                let is_source = name.ends_with("srcdir");
                let source = self.configured_from.as_deref().filter(|_| is_source);
                Some(source.unwrap_or(folder))
            }
            _ => self.sources.get(&unknown).map(|folder| &**folder),
        }
    }

    /// `vpath %.c src lib`
    fn vpath(&mut self, rest: &str, now: When) {
        let text = self.expand(&self.files.known(rest).template, now);
        let mut words = self.words(&text).into_iter();
        let Some(pattern) = words.next() else {
            return self.rules.forget_folders(self.conditions, now, None);
        };
        let folders: Vec<_> = words.collect();
        if folders.is_empty() {
            let pattern = Some(&*pattern.text);
            return self.rules.forget_folders(self.conditions, now, pattern);
        }
        for folder in folders {
            for name in folder.text.split(':').filter(|name| !name.is_empty()) {
                let when = self.conditions.and(folder.when, now);
                let folder = Word::new(when, name);
                self.rules.folders.push((pattern.text.clone(), folder));
            }
        }
    }

    fn has_open_rule(&mut self, now: When) -> bool {
        let conditions = &mut *self.conditions;
        let mut open = self.open.iter();
        open.any(|(when, _)| conditions.and(*when, now) != When::NEVER)
    }

    pub fn close_rules(&mut self, now: When) {
        for (when, _) in &mut self.open {
            *when = self.conditions.without(*when, now);
        }
        self.open.retain(|(when, _)| *when != When::NEVER);
    }

    fn add_command(&mut self, line: &Line, now: When) {
        let command = self.files.known(&line.command()).template.clone();
        for (when, rule) in &self.open {
            let when = self.conditions.and(*when, now);
            if when != When::NEVER {
                Rc::make_mut(&mut self.rules.all[*rule])
                    .recipe
                    .push(Recipe {
                        when,
                        place: self.place.clone(),
                        text: command.clone(),
                    });
            }
        }
    }

    /// `targets: prerequisites`, or `target: VARIABLE = value`
    fn rule(&mut self, code: &str, colon: usize, raw: &str, now: When) {
        self.close_rules(now);
        let (targets, rest) = code.split_at(colon);
        let is_double = rest.starts_with("::");
        let rest = rest.trim_start_matches(':');
        let targets = self.expand(
            &self.files.known(targets.trim_end_matches('&')).template,
            now,
        );
        let targets = self.words(&targets);
        let mut words = Vec::with_capacity(targets.len());
        for mut target in targets {
            target.when = self.conditions.and(target.when, now);
            if target.when != When::NEVER {
                target.text = simple_path(&target.text);
                words.push(target);
            }
        }
        let targets = words;
        if let Some(found) = assignment(rest.trim()) {
            let line = self.rules.variables.len();
            for target in targets {
                self.rules.add_variable(TargetVariable {
                    target,
                    line,
                    name: found.name.into(),
                    how: found.how,
                    value: found.value.into(),
                    is_override: found.is_override,
                });
            }
            return;
        }
        // `target: prerequisites ; command`
        let (rest, command) = match find_outside(rest, ';') {
            Some(at) => (&rest[..at], find_outside(raw, ';').map(|at| &raw[at + 1..])),
            None => (rest, None),
        };
        // `$(OBJECTS): %.o: %.c`
        let (pattern, rest) = match find_outside(rest, ':') {
            Some(at) => (Some(&rest[..at]), &rest[at + 1..]),
            None => (None, rest),
        };
        let pattern = pattern.map(|pattern| self.expand(&self.files.known(pattern).template, now));
        // `$(OBJECTS): %$(EXT): %.c`, where `EXT` can be several things: one rule for each of them.
        let patterns = pattern.map(|pattern| self.words(&pattern));
        let prerequisites = self.expand(&self.files.known(rest).template, now);
        let mut usual = Vec::new();
        let mut is_order_only = false;
        for mut word in self.words(&prerequisites) {
            word.when = self.conditions.and(word.when, now);
            if *word.text == *"|" {
                is_order_only = true;
            } else if word.when != When::NEVER {
                word.text = simple_path(&word.text);
                usual.push((word, is_order_only));
            }
        }
        if targets.is_empty() {
            return;
        }
        let mut when = When::NEVER;
        for target in &targets {
            when = self.conditions.or(when, target.when);
        }
        let first = &targets[0].text;
        let is_special = first.starts_with('.') && !first.contains('/') && targets.len() == 1;
        if is_special && &**first == ".EXPORT_ALL_VARIABLES" {
            self.exports_all = self.conditions.or(self.exports_all, now);
        }
        if is_special && self.rules.add_special(self.conditions, first, &usual, now) {
            return;
        }
        let mut recipe = Vec::new();
        if let Some(command) = command {
            recipe.push(Recipe {
                when,
                place: self.place.clone(),
                text: self.files.known(command.trim_start()).template.clone(),
            });
        }
        let patterns: Vec<_> = match patterns.unwrap_or_default() {
            patterns if patterns.is_empty() => vec![None],
            patterns => patterns.into_iter().map(Some).collect(),
        };
        let has_one = patterns.len() == 1;
        for pattern in patterns {
            let mut targets = targets.clone();
            let mut when = when;
            if let Some(pattern) = pattern.as_ref().filter(|_| !has_one) {
                when = self.conditions.and(when, pattern.when);
                for target in &mut targets {
                    target.when = self.conditions.and(target.when, pattern.when);
                }
                targets.retain(|target| target.when != When::NEVER);
            }
            if targets.is_empty() {
                continue;
            }
            let number = self.rules.add(Rule {
                place: self.place.clone(),
                targets,
                pattern: pattern.map(|pattern| simple_path(&pattern.text)),
                prerequisites: usual.clone(),
                recipe: recipe.clone(),
                is_double,
                is_usual: false,
            });
            self.open.push((when, number));
        }
    }

    /// The words of a list. When there are too many different ones, it is only one unknown.
    pub fn words(&mut self, text: &Text) -> Vec<Word> {
        text.words(self.conditions).unwrap_or_else(|| {
            let shown = text.describe(self.conditions);
            self.report(format!("too many different values: {}", shortened(&shown)));
            vec![Word::new(When::ALWAYS, self.unknown_text(shown))]
        })
    }

    /// The different values of a text, with all its spaces.
    pub fn exact_choices(&mut self, text: &Text) -> Vec<Word> {
        text.exact_choices(self.conditions).unwrap_or_else(|| {
            let shown = text.describe(self.conditions);
            self.report(format!("too many different values: {}", shortened(&shown)));
            Vec::new()
        })
    }

    pub fn unknown_text(&mut self, name: String) -> String {
        let unknown = self.conditions.unknown(Unknown::Text(name.into()));
        text_of(self.conditions, unknown)
    }

    /// A path from the folder of the project, when it is inside.
    pub fn path(&self, path: &str) -> Option<String> {
        self.path_from(&self.folder, path)
    }

    /// The same for a command that runs in a folder.
    pub fn path_from(&self, folder: &str, path: &str) -> Option<String> {
        let root = mark(self.root);
        if let Some(inside) = path.strip_prefix(root) {
            return joined("", inside.trim_start_matches('/'));
        }
        if !has_unknown(path) {
            return joined(folder, path);
        }
        // `@srcdir@/a.c`
        let first = path.chars().next()?;
        let inside = path[first.len_utf8()..].trim_start_matches('/');
        let folder = self.source_folder(unknown_of(first)?, folder)?;
        if has_unknown(inside) {
            return None;
        }
        let found = joined(folder, inside)?;
        (self.files.has(&found) || self.files.has_folder(&found)).then_some(found)
    }

    /// The same for a file that the build makes, which is not there: `@objroot@lib/a.o`. Its name can
    /// have a part that is not known, as in `redis-server$(PROG_SUFFIX)`.
    pub fn made_path(&self, folder: &str, path: &str) -> Option<String> {
        if let Some(known) = self.path_from(folder, path) {
            return Some(known);
        }
        let first = path.chars().next()?;
        let Some(unknown) = unknown_of(first) else {
            return joined(folder, path);
        };
        let folder = self.source_folder(unknown, folder)?;
        let inside = path[first.len_utf8()..].trim_start_matches('/');
        joined(folder, inside)
    }

    /// When a variable has some text, for `ifdef`: `A = $(NOTHING)` has some.
    fn has_text(&mut self, name: &str, now: When) -> When {
        let known = self.find(name).cloned().unwrap_or_default();
        let mut filled = When::NEVER;
        for part in known.parts.iter() {
            let inside = match &part.body {
                Body::Raw(raw) if raw.text.trim().is_empty() => When::NEVER,
                Body::Raw(_) => When::ALWAYS,
                Body::Done(text) => crate::text::is_filled(self.conditions, text),
            };
            let inside = self.conditions.and(inside, part.when);
            filled = self.conditions.or(filled, inside);
        }
        let missing = self.conditions.without(now, known.defined.0);
        if missing != When::NEVER && !known.is_assigned {
            let given = self.option(name).is_filled(self.conditions);
            let given = self.conditions.and(given, missing);
            filled = self.conditions.or(filled, given);
        }
        filled
    }

    /// Replaces the variables of a text and calls its functions, in the configurations of `now`.
    pub fn expand(&mut self, template: &Template, now: When) -> Text {
        let mut found = Text::default();
        if now == When::NEVER {
            return found;
        }
        for (at, part) in template.parts.iter().enumerate() {
            let text = match part {
                Part::Literal(text) => {
                    found.push(When::ALWAYS, text.clone());
                    continue;
                }
                Part::Variable(name) => self.variable(name, now),
                Part::Replaced { name, from, to } => {
                    let value = self.variable(name, now);
                    let from = self.expand(from, now);
                    let to = self.expand(to, now);
                    self.replaced_ends(&from, &to, &value)
                }
                Part::Call {
                    function,
                    arguments,
                    text,
                } => self.function(*function, arguments, text, now),
            };
            // `$(DIR)a.c`
            let is_glued = |other: Option<&Part>, is_space: fn(&str) -> bool| match other {
                Some(Part::Literal(text)) => !is_space(text),
                other => other.is_some(),
            };
            let before = at.checked_sub(1).and_then(|at| template.parts.get(at));
            let is_glued = is_glued(before, |text| text.ends_with(char::is_whitespace))
                || is_glued(template.parts.get(at + 1), |text| {
                    text.starts_with(char::is_whitespace)
                });
            found.append(if is_glued {
                text.tight(self.conditions)
            } else {
                text
            });
        }
        found
    }

    /// The value of a variable, whose name can also contain variables.
    fn variable(&mut self, name: &Template, now: When) -> Text {
        if let Some(name) = name.literal() {
            return self.value(&name, now);
        }
        let name = self.expand_name(name, now);
        let Some(names) = name.choices(self.conditions) else {
            let shown = name.describe(self.conditions);
            return Text::literal(self.unknown_text(format!("$({shown})")));
        };
        let names = names.into_iter().flat_map(|name| {
            let lists = self.choices_of_list(&name);
            if lists.is_empty() { vec![name] } else { lists }
        });
        let names: Vec<Word> = names.collect();
        let mut found = Text::default();
        for name in names {
            let when = self.conditions.and(name.when, now);
            if when == When::NEVER {
                continue;
            }
            let value = if has_unknown(&name.text) {
                let shown = describe(self.conditions, &name.text);
                Text::literal(self.unknown_text(format!("$({shown})")))
            } else {
                self.value(&name.text, when)
            };
            let value = value.when(self.conditions, name.when);
            found.append(value);
        }
        found
    }

    /// Says that the variables read until now are those that Make knows by itself.
    pub fn end_of_usual(&mut self) {
        self.rules.end_of_usual();
        for variable in self.variables.values_mut() {
            let mut left = variable.defined.0;
            for &(given, _) in &variable.origins {
                left = self.conditions.without(left, given);
            }
            variable.origins.push((left, Origin::Usual));
        }
    }

    pub fn value(&mut self, name: &str, now: When) -> Text {
        // Inside another value, one that needs itself has to be found.
        let is_first = self.scopes.len() == 2 && self.depth == 0 && self.expanding.is_empty();
        let Some(recipe) = self.recipe.filter(|_| is_first) else {
            return self.value_of(name, now, false);
        };
        let known = self.values.get(name).into_iter().flatten();
        let mut known = known.filter(|known| {
            let is_same = |recipe| (self.inherited).are_same(known.recipe, recipe, known.read);
            known.now == now && is_same(recipe)
        });
        if let Some(known) = known.next()
            && self.work + known.work <= MAX_WORK
        {
            self.work += known.work;
            self.inherited.add_read(known.read);
            return known.value.clone();
        }
        let (work, problems) = (self.work, self.problems);
        let around = self.uses_target.replace(false);
        let read_around = self.inherited.replace_read(0);
        let value = self.value_of(name, now, false);
        let read = self.inherited.replace_read(read_around);
        self.inherited.add_read(read);
        let uses_target = self.uses_target.replace(around);
        self.uses_target.set(around || uses_target);
        if !uses_target && self.problems == problems {
            self.values
                .entry(name.into())
                .or_default()
                .push(KnownValue {
                    now,
                    recipe,
                    read,
                    value: value.clone(),
                    work: self.work - work,
                });
        }
        value
    }

    /// In a call, a function can use itself.
    pub fn value_of(&mut self, name: &str, now: When, is_call: bool) -> Text {
        self.work += 1;
        if self.depth > MAX_DEPTH || self.work > MAX_WORK {
            self.report(format!(
                "a value that never ends, or takes too long: $({name})"
            ));
            return Text::literal(self.unknown_text(format!("$({name})")));
        }
        // `$(@D)` is the folder of `$@`.
        if let Some(short) = name.strip_suffix(['D', 'F'])
            && matches!(short, "@" | "<" | "^" | "+" | "*" | "?")
        {
            let text = self.value(short, now);
            let words = self.words(&text);
            let is_folder = name.ends_with('D');
            let words = words.into_iter().map(|word| {
                let (folder, file) = word.text.rsplit_once('/').unwrap_or((".", &word.text));
                Word::new(word.when, if is_folder { folder } else { file })
            });
            return Text::list(words);
        }
        let Some(known) = self.find(name) else {
            return self.option(name);
        };
        let (defined, is_assigned) = (known.defined.0, known.is_assigned);
        let parts = known.parts.clone();
        let is_raw = |part: &Stored| matches!(part.body, Body::Raw(_));
        let has_raw = !is_call && parts.iter().any(is_raw);
        if has_raw {
            if self.expanding.iter().any(|other| **other == *name) {
                // Make stops there.
                self.report(format!("a variable that needs itself: $({name})"));
                return Text::literal(self.unknown_text(format!("$({name})")));
            }
            self.expanding.push(name.into());
        }
        self.depth += 1;
        let mut found = Text::default();
        for part in parts.iter() {
            let when = self.conditions.and(part.when, now);
            if when == When::NEVER {
                continue;
            }
            match &part.body {
                Body::Done(text) => found.push(part.when, text.clone()),
                Body::Raw(raw) => {
                    let text = self.expand(&raw.template, when);
                    let text = text.when(self.conditions, part.when);
                    found.append(text);
                }
            }
        }
        self.depth -= 1;
        if has_raw {
            self.expanding.pop();
        }
        let missing = self.conditions.without(now, defined);
        // With known options, a variable that some Makefile gives is not one of them.
        let can_be_given = !is_assigned && self.in_names.is_none();
        if missing != When::NEVER && can_be_given {
            let given = self.option(name).when(self.conditions, missing);
            found.append(given);
        }
        found
    }
}

/// `OBJS-` and the option, in `OBJS-$(CONFIG_A)`.
fn ends_with_option(name: &str) -> Option<(&str, UnknownId)> {
    let last = name.chars().next_back()?;
    let option = unknown_of(last)?;
    let start = &name[..name.len() - last.len_utf8()];
    let is_list = start.ends_with(['-', '_', '.']) && !has_unknown(start);
    is_list.then_some((start, option))
}

type Values = Rc<[Box<str>]>;

/// The names of the variables that the Makefiles of a project read.
#[derive(Debug, Default)]
pub(crate) struct NamesRead {
    names: BTreeSet<Box<str>>,
    /// Those that are the folder of the project, as an `include` of one of them proves: `include $(TOPDIR)/tools/a.mk`.
    of_project: Vec<Box<str>>,
    /// What was already asked.
    values: RefCell<HashMap<Box<str>, Values>>,
}

impl NamesRead {
    pub fn new(names: BTreeSet<Box<str>>, of_project: Vec<Box<str>>) -> Self {
        Self {
            names,
            of_project,
            values: RefCell::default(),
        }
    }

    /// The values that an option can have after `OBJS-`: `yes`, when `OBJS-yes` is read. Not `ffmpeg`, that is only read
    /// after `OBJS-`, when the other lists all end with `-yes`.
    fn values_after(&self, start: &str) -> Values {
        if let Some(known) = self.values.borrow().get(start) {
            return known.clone();
        }
        let from = (Bound::Included(start), Bound::Unbounded);
        let names = self.names.range::<str, _>(from);
        let names = names.take_while(|other| other.starts_with(start));
        let values = names.map(|other| &other[start.len()..]);
        let values: Vec<&str> = values.filter(|value| !value.is_empty()).collect();
        let separator = start.len() - 1;
        let counts = values.iter().map(|value| {
            let end = format!("{}{value}", &start[separator..]);
            let same = self.names.iter().filter(|other| other.ends_with(&end));
            same.count()
        });
        let counts: Vec<usize> = counts.collect();
        let most = counts.iter().max().copied().unwrap_or_default();
        let values = values.iter().zip(counts);
        let values = values.filter(|&(_, count)| 2 * count >= most);
        let mut values: Vec<Box<str>> = values.map(|(value, _)| (*value).into()).collect();
        if values.len() > MAX_LISTS {
            values.clear();
        }
        let values: Values = values.into();
        self.values
            .borrow_mut()
            .insert(start.into(), values.clone());
        values
    }
}

/// The names of the variables that a Makefile reads: `OBJS-yes` in `$(OBJS-yes:%.o=%.c)`.
pub(crate) fn names_read(text: &str) -> impl Iterator<Item = &str> {
    let is_letter = |one: char| one.is_ascii_alphanumeric() || matches!(one, '_' | '-' | '.');
    text.split('$').skip(1).filter_map(move |rest| {
        let inside = rest.strip_prefix(['(', '{'])?;
        let end = inside.find(|one| !is_letter(one))?;
        let is_name = end > 0 && inside[end..].starts_with([')', '}', ':']);
        is_name.then_some(&inside[..end])
    })
}

/// The `include`s that can say which folder an option is: `TOPDIR` and `tools/a.mk` for `include $(TOPDIR)/tools/a.mk`.
pub(crate) fn proofs(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let is_include = matches!(words.next(), Some("include" | "-include" | "sinclude"));
        let path = words.next().filter(|_| is_include)?;
        let (name, inside) = path.strip_prefix("$(")?.split_once(")/")?;
        let is_name = name
            .chars()
            .all(|one| one.is_ascii_alphanumeric() || one == '_');
        let is_right = is_name && !is_installed(name);
        (is_right && inside.contains('/') && !inside.contains('$')).then_some((name, inside))
    })
}

/// The first word of a line, and what is after the spaces.
fn first_word(code: &str) -> (&str, &str) {
    let end = code.find(char::is_whitespace);
    // `ifeq(a,b)` is accepted by nobody, but `ifeq ($(A),b)` can be written `ifeq "a" "b"`.
    let end = end.unwrap_or(code.len());
    (&code[..end], code[end..].trim())
}

/// Whether a line starts a `define`, maybe after `override` or `export`.
fn is_define(code: &str) -> bool {
    let mut rest = code;
    loop {
        let (word, after) = first_word(rest);
        match word {
            "define" => return true,
            "override" | "export" | "private" => rest = after,
            _ => return false,
        }
    }
}

/// The two texts of `(a,b)`, `"a" "b"` or `'a' 'b'`.
fn compared(rest: &str) -> Option<(&str, &str)> {
    if let Some(inside) = rest.strip_prefix('(') {
        let inside = &inside[..inside.rfind(')')?];
        let comma = find_outside(inside, ',')?;
        return Some((inside[..comma].trim(), inside[comma + 1..].trim()));
    }
    let quoted = |rest: &str| -> Option<(usize, usize)> {
        let quote = rest
            .chars()
            .next()
            .filter(|one| matches!(one, '"' | '\''))?;
        let end = rest[1..].find(quote)? + 1;
        Some((end, end + 1))
    };
    let (end, after) = quoted(rest)?;
    let one = &rest[1..end];
    let rest = rest[after..].trim_start();
    let (end, _) = quoted(rest)?;
    Some((one, &rest[1..end]))
}

/// Reads `NAME = value`, `override NAME += value`... `None` when the line is something else.
pub(crate) fn assignment(code: &str) -> Option<Assignment<'_>> {
    let mut rest = code;
    let mut is_override = false;
    let mut is_exported = false;
    loop {
        let (word, after) = first_word(rest);
        // `export = 1` is a variable.
        if after.starts_with(['=', ':', '+', '?']) {
            break;
        }
        match word {
            "override" => is_override = true,
            "export" => is_exported = true,
            "private" | "unexport" => {}
            _ => break,
        }
        rest = after;
    }
    // The first `=` that is not in `$(...)`, without a `:` before, except `:=`.
    let equal = find_outside(rest, '=')?;
    let before = &rest[..equal];
    let (name, how) = if let Some(name) = before.strip_suffix(':') {
        (name.trim_end_matches(':'), Assign::Now)
    } else if let Some(name) = before.strip_suffix('+') {
        (name, Assign::Append)
    } else if let Some(name) = before.strip_suffix('?') {
        (name, Assign::Default)
    } else if let Some(name) = before.strip_suffix('!') {
        (name, Assign::Shell)
    } else {
        (before, Assign::Later)
    };
    let name = name.trim();
    let is_name = !name.is_empty()
        && find_outside(name, ':').is_none()
        && find_outside(name, ' ').is_none()
        && find_outside(name, '\t').is_none();
    is_name.then(|| Assignment {
        name,
        how,
        value: rest[equal + 1..].trim_start(),
        is_override,
        is_exported,
    })
}

/// `./a.c` and `a.c` are the same target.
pub(crate) fn simple_path(path: &Rc<str>) -> Rc<str> {
    let mut simple = &**path;
    while let Some(rest) = simple.strip_prefix("./") {
        let rest = rest.trim_start_matches('/');
        if rest.is_empty() {
            break;
        }
        simple = rest;
    }
    if simple.len() == path.len() {
        path.clone()
    } else {
        simple.into()
    }
}

/// Whether `./configure` gives the name of a folder where the project is installed.
fn is_installed(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("prefix")
        || matches!(
            &*name,
            "bindir" | "sbindir" | "libdir" | "includedir" | "datadir"
        )
}

/// The path of a file of the project, from the folder where Make runs.
pub(crate) fn relative(folder: &str, path: &str) -> String {
    let mut from: Vec<_> = folder.split('/').filter(|name| !name.is_empty()).collect();
    let mut names: Vec<_> = path.split('/').collect();
    while names.len() > 1 && from.first() == names.first() {
        from.remove(0);
        names.remove(0);
    }
    let up = from.iter().map(|_| "..");
    up.chain(names).collect::<Vec<_>>().join("/")
}

/// Replaces each `@NAME@` of a template such as `Makefile.in` with an unknown.
fn with_configured(
    conditions: &mut Conditions,
    configured: Option<&Configured>,
    text: &str,
) -> String {
    let mut found = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        let after = &rest[at + 1..];
        let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
        let end = after.find(|one| !is_part(one)).unwrap_or(after.len());
        // `$@` is the target.
        let is_target = rest[..at].ends_with('$');
        found += &rest[..at];
        if end > 0 && !is_target && after[end..].starts_with('@') {
            let name = &after[..end];
            match conditions.configuration() {
                // It can contain `$@`: `./configure` writes it in the Makefile.
                Some(known) => found += &known.configure(name),
                None => {
                    let unknown = conditions.unknown(Unknown::Configure(name.into()));
                    let text = text_of(conditions, unknown);
                    let objects = configured.and_then(|known| known.objects(name, &text));
                    found += &objects.unwrap_or(text);
                }
            }
            rest = &after[end + 1..];
        } else {
            found.push('@');
            rest = after;
        }
    }
    found + rest
}

/// What is already replaced must not be replaced again when it is read as a line.
fn escaped(text: &str) -> String {
    text.replace('$', "$$")
}

pub(crate) fn shortened(text: &str) -> String {
    const MOST: usize = 80;
    match text.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}
