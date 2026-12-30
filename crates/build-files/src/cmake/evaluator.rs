//! Runs the commands of the CMake files in order, for all the configurations at once: both sides of an `if` are
//! read, each with its condition.

use std::rc::Rc;

use super::blocks::{Block, Function};
use super::made::Link;
use super::names::Names;
use super::syntax::{Argument, Command, Kind};
use super::targets::Target;
use super::useful::Useful;
use super::value::{Item, SEMICOLON, hidden, hidden_letter, shown};
use super::variable::Variable;
use crate::conditions::{Conditions, Unknown, UnknownId, When};
use crate::files::{Files, joined};
use crate::hash::{HashMap, HashSet};
use crate::text::{Text, Word, has_unknown, mark, only_unknown, text_of};
use crate::{NotRead, Place, ProductKind};

/// Beyond this, a function calls itself.
const MAX_DEPTH: usize = 100;

/// The commands that one file can run, with those of the functions and the loops.
const MAX_STEPS: usize = 1_000_000;

/// The kinds of build, with their options.
pub(super) const BUILD_FLAGS: [(&str, &str); 4] = [
    ("DEBUG", "-g"),
    ("RELEASE", "-O3 -DNDEBUG"),
    ("RELWITHDEBINFO", "-O2 -g -DNDEBUG"),
    ("MINSIZEREL", "-Os -DNDEBUG"),
];

/// The names of the libraries, as Linux writes them.
const NAMES_ON_LINUX: [(&str, &str); 6] = [
    ("CMAKE_STATIC_LIBRARY_PREFIX", "lib"),
    ("CMAKE_STATIC_LIBRARY_SUFFIX", ".a"),
    ("CMAKE_SHARED_LIBRARY_PREFIX", "lib"),
    ("CMAKE_SHARED_LIBRARY_SUFFIX", ".so"),
    ("CMAKE_EXECUTABLE_SUFFIX", ""),
    ("CMAKE_CFG_INTDIR", "."),
];

/// The folders where it can be built: the first one that isn't in the project.
const BUILD_FOLDERS: [&str; 3] = ["build", "_build", "_cmake_build"];

/// A target, one of its properties, and the project that is built.
type Asking = (usize, &'static str);

/// The blocks of the files, by their path.
pub(super) type Parsed = HashMap<Rc<str>, Rc<[Block]>>;

/// With more values than this that are not always there, nobody looks at their number.
pub(super) const MOST_OPTIONAL: usize = 12;

/// The values that a command can have for the price of another command.
const VALUES_IN_STEP: usize = 8;

/// The same with more parts than this, when they depend on the configuration.
const MOST_PARTS: usize = 1000;

/// With more different texts than this, a value is not known.
const MOST_TEXTS: usize = 64;

/// The version of CMake that is supposed to read the files: a recent one.
const VERSION: &str = "3.31.0";

pub(super) struct Evaluator<'p, 'c> {
    pub conditions: &'p mut Conditions<'c>,
    pub files: &'p Files<'p>,
    /// The folder of the project: nobody knows where it is.
    pub root: UnknownId,
    /// The folder of the first `CMakeLists.txt`.
    pub top: Rc<str>,
    /// The folder where it is built, from the folder of the project.
    pub build: String,
    /// The configurations that are read: nothing is said of the others.
    pub valid: When,
    names: &'p Names,
    useful: &'p Useful,
    /// The variables of the functions and the folders that are open, the last one first looked at.
    scopes: Vec<Scope>,
    /// Those of `set(... CACHE)` and `option()`, which all the folders see.
    cache: Scope,
    /// By name, with when each one is defined, and its file.
    functions: HashMap<Rc<str>, Vec<Definition>>,
    /// The blocks of the files already read.
    pub parsed: Parsed,
    /// The same for the files that the project writes.
    pub written: Parsed,
    /// The names of the variables in these files.
    written_names: HashSet<Rc<str>>,
    /// Of the targets, the folders and the files, by their owner and their name.
    pub properties: HashMap<(Rc<str>, Rc<str>), Variable>,
    pub targets: Vec<Target>,
    pub target_names: HashMap<Rc<str>, usize>,
    /// What each target is linked with, once all the files are read.
    pub links: HashMap<usize, Rc<[Link]>>,
    /// The same for each property that says it, by its name only.
    pub asked: HashMap<Asking, Rc<[Link]>>,
    /// The values of some properties of the targets, that are the same for all those that read them.
    pub values: HashMap<(usize, &'static str), Rc<[Word]>>,
    /// What each folder of the headers is.
    pub folder_texts: HashMap<Rc<str>, KnownFolder>,
    /// The paths of what it makes.
    pub paths: HashMap<(usize, ProductKind), Rc<[Word]>>,
    /// The folder of the `CMakeLists.txt` that is read, from the folder of the project.
    pub folder: Rc<str>,
    /// The functions of the `.cmake` files, for what is read without the file that includes them.
    pub library: Rc<[(Rc<Function>, Box<str>)]>,
    pub has_library: bool,
    /// Nothing says who adds the first `CMakeLists.txt`.
    pub is_alone: bool,
    /// The `CMakeLists.txt` that can be the first one that CMake reads.
    pub projects: Rc<HashSet<Rc<str>>>,
    /// Those that are open, the last one last.
    open_folders: Vec<Rc<str>>,
    pub place: Place,
    /// The line of the file that calls the function which is running.
    pub called_from: Option<Place>,
    /// The variables of the environment whose value is proven by the project.
    pub environment: HashMap<Rc<str>, Text>,
    /// The configurations that `message(FATAL_ERROR)` refuses.
    pub refused: Vec<When>,
    pub not_read: Vec<NotRead>,
    /// The files with an `include_guard()`, and when they were read.
    pub guards: HashMap<Rc<str>, When>,
    /// The files that were read, and when.
    pub known: HashMap<Rc<str>, When>,
    /// Where the commands that follow don't run any more.
    stopped: Stopped,
    depth: usize,
    steps: usize,
    is_too_long: bool,
}

struct Scope {
    variables: HashMap<Rc<str>, Variable>,
    /// A macro has no variables: `${ARGN}` is replaced in its text. The variables are those around it.
    is_macro: bool,
    /// When it is open, for what is around it. Inside, everything runs as if it was always open: its variables
    /// are lost at the end, so what they would be in the other configurations doesn't matter.
    from: When,
    /// The same with all that is around.
    base: When,
}

impl Scope {
    fn new(from: When, base: When) -> Self {
        Self {
            variables: HashMap::default(),
            is_macro: false,
            from,
            base,
        }
    }
}

/// A function, and where it is defined.
#[derive(Clone, Debug)]
struct Definition {
    when: When,
    function: Rc<Function>,
    file: Box<str>,
}

struct Stopped {
    /// By `return()`, in the function or the file that is read.
    returned: When,
    /// By `break()` or `continue()`, in the loop that is open.
    broken: When,
    continued: When,
}

impl Default for Stopped {
    fn default() -> Self {
        Self {
            returned: When::NEVER,
            broken: When::NEVER,
            continued: When::NEVER,
        }
    }
}

/// A folder of the headers.
#[derive(Clone, Debug)]
pub(super) struct KnownFolder {
    /// How to show it.
    pub text: Rc<str>,
    /// When it is in the project.
    pub path: Option<Rc<str>>,
}

/// Where a variable is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Level {
    Here,
    Parent,
    Cache,
}

impl<'p, 'c> Evaluator<'p, 'c> {
    pub fn new(
        conditions: &'p mut Conditions<'c>,
        files: &'p Files<'p>,
        (names, useful): (&'p Names, &'p Useful),
        root: UnknownId,
        top: &str,
        parsed: Parsed,
    ) -> Self {
        let mut found = Self {
            conditions,
            files,
            root,
            top: top.into(),
            build: build_folder(files, top),
            valid: When::ALWAYS,
            names,
            useful,
            scopes: vec![Scope::new(When::ALWAYS, When::ALWAYS)],
            cache: Scope::new(When::ALWAYS, When::ALWAYS),
            functions: HashMap::default(),
            parsed,
            written: Parsed::default(),
            written_names: HashSet::default(),
            properties: HashMap::default(),
            targets: Vec::new(),
            target_names: HashMap::default(),
            links: HashMap::default(),
            asked: HashMap::default(),
            values: HashMap::default(),
            folder_texts: HashMap::default(),
            paths: HashMap::default(),
            folder: "".into(),
            library: Rc::from([]),
            has_library: false,
            is_alone: false,
            projects: Rc::default(),
            open_folders: Vec::new(),
            place: Place::default(),
            called_from: None,
            environment: HashMap::default(),
            refused: Vec::new(),
            not_read: Vec::new(),
            guards: HashMap::default(),
            known: HashMap::default(),
            stopped: Stopped::default(),
            depth: 0,
            steps: 0,
            is_too_long: false,
        };
        let mut numbers = VERSION.split('.');
        for name in ["MAJOR", "MINOR", "PATCH"] {
            let number = numbers.next().unwrap_or_default();
            found.set_known(&format!("CMAKE_{name}_VERSION"), number);
        }
        found.set_known("CMAKE_VERSION", VERSION);
        let (source, binary) = (found.absolute(top), found.absolute(&found.build));
        for (name, value) in [("SOURCE", &source), ("BINARY", &binary), ("HOME", &source)] {
            let end = if name == "HOME" { "DIRECTORY" } else { "DIR" };
            found.set_known(&format!("CMAKE_{name}_{end}"), value);
        }
        for (name, value) in NAMES_ON_LINUX {
            found.set_known(name, value);
        }
        // What CMake gives to the usual compilers.
        for (kind, flags) in BUILD_FLAGS {
            for language in ["C", "CXX", "ASM"] {
                found.set_known(&format!("CMAKE_{language}_FLAGS_{kind}"), &hidden(flags));
            }
        }
        found
    }

    /// Reports something that can't be read without running it.
    pub fn report(&mut self, reason: impl Into<String>) {
        let mut reason = reason.into();
        let place = self.place.clone();
        if let Some(from) = &self.called_from {
            reason += &format!(", called by {}:{}", from.file, from.line);
        }
        let found = NotRead { place, reason };
        if !self.not_read.contains(&found) {
            self.not_read.push(found);
        }
    }

    /// The path of a file or a folder of the project, as the variables give it.
    pub fn absolute(&self, path: &str) -> String {
        let root = mark(self.root);
        match path {
            "" => root.to_string(),
            _ => format!("{root}/{}", hidden(path)),
        }
    }

    /// The same in the folder where it is built.
    pub fn built(&self, path: &str) -> String {
        let inside = path.strip_prefix(&*self.top).unwrap_or(path);
        let inside = inside.trim_start_matches('/');
        match inside {
            "" => self.absolute(&self.build),
            _ => self.absolute(&format!("{}/{inside}", self.build)),
        }
    }

    /// A path from the folder of the project, when it is inside. A relative one starts from `folder`.
    pub fn path_from(&self, folder: &str, path: &str) -> Option<String> {
        let path = super::value::plain(path);
        if let Some(inside) = path.strip_prefix(mark(self.root)) {
            let inside = inside.trim_start_matches('/');
            return (!has_unknown(inside)).then(|| joined("", inside)).flatten();
        }
        (!has_unknown(&path))
            .then(|| joined(folder, &path))
            .flatten()
    }

    /// A path that is not known, to show it: from the folder of the project when it is inside.
    pub fn shown_path(&self, path: &str) -> String {
        let inside = path.strip_prefix(mark(self.root));
        let inside = inside.map_or(path, |inside| inside.trim_start_matches('/'));
        shown(self.conditions, inside)
    }

    /// Reads the `CMakeLists.txt` of a folder.
    pub fn read_folder(&mut self, folder: &str, now: When) -> bool {
        let path = match folder {
            "" => "CMakeLists.txt".to_owned(),
            _ => format!("{folder}/CMakeLists.txt"),
        };
        if !self.files.has(&path) {
            return false;
        }
        let around = std::mem::replace(&mut self.folder, folder.into());
        self.open_folders.push(folder.into());
        self.open_scope(now);
        let (source, binary) = (self.absolute(folder), self.built(folder));
        self.set_known("CMAKE_CURRENT_SOURCE_DIR", &source);
        self.set_known("CMAKE_CURRENT_BINARY_DIR", &binary);
        self.start_folder(&around);
        self.read_file(&path, When::ALWAYS);
        self.end_folder();
        self.scopes.pop();
        self.open_folders.pop();
        self.folder = around;
        true
    }

    /// For a `CMakeLists.txt` that nothing adds: what the projects proved, and all the functions.
    pub fn start_alone(&mut self, environment: &HashMap<Rc<str>, Text>) {
        for (name, value) in environment {
            self.environment.insert(name.clone(), value.clone());
            self.set_text(name, value.clone());
        }
        self.is_alone = true;
        self.add_library();
    }

    /// Defines the functions of the `.cmake` files, except those that are already there.
    pub fn add_library(&mut self) {
        if std::mem::replace(&mut self.has_library, true) {
            return;
        }
        for (function, file) in self.library.clone().iter() {
            let known = self.functions.entry(function.name.clone()).or_default();
            if known.is_empty() {
                known.push(Definition {
                    when: When::ALWAYS,
                    function: function.clone(),
                    file: file.clone(),
                });
            }
        }
    }

    /// Whether the `CMakeLists.txt` of a folder is being read.
    pub fn is_open(&self, folder: &str) -> bool {
        self.open_folders.iter().any(|open| **open == *folder)
    }

    /// The folders that the open `CMakeLists.txt` adds by their name.
    pub fn named_folders(&self) -> Vec<String> {
        let path = crate::files::joined(&self.folder, super::NAME).unwrap_or_default();
        let mut names = Vec::new();
        if let Some(blocks) = self.parsed.get(&*path) {
            super::blocks::added_folders(blocks, &mut names);
        }
        let names = names.iter();
        names
            .filter_map(|name| crate::files::joined(&self.folder, name))
            .collect()
    }

    /// Whether something reads a variable to say what is compiled.
    fn is_useful(&self, name: &str) -> bool {
        self.useful.is_useful(name) || self.written_names.contains(name)
    }

    /// Remembers a file that the project writes, in case another command includes it.
    pub fn write_file(&mut self, path: &str, content: &str) {
        let (commands, _) = super::syntax::commands(content);
        self.written_names
            .extend(super::useful::whole_names(&commands));
        self.written
            .insert(path.into(), super::blocks::blocks(commands));
    }

    pub fn can_read(&self, path: &str) -> bool {
        self.files.has(path) || self.written.contains_key(path)
    }

    /// Reads a file of the project. `false` when it is not there.
    pub fn read_file(&mut self, path: &str, now: When) -> bool {
        let blocks = self.parsed.get(path).or_else(|| self.written.get(path));
        let Some(blocks) = blocks.cloned() else {
            return false;
        };
        if self.depth > MAX_DEPTH {
            self.report("files or functions that need each other");
            return true;
        }
        let whole = self.whole(now);
        let known = self.known.get(path).copied().unwrap_or(When::NEVER);
        let known = self.conditions.or(known, whole);
        self.known.insert(path.into(), known);
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let names = ["CMAKE_CURRENT_LIST_DIR", "CMAKE_CURRENT_LIST_FILE"];
        let around = names.map(|name| self.scope().variables.get(name).cloned());
        let place = Place {
            file: path.into(),
            line: 0,
        };
        let place = std::mem::replace(&mut self.place, place);
        let called_from = self.called_from.take();
        let values = [self.absolute(folder), self.absolute(path)];
        for (name, value) in names.iter().zip(values) {
            self.set_known(name, &value);
        }
        self.in_frame(&blocks, now);
        for (name, value) in names.iter().zip(around) {
            self.restore(name, value);
        }
        self.called_from = called_from;
        self.place = place;
        true
    }

    /// Runs a file or a function: `return()` only leaves this one.
    fn in_frame(&mut self, blocks: &[Block], now: When) {
        let around = std::mem::take(&mut self.stopped);
        self.depth += 1;
        self.run(blocks, now);
        self.depth -= 1;
        self.stopped = around;
    }

    /// `return()` in some configurations.
    pub fn leave(&mut self, when: When) {
        self.stopped.returned = self.conditions.or(self.stopped.returned, when);
    }

    /// The configurations where the next command still runs.
    fn alive(&mut self, now: When) -> When {
        let mut now = now;
        let Stopped {
            returned,
            broken,
            continued,
        } = self.stopped;
        for stopped in [returned, broken, continued] {
            if stopped != When::NEVER {
                now = self.conditions.without(now, stopped);
            }
        }
        now
    }

    fn run(&mut self, blocks: &[Block], now: When) {
        for block in blocks {
            let now = self.alive(now);
            self.steps += 1;
            if now == When::NEVER {
                return;
            }
            if self.steps > MAX_STEPS {
                if !self.is_too_long {
                    self.report("too many commands: what comes after is not read");
                }
                self.is_too_long = true;
                return;
            }
            match block {
                Block::Command(command) => self.command(command, now),
                Block::If(sides) => {
                    let mut left = now;
                    for (test, side) in sides {
                        let here = match test {
                            Some(test) => {
                                self.place.line = test.line;
                                let test = self.test(&test.arguments, left);
                                let test = self.known_test(test);
                                let here = self.conditions.and(left, test);
                                left = self.conditions.without(left, test);
                                here
                            }
                            None => std::mem::replace(&mut left, When::NEVER),
                        };
                        if here != When::NEVER {
                            self.run(side, here);
                        }
                        if left == When::NEVER {
                            break;
                        }
                    }
                }
                Block::ForEach(command, body) => self.for_each(command, body, now),
                Block::While(command, body) => self.while_loop(command, body, now),
                Block::Function(function) => {
                    let now = self.whole(now);
                    let known = self.functions.entry(function.name.clone()).or_default();
                    for one in known.iter_mut() {
                        one.when = self.conditions.without(one.when, now);
                    }
                    known.retain(|one| one.when != When::NEVER);
                    known.push(Definition {
                        when: now,
                        function: function.clone(),
                        file: self.place.file.clone(),
                    });
                }
                Block::Scope(command, body) => {
                    let names = command
                        .arguments
                        .iter()
                        .skip_while(|one| !one.is("PROPAGATE"));
                    let base = self.whole(When::ALWAYS);
                    self.scopes.push(Scope::new(When::ALWAYS, base));
                    self.run(body, now);
                    let kept = names.skip(1).map(|one| one.text.clone());
                    let kept: Vec<_> = kept.map(|name| (self.value(&name, now), name)).collect();
                    self.scopes.pop();
                    for (value, name) in kept {
                        self.assign(&name, value, now, Level::Here);
                    }
                }
            }
        }
    }

    fn command(&mut self, command: &Command, now: When) {
        self.place.line = command.line;
        self.conditions.start_line();
        match &*command.name {
            "return" => self.leave(now),
            "break" => self.stopped.broken = self.conditions.or(self.stopped.broken, now),
            "continue" => self.stopped.continued = self.conditions.or(self.stopped.continued, now),
            name => {
                let mut left = now;
                for one in self.functions.get(name).cloned().unwrap_or_default() {
                    let when = self.known_test(one.when);
                    let here = self.conditions.and(now, when);
                    if here != When::NEVER {
                        self.call(&one, &command.arguments, here);
                        left = self.conditions.without(left, when);
                    }
                }
                if left != When::NEVER {
                    self.known_command(name, &command.arguments, left);
                }
            }
        }
        self.place.line = command.line;
    }

    /// When a function of the project exists.
    pub fn when_function(&mut self, name: &str) -> When {
        let known = self.functions.get(&*name.to_ascii_lowercase());
        let whens: Vec<_> = known.into_iter().flatten().map(|one| one.when).collect();
        let whens = whens.into_iter();
        whens.fold(When::NEVER, |any, when| self.conditions.or(any, when))
    }

    /// Calls a function by its name, as a command does.
    pub fn call_named(&mut self, name: &str, arguments: &[Argument], now: When) {
        let command = Command {
            name: name.to_ascii_lowercase().into(),
            arguments: arguments.to_vec(),
            line: self.place.line,
        };
        self.command(&command, now);
    }

    fn call(&mut self, definition: &Definition, arguments: &[Argument], now: When) {
        let function = &definition.function;
        if self.depth > MAX_DEPTH {
            return self.report(format!("a function that calls itself: {}", function.name));
        }
        let items = self.items(arguments, now);
        let mut scope = match function.is_macro {
            // It changes the variables around it.
            true => Scope::new(When::ALWAYS, self.whole(When::ALWAYS)),
            false => Scope::new(now, self.whole(now)),
        };
        scope.is_macro = function.is_macro;
        let mut add = |name: &str, value: Text, defined: When| {
            let mut variable = Variable::default();
            variable.unset(When::ALWAYS);
            variable.set(value, defined);
            scope.variables.insert(name.into(), variable);
        };
        let count = function.parameters.len();
        let (values, rest, counts) = self.positions(&items, count, function.has_numbers);
        add(
            "ARGV",
            super::value::list(self.conditions, &items),
            When::ALWAYS,
        );
        add("ARGN", rest, When::ALWAYS);
        if let Some(counts) = counts {
            add("ARGC", counts, When::ALWAYS);
        }
        for (number, (value, defined)) in values.into_iter().enumerate() {
            if let Some(name) = function.parameters.get(number) {
                add(name, value.clone(), When::ALWAYS);
            }
            if function.has_numbers {
                add(&format!("ARGV{number}"), value, defined);
            }
        }
        if !function.is_macro {
            // A macro has those of the function around it.
            let folder = definition.file.rsplit_once('/');
            let folder = self.absolute(folder.map_or("", |(folder, _)| folder));
            let file = self.absolute(&definition.file);
            for (end, value) in [
                ("", function.name.to_string()),
                ("_LIST_DIR", folder),
                ("_LIST_FILE", file),
            ] {
                let name = format!("CMAKE_CURRENT_FUNCTION{end}");
                if self.is_useful(&name) {
                    let value = Variable::new(Text::literal(value));
                    scope.variables.insert(name.into(), value);
                }
            }
        }
        let place = self.place.clone();
        self.place.file = definition.file.clone();
        let is_first = self.called_from.is_none();
        if is_first {
            self.called_from = Some(place.clone());
        }
        self.scopes.push(scope);
        if function.is_macro {
            // Its `return()` is the one of what is around it.
            self.depth += 1;
            self.run(&function.body, now);
            self.depth -= 1;
        } else {
            self.in_frame(&function.body, When::ALWAYS);
        }
        self.scopes.pop();
        if is_first {
            self.called_from = None;
        }
        self.place = place;
    }

    /// The first arguments, those after `count`, and how many there are when somebody asks for it. An argument
    /// that is not always there moves the next ones. The first ones go up to the 10th one, for `ARGV9`.
    fn positions(
        &mut self,
        items: &[Item],
        count: usize,
        has_numbers: bool,
    ) -> (Vec<(Text, When)>, Text, Option<Text>) {
        const NAMED: usize = 10;
        let length = if has_numbers { NAMED.max(count) } else { count };
        let mut found = vec![(Text::default(), When::NEVER); length];
        let mut rest = Text::default();
        let is_optional = |item: &&Item| item.when != When::ALWAYS;
        let has_numbers = has_numbers && items.iter().filter(is_optional).count() <= MOST_OPTIONAL;
        // When there are 0, 1, 2... arguments before this one.
        let mut before = vec![When::ALWAYS];
        for item in items {
            // All those that have a name are there.
            if !has_numbers && before.is_empty() {
                rest.append(item.value.clone().when(self.conditions, item.when));
                rest.push(When::ALWAYS, " ");
                continue;
            }
            before.push(When::NEVER);
            for number in (0..before.len() - 1).rev() {
                let here = self.conditions.and(before[number], item.when);
                if here == When::NEVER {
                    continue;
                }
                let value = item.value.clone().when(self.conditions, here);
                if number >= count {
                    rest.append(value.clone());
                    rest.push(When::ALWAYS, " ");
                }
                if let Some((known, defined)) = found.get_mut(number) {
                    known.append(value);
                    *defined = self.conditions.or(*defined, here);
                }
                before[number] = self.conditions.without(before[number], here);
                before[number + 1] = self.conditions.or(before[number + 1], here);
            }
            if !has_numbers
                && before[..count.min(before.len())]
                    .iter()
                    .all(|one| *one == When::NEVER)
            {
                before.clear();
            } else if !has_numbers && before.len() > count + 1 {
                // The numbers after the last name are all the same.
                let last = before.pop().unwrap_or(When::NEVER);
                before[count] = self.conditions.or(before[count], last);
            }
        }
        let counts = has_numbers.then(|| {
            let mut counts = Text::default();
            for (number, when) in before.into_iter().enumerate() {
                counts.push(when, number.to_string());
            }
            counts
        });
        (found, rest, counts)
    }

    fn for_each(&mut self, command: &Command, body: &[Block], now: When) {
        self.place.line = command.line;
        let Some((name, rest)) = command.arguments.split_first() else {
            return;
        };
        let name = name.text.clone();
        let items = match rest {
            [first, rest @ ..] if first.is("RANGE") => self.range(rest, now),
            [first, rest @ ..] if first.is("IN") => self.for_each_in(rest, now),
            _ => self.items(rest, now),
        };
        let around = self.scope().variables.get(&name).cloned();
        let broken = std::mem::replace(&mut self.stopped.broken, When::NEVER);
        let continued = std::mem::replace(&mut self.stopped.continued, When::NEVER);
        for item in items {
            let mut here = self.conditions.and(now, item.when);
            // `foreach(file ${FILES})`, when the user can give `FILES`, or not.
            if let Some(option) = item.always().and_then(|text| only_unknown(&text)) {
                let empty = self.conditions.is_empty(option);
                here = self.conditions.without(here, empty);
            }
            let here = self.alive(here);
            if here == When::NEVER {
                continue;
            }
            // The body only runs with it: what it was before doesn't matter.
            let variables = &mut self.scope().variables;
            variables.insert(name.clone(), Variable::new(item.value));
            self.run(body, here);
            self.stopped.continued = When::NEVER;
        }
        (self.stopped.broken, self.stopped.continued) = (broken, continued);
        // Its variable is only there in the loop.
        self.restore(&name, around);
    }

    /// `foreach(a IN LISTS A B ITEMS c d)`
    fn for_each_in(&mut self, rest: &[Argument], now: When) -> Vec<Item> {
        let mut found = Vec::new();
        let mut is_list = false;
        for argument in rest {
            if argument.is("LISTS") || argument.is("ITEMS") || argument.is("ZIP_LISTS") {
                is_list = argument.is("LISTS");
                continue;
            }
            for item in self.items(std::slice::from_ref(argument), now) {
                let name = item.always().filter(|_| is_list);
                let Some(name) = name else {
                    if !is_list {
                        found.push(item);
                    }
                    continue;
                };
                let value = self.value(&name, now);
                for mut word in self.words(&value) {
                    word.when = self.conditions.and(word.when, item.when);
                    found.push(Item::word(word));
                }
            }
        }
        found
    }

    fn range(&mut self, rest: &[Argument], now: When) -> Vec<Item> {
        const MOST: i64 = 10_000;
        let items = self.items(rest, now);
        let numbers = items.iter().map(|item| item.always()?.parse().ok());
        let numbers: Option<Vec<i64>> = numbers.collect();
        let (from, to, step) = match numbers.as_deref() {
            Some([to]) => (0, *to, 1),
            Some([from, to]) => (*from, *to, 1),
            Some([from, to, step]) if *step != 0 => (*from, *to, step.abs()),
            _ => {
                self.report("a loop on numbers that are not known");
                return Vec::new();
            }
        };
        let count = (to - from).abs() / step;
        let step = if to < from { -step } else { step };
        let numbers = (0..=count.min(MOST)).map(|number| from + number * step);
        let words = numbers.map(|number| Word::new(When::ALWAYS, number.to_string()));
        words.map(Item::word).collect()
    }

    fn while_loop(&mut self, command: &Command, body: &[Block], now: When) {
        const MOST: usize = 1000;
        let broken = std::mem::replace(&mut self.stopped.broken, When::NEVER);
        let continued = std::mem::replace(&mut self.stopped.continued, When::NEVER);
        let mut here = now;
        for turn in 0.. {
            self.place.line = command.line;
            let test = self.test(&command.arguments, here);
            here = self.conditions.and(here, test);
            here = self.alive(here);
            if here == When::NEVER {
                break;
            }
            if turn == MOST {
                self.report("a loop that never ends");
                break;
            }
            let before = self.steps;
            self.run(body, here);
            self.stopped.continued = When::NEVER;
            // What is tested is not known: more turns would give the same.
            if test != When::ALWAYS && turn > 20 || self.steps == before {
                break;
            }
        }
        (self.stopped.broken, self.stopped.continued) = (broken, continued);
    }

    // The variables.

    fn open_scope(&mut self, now: When) {
        let base = self.whole(now);
        self.scopes.push(Scope::new(now, base));
    }

    /// The whole condition of what a command does outside of the variables of its function.
    pub fn whole(&mut self, now: When) -> When {
        let base = self.scopes.last().map_or(When::ALWAYS, |scope| scope.base);
        self.conditions.and(base, now)
    }

    /// A test, where what is already known doesn't count.
    pub fn known_test(&mut self, test: When) -> When {
        let base = self.scopes.last().map_or(When::ALWAYS, |scope| scope.base);
        match test {
            When::ALWAYS | When::NEVER => test,
            _ if base == When::ALWAYS => test,
            _ => self.conditions.simplify(test, base),
        }
    }

    /// The scope that a command changes: a macro uses the one around it.
    fn scope(&mut self) -> &mut Scope {
        let number = self.scopes.iter().rposition(|scope| !scope.is_macro);
        &mut self.scopes[number.unwrap_or_default()]
    }

    /// The scopes that a command sees, the first one first, then the cache at the end. The arguments of a macro are
    /// only for its own commands.
    fn seen(&self) -> impl Iterator<Item = Option<usize>> + use<> {
        let last = self.scopes.len() - 1;
        let is_seen = |(at, scope): &(usize, &Scope)| *at == last || !scope.is_macro;
        let seen = self.scopes.iter().enumerate().rev().filter(is_seen);
        let seen: Vec<_> = seen.map(|(at, _)| Some(at)).chain([None]).collect();
        seen.into_iter()
    }

    fn variables(&mut self, scope: Option<usize>) -> &mut HashMap<Rc<str>, Variable> {
        match scope {
            Some(at) => &mut self.scopes[at].variables,
            None => &mut self.cache.variables,
        }
    }

    /// Whether a command has already changed a variable, in some configurations at least.
    pub fn has(&mut self, name: &str) -> bool {
        self.seen()
            .any(|scope| self.variables(scope).contains_key(name))
    }

    /// Gives back to a variable what it was before.
    fn restore(&mut self, name: &str, before: Option<Variable>) {
        match before {
            Some(variable) => _ = self.scope().variables.insert(name.into(), variable),
            None => _ = self.scope().variables.remove(name),
        }
    }

    pub fn set_known(&mut self, name: &str, value: &str) {
        self.set_text(name, Text::literal(value));
    }

    pub fn set_text(&mut self, name: &str, value: Text) {
        self.scope()
            .variables
            .insert(name.into(), Variable::new(value));
    }

    /// The variable that a command changes, with the condition for its scope.
    fn changed_variable(&mut self, name: &str, now: When, level: Level) -> (&mut Variable, When) {
        let (scope, now) = match level {
            Level::Here => (self.seen_own(0), now),
            Level::Cache => (None, self.whole(now)),
            Level::Parent => {
                let own = self.seen_own(0);
                let from = own.map_or(When::ALWAYS, |own| self.scopes[own].from);
                (self.seen_own(1).or(own), self.conditions.and(from, now))
            }
        };
        let variables = self.variables(scope);
        if !variables.contains_key(name) {
            variables.insert(name.into(), Variable::default());
        }
        let variable = variables.get_mut(name).expect("it was just added");
        (variable, now)
    }

    /// The scope that has the variables of the commands, or the one of who calls it.
    fn seen_own(&self, above: usize) -> Option<usize> {
        let scopes = self.scopes.iter().enumerate().rev();
        let mut scopes = scopes.filter(|(_, scope)| !scope.is_macro);
        scopes.nth(above).map(|(at, _)| at)
    }

    /// Gives a value to a variable in some configurations.
    pub fn assign(&mut self, name: &str, value: Text, now: When, level: Level) {
        if self.is_useful(name) {
            let (variable, now) = self.changed_variable(name, now, level);
            variable.set(value, now);
        }
    }

    /// `unset(NAME)`: it is then known to be empty.
    pub fn unset(&mut self, name: &str, now: When, level: Level) {
        if self.is_useful(name) {
            let (variable, now) = self.changed_variable(name, now, level);
            variable.unset(now);
        }
    }

    /// Adds some values at the end of a list.
    pub fn append(&mut self, name: &str, value: Text, now: When) {
        if self.is_useful(name) {
            let (variable, now) = self.changed_variable(name, now, Level::Here);
            variable.add(value, now);
        }
    }

    /// Adds a text at the end of another one.
    pub fn append_text(&mut self, name: &str, value: Text, now: When) {
        if self.is_useful(name) {
            let (variable, now) = self.changed_variable(name, now, Level::Here);
            variable.add_text(value, now);
        }
    }

    pub fn option(&mut self, name: &str) -> UnknownId {
        self.conditions.unknown(Unknown::Option(name.into()))
    }

    /// The value of a variable. One that no file sets is an option: the user can give it.
    pub fn value(&mut self, name: &str, now: When) -> Text {
        if name == "CMAKE_CURRENT_LIST_LINE" {
            return Text::literal(self.place.line.to_string());
        }
        if now == When::NEVER {
            return Text::default();
        }
        // The scopes that say what it is, and where they don't.
        let mut read = Vec::new();
        let mut left = now;
        for scope in self.seen() {
            let variables = match scope {
                Some(at) => &self.scopes[at].variables,
                None => &self.cache.variables,
            };
            if let Some(variable) = variables.get(name) {
                let needed = variable.needed(self.conditions, left);
                read.push((scope, needed));
                left = needed.left;
                if left == When::NEVER {
                    break;
                }
            }
        }
        let mut value = match left {
            When::NEVER => Text::default(),
            _ => self.value_without_command(name),
        };
        for (scope, needed) in read.into_iter().rev() {
            let variables = match scope {
                Some(at) => &mut self.scopes[at].variables,
                None => &mut self.cache.variables,
            };
            if let Some(variable) = variables.get_mut(name) {
                value = variable.read(self.conditions, needed, now, value);
            }
        }
        value
    }

    /// Where no command gives it a value, it is an option that the user can give, unless the project only uses it
    /// for itself.
    fn value_without_command(&mut self, name: &str) -> Text {
        // What `cmake_parse_arguments` and the functions leave out.
        let is_own = name.starts_with("ARG") && name[3..].starts_with(['V', 'N', 'C']);
        if is_own || has_unknown(name) || self.names.is_own(name) {
            return Text::default();
        }
        let option = self.option(name);
        Text::literal(hidden(&text_of(self.conditions, option)))
    }

    /// When some command gives a value to a variable, and where none of them says it.
    fn defined_by_commands(&mut self, name: &str, now: When) -> (When, When) {
        let (mut found, mut left) = (When::NEVER, now);
        for scope in self.seen() {
            let variables = match scope {
                Some(at) => &self.scopes[at].variables,
                None => &self.cache.variables,
            };
            if let Some(variable) = variables.get(name) {
                let (here, rest) = variable.defined(self.conditions, left);
                found = self.conditions.or(found, here);
                left = rest;
            }
            if left == When::NEVER {
                break;
            }
        }
        (found, left)
    }

    /// When some command gives a value to a variable.
    pub fn when_defined(&mut self, name: &str, now: When) -> When {
        self.defined_by_commands(name, now).0
    }

    /// The same, or when the user gives it.
    pub fn when_known(&mut self, name: &str, now: When) -> When {
        let (found, left) = self.defined_by_commands(name, now);
        if left == When::NEVER || self.names.is_own(name) {
            return found;
        }
        let option = self.option(name);
        let is_set = self.conditions.is_set(option);
        let is_set = self.conditions.and(is_set, left);
        self.conditions.or(found, is_set)
    }

    /// Says that a variable gets a value that nobody knows, such as the result of a command.
    pub fn assign_unknown(&mut self, name: &str, now: When) {
        let option = self.option(name);
        let value = Text::literal(hidden(&text_of(self.conditions, option)));
        self.assign(name, value, now, Level::Here);
    }

    /// The same, unless the variable already has one: `find_library` keeps it.
    pub fn assign_missing(&mut self, name: &str, now: When) {
        let known = self.when_defined(name, now);
        let missing = self.conditions.without(now, known);
        if missing != When::NEVER {
            self.assign_unknown(name, missing);
        }
    }

    // The arguments.

    /// Replaces the variables of a text, and its `\`.
    pub fn expand(&mut self, text: &str, now: When) -> Text {
        let mut at = 0;
        self.expand_until(text, &mut at, false, now)
    }

    /// Stops at the `}` of a name.
    fn expand_until(&mut self, text: &str, at: &mut usize, is_name: bool, now: When) -> Text {
        let mut found = Text::default();
        let mut known = String::new();
        while let Some(letter) = text[*at..].chars().next() {
            let rest = &text[*at..];
            if is_name && letter == '}' {
                break;
            }
            let start = ["${", "$ENV{", "$CACHE{"]
                .iter()
                .find(|start| rest.starts_with(**start));
            if let Some(start) = start {
                *at += start.len();
                let name = self.expand_until(text, at, true, now);
                if !text[*at..].starts_with('}') {
                    known += start;
                    found.push(When::ALWAYS, std::mem::take(&mut known));
                    found.append(name);
                    continue;
                }
                *at += 1;
                let has_more = *at < text.len();
                let is_alone = known.is_empty() && found.pieces.is_empty() && !has_more;
                found.push(When::ALWAYS, std::mem::take(&mut known));
                let value = self.value_of(start, &name, now);
                found.append(match is_alone {
                    true => value,
                    false => value.tight(self.conditions),
                });
                continue;
            }
            *at += letter.len_utf8();
            if letter != '\\' {
                known.push(if letter == ';' {
                    ' '
                } else {
                    hidden_letter(letter)
                });
                continue;
            }
            let Some(next) = text[*at..].chars().next() else {
                known.push(letter);
                break;
            };
            *at += next.len_utf8();
            match next {
                'n' => known.push(hidden_letter('\n')),
                't' => known.push(hidden_letter('\t')),
                'r' => {}
                // A `;` between the values of a list stays hidden.
                ';' => known.push(SEMICOLON),
                other => known.push(hidden_letter(other)),
            }
        }
        found.push(When::ALWAYS, known);
        found
    }

    fn value_of(&mut self, start: &str, name: &Text, now: When) -> Text {
        if start == "$ENV{" {
            let shown = name.always().map(|name| shown(self.conditions, &name));
            let shown = shown.unwrap_or_default();
            if let Some(known) = self.environment.get(&*shown) {
                return known.clone();
            }
            let unknown = Unknown::Option(format!("ENV{{{shown}}}").into());
            let unknown = self.conditions.unknown(unknown);
            return Text::literal(hidden(&text_of(self.conditions, unknown)));
        }
        if let Some(name) = name.always() {
            return self.value(&name, now);
        }
        let mut found = Text::default();
        for name in self.exact_choices(name) {
            let when = self.conditions.and(name.when, now);
            if when != When::NEVER {
                let value = self.value(&name.text, when);
                found.append(value.when(self.conditions, name.when));
            }
        }
        found
    }

    /// The text of one argument.
    pub fn argument(&mut self, argument: &Argument, now: When) -> Text {
        match argument.kind {
            Kind::Bracket => Text::literal(super::value::hidden(&argument.text)),
            _ => self.expand(&argument.text, now),
        }
    }

    /// The arguments as the command receives them: a list without quotes gives several ones.
    pub fn items(&mut self, arguments: &[Argument], now: When) -> Vec<Item> {
        let mut found = Vec::with_capacity(arguments.len());
        for argument in arguments {
            let value = self.argument(argument, now);
            if argument.kind != Kind::Bare {
                found.push(Item::new(When::ALWAYS, value));
                continue;
            }
            let mut words = self.words(&value);
            words.retain(|word| !self.conditions.are_never_both(word.when, now));
            match self.choice(&words, now) {
                Some(choice) => found.push(choice),
                None => found.extend(words.into_iter().map(Item::word)),
            }
        }
        found
    }

    /// The words that are never there together are only one argument.
    fn choice(&mut self, words: &[Word], now: When) -> Option<Item> {
        const MOST: usize = 32;
        if !(2..=MOST).contains(&words.len()) {
            return None;
        }
        let mut when = When::NEVER;
        for word in words {
            if !self.conditions.are_never_both(when, word.when) {
                return None;
            }
            when = self.conditions.or(when, word.when);
        }
        let missing = self.conditions.without(now, when);
        Some(Item {
            when: if missing == When::NEVER {
                When::ALWAYS
            } else {
                when
            },
            value: Text {
                pieces: words.to_vec(),
            },
            is_choice: true,
        })
    }

    /// The different texts of an argument.
    pub fn choices_of(&mut self, item: &Item, now: When) -> Vec<Word> {
        let when = self.conditions.and(item.when, now);
        let mut choices = self.exact_choices(&item.value);
        for choice in &mut choices {
            choice.when = self.conditions.and(choice.when, when);
        }
        choices.retain(|choice| choice.when != When::NEVER);
        choices
    }

    /// Cuts the arguments that are one of several words: some of them can be `PUBLIC`, or another word that says
    /// what the next ones are.
    pub fn split(&mut self, items: &[Item]) -> Vec<Item> {
        let mut found = Vec::with_capacity(items.len());
        for item in items {
            if !item.is_choice {
                found.push(item.clone());
                continue;
            }
            for word in item.value.pieces.iter().cloned() {
                let when = self.conditions.and(word.when, item.when);
                found.push(Item::word(Word::new(when, word.text)));
            }
        }
        found
    }

    /// Gives a value to something that is only true or false, in some configurations.
    pub fn switch(&mut self, known: When, now: When, is_on: bool) -> When {
        match is_on {
            true => self.conditions.or(known, now),
            false => self.conditions.without(known, now),
        }
    }

    /// The same, where a text between quotes also gives its values: for lists of files.
    pub fn values(&mut self, items: &[Item], now: When) -> Vec<Word> {
        let mut found = Vec::with_capacity(items.len());
        for item in items {
            for mut word in self.words(&item.value) {
                word.when = self.conditions.and(word.when, item.when);
                if !self.conditions.are_never_both(word.when, now) {
                    found.push(word);
                }
            }
        }
        found
    }

    /// The values of a list. When there are too many different ones, it is only one unknown.
    pub fn words(&mut self, text: &Text) -> Vec<Word> {
        // A list that is twice as long after each turn of a loop has no end.
        self.steps += text.pieces.len() / VALUES_IN_STEP;
        text.words_with(self.conditions, MOST_TEXTS)
            .unwrap_or_else(|| {
                let shown = shown(self.conditions, &text.describe(self.conditions));
                self.report("too many different values");
                vec![Word::new(When::ALWAYS, self.unknown_text(shown))]
            })
    }

    pub fn exact_choices(&mut self, text: &Text) -> Vec<Word> {
        // The usual case, even for a long text.
        if let Some(text) = text.always() {
            return vec![Word::new(When::ALWAYS, text)];
        }
        let count = text.pieces.len();
        self.steps += count;
        let choices = (count <= MOST_PARTS).then(|| text.exact_choices(self.conditions));
        choices.flatten().unwrap_or_else(|| {
            let shown = shown(self.conditions, &text.describe(self.conditions));
            self.report("too many different values");
            vec![Word::new(When::ALWAYS, self.unknown_text(shown))]
        })
    }

    /// Something that is not known, with a name to show it.
    pub fn unknown_text(&mut self, name: String) -> String {
        let unknown = self.conditions.unknown(Unknown::Text(name.into()));
        hidden(&text_of(self.conditions, unknown))
    }

    /// The option that a text is, when it is nothing else.
    pub fn only_option(&self, text: &str) -> Option<UnknownId> {
        only_unknown(text)
    }
}

pub(super) fn build_folder(files: &Files, top: &str) -> String {
    let mut paths = BUILD_FOLDERS.map(|name| match top {
        "" => name.to_owned(),
        _ => format!("{top}/{name}"),
    });
    let free = paths.iter().position(|path| !files.has_folder(path));
    std::mem::take(&mut paths[free.unwrap_or(0)])
}
