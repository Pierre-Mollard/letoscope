//! Removes what says nothing about the files. A big part of the CMake files of a project only checks the compiler,
//! writes a header or prints a summary: `set(HAVE_X 1)`, when nothing but `config.h.in` looks at `HAVE_X`. These
//! commands often depend on many options, so reading them for all the configurations is long.
//!
//! A command is useful when it changes a target, a folder... or a variable that a useful command reads. What the
//! `if` around it look at is then useful too. The names of the variables are the same everywhere: a function that
//! has a `name` makes all the others with this name useful. So nothing that is needed is removed.

use std::rc::Rc;

use super::blocks::{Block, Function};
use super::syntax::{Argument, Command, Kind};
use super::targets::{READ_PROPERTIES, WITHOUT_EFFECT};
use crate::hash::{HashMap, HashSet};

/// A name in a file: a whole one, or `A_${b}_C`, by its start and its end.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Name {
    Whole(Rc<str>),
    Partial(Rc<str>, Rc<str>),
}

/// The name of a variable that gets a value.
#[derive(Clone, Debug)]
enum Written {
    Named(Name),
    /// `${OUT}` in `function(get OUT)`: the name that each call gives. The numbers are those of the function and of
    /// the argument.
    Argument(usize, usize),
}

/// What a command does.
#[derive(Clone, Debug)]
enum Effect {
    /// It changes something else than the variables.
    Real,
    /// `return()`: it only matters where something else is useful.
    Return,
    /// `message(FATAL_ERROR)`: the same in a function.
    Error,
    /// `break()` and `continue()`: the same for a loop.
    Loop,
    /// It gives a value to these variables. The flag says that a function keeps it for itself.
    Variables(Vec<Written>, bool),
    /// It calls a function of the project.
    Call(Rc<str>),
}

#[derive(Debug)]
struct Fact {
    effect: Effect,
    /// The names that it reads.
    read: Vec<Name>,
    /// The number of the `if` or of the loop around it.
    around: Option<usize>,
    /// The number of its function.
    function: Option<usize>,
    is_useful: bool,
}

/// An `if` or a loop, with the names that it reads.
#[derive(Debug)]
struct Around {
    read: Vec<Name>,
    around: Option<usize>,
    is_loop: bool,
    is_useful: bool,
}

#[derive(Debug)]
struct Known {
    is_macro: bool,
    parameters: Vec<Rc<str>>,
    /// The names that each call gives. `None` when a list can hide some of them.
    calls: Vec<Option<Vec<Written>>>,
    /// The `if` where it is defined.
    around: Option<usize>,
    /// Something is left once it ends.
    is_useful: bool,
    /// The same, for more than the variables of the function that calls it.
    is_real: bool,
}

/// The variables that CMake reads by itself, or that say how the files are compiled.
const READ: [&str; 5] = [
    "BUILD_SHARED_LIBS",
    "CMAKE_BUILD_TYPE",
    "CMAKE_INCLUDE_CURRENT_DIR",
    "CMAKE_MODULE_PATH",
    "CMAKE_SYSTEM_NAME",
];

/// The same after `CMAKE_C`, or another word.
const READ_ENDS: [&str; 8] = [
    "_FLAGS",
    "_FLAGS_DEBUG",
    "_FLAGS_RELEASE",
    "_FLAGS_RELWITHDEBINFO",
    "_FLAGS_MINSIZEREL",
    "_OUTPUT_DIRECTORY",
    "_COMPILER_ID",
    "_COMPILER_VERSION",
];

/// All the commands of a project, in the order of the files.
#[derive(Debug, Default)]
pub(super) struct Useful {
    facts: Vec<Fact>,
    arounds: Vec<Around>,
    functions: Vec<Known>,
    by_name: HashMap<Rc<str>, Vec<usize>>,
    /// The project includes a file that it writes.
    pub has_written: bool,
    /// The names of the files `NameConfig.cmake` of the project, in lower case and without their end.
    pub packages: HashSet<Rc<str>>,
    names: HashSet<Rc<str>>,
    partial: Vec<(Rc<str>, Rc<str>)>,
    /// The number of the next command, when the useless ones are removed.
    next: usize,
}

impl Useful {
    /// Whether a variable is read by something useful.
    pub fn is_useful(&self, name: &str) -> bool {
        self.names.contains(name)
            || self.partial.iter().any(|(start, end)| {
                name.len() >= start.len() + end.len()
                    && name.starts_with(&**start)
                    && name.ends_with(&**end)
            })
    }

    /// Finds the functions of a file. All the files come before `add`.
    pub fn add_functions(&mut self, blocks: &[Block]) {
        for block in blocks {
            match block {
                Block::Function(function) => {
                    let number = self.functions.len();
                    self.functions.push(Known {
                        is_macro: function.is_macro,
                        parameters: function.parameters.clone(),
                        calls: Vec::new(),
                        around: None,
                        is_useful: false,
                        is_real: false,
                    });
                    self.by_name
                        .entry(function.name.clone())
                        .or_default()
                        .push(number);
                    self.add_functions(&function.body);
                }
                Block::If(sides) => {
                    for (_, side) in sides {
                        self.add_functions(side);
                    }
                }
                Block::ForEach(_, body) | Block::While(_, body) | Block::Scope(_, body) => {
                    self.add_functions(body);
                }
                Block::Command(_) => {}
            }
        }
    }

    /// Adds the commands of a file.
    pub fn add(&mut self, blocks: &[Block]) {
        let mut functions = 0;
        std::mem::swap(&mut functions, &mut self.next);
        self.next = self.read(blocks, None, None, functions);
    }

    /// Gives the number of the next function.
    fn read(
        &mut self,
        blocks: &[Block],
        around: Option<usize>,
        function: Option<usize>,
        mut next: usize,
    ) -> usize {
        for block in blocks {
            match block {
                Block::Command(command) => {
                    let (effect, read) = self.effect(command, function);
                    if let Some(Effect::Call(name)) = &effect {
                        self.add_call(name.clone(), &command.arguments, function);
                    }
                    self.push(effect, read, around, function);
                }
                Block::If(sides) => {
                    let mut read = Vec::new();
                    let tests = sides.iter().filter_map(|(test, _)| test.as_ref());
                    let mut has_groups = false;
                    for argument in tests.flat_map(|test| &test.arguments) {
                        names_of(&argument.text, &mut read);
                        has_groups |= has_group(argument);
                    }
                    if has_groups {
                        let effect = Effect::Variables(vec![Written::Named(groups())], true);
                        self.push(Some(effect), read.clone(), around, function);
                    }
                    let inside = self.open(read, around, false);
                    for (_, side) in sides {
                        next = self.read(side, inside, function, next);
                    }
                }
                Block::ForEach(command, body) | Block::While(command, body) => {
                    let inside = self.open(names_in(&command.arguments), around, true);
                    next = self.read(body, inside, function, next);
                }
                Block::Scope(_, body) => next = self.read(body, around, function, next),
                Block::Function(one) => {
                    self.functions[next].around = around;
                    next = self.read(&one.body, None, Some(next), next + 1);
                }
            }
        }
        next
    }

    fn open(&mut self, read: Vec<Name>, around: Option<usize>, is_loop: bool) -> Option<usize> {
        self.arounds.push(Around {
            read,
            around,
            is_loop,
            is_useful: false,
        });
        Some(self.arounds.len() - 1)
    }

    fn push(
        &mut self,
        effect: Option<Effect>,
        read: Vec<Name>,
        around: Option<usize>,
        function: Option<usize>,
    ) {
        self.facts.push(Fact {
            effect: effect.unwrap_or(Effect::Variables(Vec::new(), true)),
            read,
            around,
            function,
            is_useful: false,
        });
    }

    fn add_call(&mut self, name: Rc<str>, arguments: &[Argument], from: Option<usize>) {
        let is_list = |one: &Argument| one.kind == Kind::Bare && one.text.starts_with("${");
        let names = arguments.iter().map(|one| self.name_in(from, &one.text));
        let mut names: Vec<_> = names.collect();
        // `${ARGN}` can be several names: those that come after it are not known. A name of an argument is only one.
        let first = arguments.iter().zip(&names);
        let first = first.map(|(one, name)| is_list(one) && !matches!(name, Written::Argument(..)));
        let hidden = first.into_iter().position(|is_hidden| is_hidden);
        let end = hidden.unwrap_or(names.len());
        names.truncate(end);
        let names = (hidden != Some(0)).then_some(names);
        for number in self.by_name.get(&name).cloned().unwrap_or_default() {
            self.functions[number].calls.push(names.clone());
        }
    }

    /// The name that a whole argument is, in a function or not.
    fn name_in(&self, function: Option<usize>, text: &str) -> Written {
        let name = text
            .strip_prefix("${")
            .and_then(|text| text.strip_suffix('}'));
        if let (Some(function), Some(name)) = (function, name) {
            let mut parameters = self.functions[function].parameters.iter();
            if let Some(at) = parameters.position(|parameter| **parameter == *name) {
                return Written::Argument(function, at);
            }
        }
        Written::Named(name_of(text))
    }

    /// What a command does, and the names that it reads. `None` when it does nothing.
    fn effect(&self, command: &Command, function: Option<usize>) -> (Option<Effect>, Vec<Name>) {
        let arguments = &command.arguments;
        let name = &*command.name;
        if self.by_name.contains_key(name) {
            return (
                Some(Effect::Call(command.name.clone())),
                names_in(arguments),
            );
        }
        let all = || names_in(arguments);
        let mut written: Vec<usize> = Vec::new();
        let mut at = |places: &[usize]| {
            written.extend(places);
            let places = places.iter().filter_map(|&at| arguments.get(at));
            let names = places.map(|one| self.name_in(function, &one.text));
            names.collect::<Vec<_>>()
        };
        let what = arguments.first().map_or("", |first| &first.text);
        let is_kept = |one: &Argument| one.is("PARENT_SCOPE") || one.is("CACHE");
        let is_own = !arguments.iter().any(is_kept) && !name.contains("option");
        let last = arguments.len().saturating_sub(1);
        let outputs = match name {
            "return" => return (Some(Effect::Return), Vec::new()),
            "break" | "continue" => return (Some(Effect::Loop), Vec::new()),
            "message" => {
                let is_error = matches!(what, "FATAL_ERROR" | "SEND_ERROR");
                return (is_error.then_some(Effect::Error), Vec::new());
            }
            "set" if what.starts_with("ENV{") => return (None, Vec::new()),
            _ if [0, 1].iter().any(|&at| {
                let text = arguments.get(at).map_or("", |one| &one.text);
                matches!(name, "set" | "list" | "string") && text.starts_with("CMAKE_REQUIRED_")
            }) =>
            {
                return (None, Vec::new());
            }
            "set"
            | "unset"
            | "option"
            | "cmake_dependent_option"
            | "separate_arguments"
            | "get_filename_component" => at(&[0]),
            "get_property"
            | "get_target_property"
            | "get_source_file_property"
            | "get_directory_property" => at(&[0]),
            "math" | "aux_source_directory" => at(&[1]),
            "list" => match what {
                "LENGTH" | "GET" | "JOIN" | "FIND" | "SUBLIST" => at(&[last]),
                "TRANSFORM" | "POP_BACK" | "POP_FRONT" => named(all()),
                _ => at(&[1]),
            },
            "string" => match what {
                "REPLACE" => at(&[3]),
                "REGEX" => {
                    let is_replace = arguments.get(1).is_some_and(|one| one.is("REPLACE"));
                    let mut found = at(&[if is_replace { 4 } else { 3 }]);
                    if !is_replace && arguments.get(2).is_some_and(has_group) {
                        found.push(Written::Named(groups()));
                    }
                    found
                }
                "APPEND" | "PREPEND" | "CONCAT" => at(&[1]),
                "JOIN" | "TOUPPER" | "TOLOWER" | "STRIP" | "LENGTH" | "MAKE_C_IDENTIFIER" => {
                    at(&[2])
                }
                _ => named(all()),
            },
            "file" => match what {
                "GLOB" | "GLOB_RECURSE" | "RELATIVE_PATH" => at(&[1]),
                "TO_CMAKE_PATH" | "TO_NATIVE_PATH" | "REAL_PATH" | "READ" | "STRINGS" => at(&[2]),
                "SIZE" | "TIMESTAMP" | "SHA256" | "MD5" | "READ_SYMLINK" => at(&[2]),
                // It can be a list of files, which another command includes.
                "WRITE" if self.has_written => return (Some(Effect::Real), all()),
                _ => return (None, Vec::new()),
            },
            "cmake_parse_arguments" => {
                let prefix = if what == "PARSE_ARGV" { 2 } else { 0 };
                let prefix = arguments.get(prefix).map(|one| name_of(&one.text));
                named(vec![match prefix {
                    Some(Name::Whole(prefix)) => {
                        Name::Partial(format!("{prefix}_").into(), "".into())
                    }
                    Some(Name::Partial(start, _)) => Name::Partial(start, "".into()),
                    None => return (None, Vec::new()),
                }])
            }
            // What they say comes from the computer, and not from what they read.
            // The one of the project can do anything.
            "find_package" if self.has_package(arguments) => return (Some(Effect::Real), all()),
            "find_package" => {
                let name = match name_of(what) {
                    Name::Whole(name) => Name::Whole(format!("{name}_FOUND").into()),
                    Name::Partial(start, _) => Name::Partial(start, "_FOUND".into()),
                };
                return (
                    Some(Effect::Variables(named(vec![name]), false)),
                    Vec::new(),
                );
            }
            "pkg_check_modules" | "pkg_search_module" => {
                let name = match name_of(what) {
                    Name::Whole(name) | Name::Partial(name, _) => name,
                };
                let names = vec![Name::Partial(name, "".into())];
                return (Some(Effect::Variables(named(names), false)), Vec::new());
            }
            "cmake_path" => {
                let output = arguments.iter().position(|one| one.is("OUTPUT_VARIABLE"));
                let changes = [
                    "SET", "APPEND", "REMOVE", "REPLACE", "NORMAL", "ABSOLUTE", "RELATIVE",
                ];
                let is_change = changes.iter().any(|change| what.starts_with(change));
                at(&[output.map_or(if is_change { 1 } else { last }, |output| output + 1)])
            }
            "get_cmake_property" | "cmake_host_system_information" | "pkg_get_variable" => {
                return (Some(Effect::Variables(named(all()), true)), Vec::new());
            }
            "find_library" | "find_path" | "find_file" | "find_program" | "try_compile"
            | "try_run" | "execute_process" | "exec_program" => {
                return (Some(Effect::Variables(named(all()), false)), Vec::new());
            }
            _ if name.starts_with("check_") || name == "test_big_endian" => {
                return (Some(Effect::Variables(named(all()), false)), Vec::new());
            }
            "set_property"
            | "set_target_properties"
            | "set_source_files_properties"
            | "set_directory_properties" => {
                return match self.properties(name, arguments) {
                    Some(names) => (Some(Effect::Variables(named(names), false)), all()),
                    None => (Some(Effect::Real), all()),
                };
            }
            "configure_file" | "add_custom_command" => return (None, Vec::new()),
            _ if WITHOUT_EFFECT.contains(&name) => return (None, Vec::new()),
            _ => return (Some(Effect::Real), all()),
        };
        // What it writes doesn't need to be kept for itself, but `set(${A}_LIB b)` reads `A`.
        let mut read = Vec::new();
        for (at, argument) in arguments.iter().enumerate() {
            if written.contains(&at) {
                word_of(&argument.text, &mut 0, &mut read);
            } else {
                read.extend(names_in(std::slice::from_ref(argument)));
            }
        }
        if name.starts_with("get_") && name != "get_filename_component" {
            // A property has a name like a variable, but it isn't one.
            let properties = read.iter().filter_map(|name| match name {
                Name::Whole(name) => Some(Name::Whole(property_name(name))),
                Name::Partial(start, end) => {
                    let is_known = !start.is_empty();
                    is_known.then(|| Name::Partial(property_name(start), end.clone()))
                }
            });
            let properties: Vec<_> = properties.collect();
            read.extend(properties);
            // Its name can be anything.
            let is_unknown =
                |one: &Argument| one.kind != Kind::Bracket && one.text.starts_with("${");
            if arguments.last().is_some_and(is_unknown) {
                read.push(Name::Partial(property_name(""), "".into()));
            }
        }
        (Some(Effect::Variables(outputs, is_own)), read)
    }

    fn has_package(&self, arguments: &[Argument]) -> bool {
        let names = arguments.iter().map(|one| one.text.to_ascii_lowercase());
        !self.packages.is_empty() && names.into_iter().any(|name| self.packages.contains(&*name))
    }

    /// The names of the properties that a command changes, when none of them says how files are compiled.
    fn properties(&self, command: &str, arguments: &[Argument]) -> Option<Vec<Name>> {
        let word = if command == "set_property" {
            "PROPERTY"
        } else {
            "PROPERTIES"
        };
        let start = arguments.iter().position(|one| one.is(word))? + 1;
        let given = arguments.get(start..)?;
        // A list can hide any name.
        let is_hidden = |one: &Argument| one.kind == Kind::Bare && one.text.contains('$');
        let step = if word == "PROPERTY" {
            given.len().max(1)
        } else {
            2
        };
        if step == 2 && given.iter().any(is_hidden) && given.len() % 2 == 1 {
            return None;
        }
        let mut found = Vec::new();
        for name in given.iter().step_by(step) {
            let name = match name_of(&name.text) {
                Name::Whole(name) if READ_PROPERTIES.contains(&&*name) => return None,
                Name::Whole(name) => Name::Whole(property_name(&name)),
                Name::Partial(start, _) if start.is_empty() => return None,
                Name::Partial(start, end) => {
                    let is_read = |one: &&str| one.starts_with(&*start) && one.ends_with(&*end);
                    if READ_PROPERTIES.iter().any(is_read) {
                        return None;
                    }
                    Name::Partial(property_name(&start), end)
                }
            };
            found.push(name);
        }
        Some(found)
    }

    /// Finds all that is useful, from what changes the targets.
    pub fn find(&mut self) {
        self.names.extend(READ.iter().map(|&name| name.into()));
        let ends = READ_ENDS.iter();
        self.partial
            .extend(ends.map(|&end| ("CMAKE_".into(), end.into())));
        let mut has_changed = true;
        while has_changed {
            has_changed = false;
            for number in 0..self.facts.len() {
                if !self.facts[number].is_useful && self.has_effect(number) {
                    has_changed = true;
                    self.keep(number);
                }
                has_changed |= self.facts[number].is_useful && self.spread(number);
            }
        }
        self.next = 0;
    }

    fn has_effect(&self, number: usize) -> bool {
        let fact = &self.facts[number];
        let is_in_useful = fact
            .function
            .is_none_or(|function| self.functions[function].is_useful);
        match &fact.effect {
            Effect::Real => true,
            Effect::Return => is_in_useful || self.is_macro(fact.function),
            Effect::Error => is_in_useful,
            Effect::Loop => {
                let mut around = fact.around.map(|at| &self.arounds[at]);
                while let Some(known) = around.filter(|known| !known.is_loop) {
                    around = known.around.map(|at| &self.arounds[at]);
                }
                around.is_some_and(|known| known.is_useful)
            }
            Effect::Call(name) => {
                let functions = self.by_name.get(name).into_iter().flatten();
                functions
                    .into_iter()
                    .any(|&function| self.functions[function].is_useful)
            }
            Effect::Variables(names, is_own) => {
                (is_in_useful || !is_own || self.is_macro(fact.function))
                    && names.iter().any(|name| self.can_be_useful(name, 0))
            }
        }
    }

    fn is_macro(&self, function: Option<usize>) -> bool {
        function.is_some_and(|function| self.functions[function].is_macro)
    }

    fn can_be_useful(&self, name: &Written, depth: usize) -> bool {
        const MAX_DEPTH: usize = 8;
        let name = match name {
            Written::Named(name) => name,
            Written::Argument(function, at) => {
                let mut calls = self.functions[*function].calls.iter();
                return depth > MAX_DEPTH
                    || calls.any(|names| {
                        let name = names.as_ref().and_then(|names| names.get(*at));
                        name.is_none_or(|name| self.can_be_useful(name, depth + 1))
                    });
            }
        };
        match name {
            Name::Whole(name) => self.is_useful(name),
            Name::Partial(start, end) => {
                if start.is_empty() && end.is_empty() {
                    return true;
                }
                let is_like = |name: &Rc<str>| {
                    name.len() >= start.len() + end.len()
                        && name.starts_with(&**start)
                        && name.ends_with(&**end)
                };
                let can_be_same = |other: &(Rc<str>, Rc<str>)| {
                    (start.starts_with(&*other.0) || other.0.starts_with(&**start))
                        && (end.ends_with(&*other.1) || other.1.ends_with(&**end))
                };
                self.names.iter().any(is_like) || self.partial.iter().any(can_be_same)
            }
        }
    }

    fn keep(&mut self, number: usize) {
        let fact = &mut self.facts[number];
        fact.is_useful = true;
        let read = std::mem::take(&mut fact.read);
        let around = fact.around;
        self.add_names(read);
        self.keep_around(around);
    }

    /// A useful command makes its function useful, unless what it does is lost with it. `true` when it changes
    /// something.
    fn spread(&mut self, number: usize) -> bool {
        let fact = &self.facts[number];
        let Some(function) = fact.function else {
            return false;
        };
        let is_real = match &fact.effect {
            Effect::Real => true,
            Effect::Return | Effect::Error | Effect::Loop => false,
            Effect::Variables(_, is_own) => !is_own,
            Effect::Call(name) => {
                let mut functions = self.by_name.get(name).into_iter().flatten();
                functions.any(|&function| self.functions[function].is_real)
            }
        };
        let known = &mut self.functions[function];
        let before = (known.is_useful, known.is_real);
        known.is_real |= is_real;
        known.is_useful |= is_real || known.is_macro;
        if before == (known.is_useful, known.is_real) {
            return false;
        }
        let around = known.around.take();
        self.keep_around(around);
        true
    }

    fn keep_around(&mut self, mut around: Option<usize>) {
        while let Some(at) = around {
            if self.arounds[at].is_useful {
                break;
            }
            self.arounds[at].is_useful = true;
            around = self.arounds[at].around;
            let read = std::mem::take(&mut self.arounds[at].read);
            self.add_names(read);
        }
    }

    fn add_names(&mut self, names: Vec<Name>) {
        for name in names {
            match name {
                Name::Whole(name) => _ = self.names.insert(name),
                Name::Partial(start, end) => {
                    let known = (start, end);
                    if !self.partial.contains(&known) {
                        self.partial.push(known);
                    }
                }
            }
        }
    }

    /// The useful commands of a file. The files come in the same order as for `add`.
    pub fn only_useful(&mut self, blocks: &[Block]) -> Rc<[Block]> {
        let mut found = Vec::with_capacity(blocks.len());
        for block in blocks {
            match block {
                Block::Command(command) => {
                    if self.is_next_useful() {
                        found.push(Block::Command(command.clone()));
                    }
                }
                Block::If(sides) => {
                    let mut tests = sides.iter().filter_map(|(test, _)| test.as_ref());
                    let has_groups = |test: &Command| test.arguments.iter().any(has_group);
                    let is_test_useful = tests.any(has_groups) && self.is_next_useful();
                    let sides = sides.iter();
                    let sides = sides.map(|(test, side)| (test.clone(), self.only_useful(side)));
                    let sides: Vec<_> = sides.collect();
                    if is_test_useful || sides.iter().any(|(_, side)| !side.is_empty()) {
                        found.push(Block::If(sides));
                    }
                }
                Block::ForEach(command, body) => {
                    let body = self.only_useful(body);
                    if !body.is_empty() {
                        found.push(Block::ForEach(command.clone(), body));
                    }
                }
                Block::While(command, body) => {
                    let body = self.only_useful(body);
                    if !body.is_empty() {
                        found.push(Block::While(command.clone(), body));
                    }
                }
                Block::Scope(command, body) => {
                    let body = self.only_useful(body);
                    if !body.is_empty() {
                        found.push(Block::Scope(command.clone(), body));
                    }
                }
                Block::Function(function) => found.push(Block::Function(Rc::new(Function {
                    name: function.name.clone(),
                    parameters: function.parameters.clone(),
                    is_macro: function.is_macro,
                    has_numbers: function.has_numbers,
                    body: self.only_useful(&function.body),
                }))),
            }
        }
        found.into()
    }

    fn is_next_useful(&mut self) -> bool {
        self.next += 1;
        self.facts[self.next - 1].is_useful
    }
}

fn has_group(argument: &Argument) -> bool {
    argument.kind != Kind::Open && argument.text.contains('(')
}

/// `CMAKE_MATCH_1`, which a regular expression with a `(` gives.
fn groups() -> Name {
    Name::Partial("CMAKE_MATCH_".into(), "".into())
}

fn named(names: Vec<Name>) -> Vec<Written> {
    names.into_iter().map(Written::Named).collect()
}

fn property_name(name: &str) -> Rc<str> {
    format!("property {name}").into()
}

/// All the names that some commands read.
pub(super) fn whole_names(commands: &[Command]) -> Vec<Rc<str>> {
    let names = commands
        .iter()
        .flat_map(|command| names_in(&command.arguments));
    let names = names.filter_map(|name| match name {
        Name::Whole(name) => Some(name),
        Name::Partial(..) => None,
    });
    names.collect()
}

fn names_in(arguments: &[Argument]) -> Vec<Name> {
    let mut found = Vec::new();
    for argument in arguments {
        let start = found.len();
        names_of(&argument.text, &mut found);
        // `$<TARGET_PROPERTY:a,NAME>`
        if argument.text.contains("TARGET_PROPERTY") {
            let properties = found[start..].iter().filter_map(|name| match name {
                Name::Whole(name) => Some(Name::Whole(property_name(name))),
                Name::Partial(..) => None,
            });
            let properties: Vec<_> = properties.collect();
            found.extend(properties);
        }
    }
    found
}

/// The name that a whole argument is.
fn name_of(text: &str) -> Name {
    let Some(first) = text.find("${") else {
        return Name::Whole(text.into());
    };
    let last = text.rfind('}').map_or(text.len(), |at| at + 1);
    Name::Partial(text[..first].into(), text[last.max(first)..].into())
}

/// All the names that a text can have: `A` and `B_${A}_C` in `"x/${B_${A}_C}"`. A whole word can also be the name
/// of a variable that is read later: `foreach(name IN ITEMS A B)`, then `${${name}}`.
fn names_of(text: &str, found: &mut Vec<Name>) {
    let mut at = 0;
    let is_end = |letter: char| letter == ';' || letter.is_whitespace();
    while at < text.len() {
        let name = word_of(text, &mut at, found);
        if text[at..].chars().next().is_none_or(is_end) {
            found.extend(name);
        }
        // The rest of something that is not a name: `-l${A}.so`.
        while let Some(letter) = text[at..].chars().next().filter(|one| !is_end(*one)) {
            at += letter.len_utf8();
            word_of(text, &mut at, found);
        }
        at += text[at..].chars().next().map_or(0, char::len_utf8);
    }
}

/// The name that starts here. Those between `${` and `}` are added.
fn word_of(text: &str, at: &mut usize, found: &mut Vec<Name>) -> Option<Name> {
    let (mut start, mut end): (Option<String>, String) = (None, String::new());
    while let Some(letter) = text[*at..].chars().next() {
        let rest = &text[*at..];
        let opened = ["${", "$ENV{", "$CACHE{"]
            .iter()
            .find(|one| rest.starts_with(**one));
        if let Some(opened) = opened {
            *at += opened.len();
            let name = word_of(text, at, found);
            found.extend(name);
            while let Some(letter) = text[*at..].chars().next().filter(|one| *one != '}') {
                *at += letter.len_utf8();
                let name = word_of(text, at, found);
                found.extend(name);
            }
            *at = (*at + 1).min(text.len());
            let known = std::mem::take(&mut end);
            start.get_or_insert(known);
        } else if letter.is_ascii_alphanumeric() || letter == '_' {
            end.push(letter);
            *at += 1;
        } else {
            break;
        }
    }
    match start {
        Some(start) if start.is_empty() && end.is_empty() => None,
        Some(start) => Some(Name::Partial(start.into(), end.into())),
        None if end.is_empty() => None,
        None => Some(Name::Whole(end.into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmake::blocks::blocks;
    use crate::cmake::syntax::commands;

    /// The lines of the commands that stay.
    fn lines(text: &str) -> Vec<usize> {
        fn add(blocks: &[Block], found: &mut Vec<usize>) {
            for block in blocks {
                match block {
                    Block::Command(command) => found.push(command.line),
                    Block::If(sides) => sides.iter().for_each(|(_, side)| add(side, found)),
                    Block::ForEach(_, body) | Block::While(_, body) | Block::Scope(_, body) => {
                        add(body, found);
                    }
                    Block::Function(function) => add(&function.body, found),
                }
            }
        }
        let blocks = blocks(commands(text).0);
        let mut useful = Useful::default();
        useful.add_functions(&blocks);
        useful.add(&blocks);
        useful.find();
        let mut found = Vec::new();
        add(&useful.only_useful(&blocks), &mut found);
        found
    }

    #[test]
    fn variables() {
        let text = "set(A a.c)\nset(B b)\nif(C)\nset(D ${A})\nendif()\nset(C 1)\n\
            add_library(x ${D})\nset(E ${B})\nconfigure_file(a b)";
        assert_eq!(lines(text), [1, 4, 6, 7]);
    }

    #[test]
    fn names_with_variables() {
        let text = "set(X_LIB a)\nset(X_OTHER b)\nforeach(i X Y)\nlist(APPEND L ${${i}_LIB})\nendforeach()\n\
            foreach(n IN ITEMS P Q)\nlist(APPEND L ${${n}})\nendforeach()\nset(P 1)\nset(R 1)\nadd_library(x ${L})";
        assert_eq!(lines(text), [1, 4, 7, 9, 11]);
    }

    #[test]
    fn functions() {
        let text = "function(show)\nset(L 1)\nmessage(${L})\nendfunction()\n\
            function(add n)\nset(L a.c)\nadd_library(${n} ${L})\nendfunction()\n\
            function(get out)\nset(${out} 1 PARENT_SCOPE)\nendfunction()\n\
            show()\nadd(x)\nget(V)\nif(V)\nreturn()\nendif()";
        assert_eq!(lines(text), [6, 7, 10, 13, 14, 16]);
    }

    #[test]
    fn properties() {
        let text = "set(A 1)\nset(B 1)\nset_property(TARGET x PROPERTY MINE ${A})\n\
            set_property(TARGET x PROPERTY OTHER ${B})\nget_property(C TARGET x PROPERTY MINE)\n\
            set_target_properties(x PROPERTIES OUTPUT_NAME ${C})";
        assert_eq!(lines(text), [1, 3, 5, 6]);
    }
}
