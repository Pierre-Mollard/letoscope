//! The functions of Meson.

use std::rc::Rc;

use super::evaluator::{BUILD, Evaluator, inside};
use super::options::Choices;
use super::syntax::Arguments;
use super::value::{Cases, Dictionary, Library, Object, Parts, Source, Value};
use crate::conditions::{Test, Unknown, When};
use crate::text::{are_same, can_be_same, describe, has_unknown, only_unknown};

/// Those that can't change what is compiled. Their arguments are not even read.
const WITHOUT_EFFECT: [&str; 21] = [
    "add_devenv",
    "add_global_link_arguments",
    "add_project_dependencies",
    "add_project_link_arguments",
    "add_test_setup",
    "alias_target",
    "debug",
    "install_data",
    "install_emptydir",
    "install_headers",
    "install_man",
    "install_subdir",
    "install_symlink",
    "message",
    "run_target",
    "summary",
    "warning",
    "unset_variable",
    "expect_error",
    "structured_sources",
    "exception",
];

impl Evaluator<'_, '_> {
    /// Only text and values: what a function without a result gives.
    fn nothing(now: When) -> Cases {
        Cases::one(now, Value::Nothing)
    }

    pub fn call(&mut self, name: &str, arguments: &Arguments, now: When) -> Cases {
        if WITHOUT_EFFECT.contains(&name) {
            return Self::nothing(now);
        }
        match name {
            "project" => {
                if let Some((_, name)) = self.first_text(arguments, now).pop() {
                    self.scope.name = name;
                }
                if let Some((_, version)) = self.named_texts(arguments, "version", now).pop() {
                    self.scope.version = version;
                }
                Self::nothing(now)
            }
            // `test('name', executable(...))`
            "test" | "benchmark" => {
                self.all_values(&arguments.values, now);
                Self::nothing(now)
            }
            "get_option" => self.option_value(arguments, now),
            "files" => {
                let mut found = Vec::new();
                for node in &arguments.values {
                    for source in self.sources_of(node, now) {
                        found.push(match source {
                            (when, Source::File(path)) => (when, Value::File(path)),
                            (when, Source::Made(path)) => {
                                (when, Value::Object(Object::Made([path].into())))
                            }
                        });
                    }
                }
                Cases::one(now, Value::List(found.into()))
            }
            "include_directories" => self.include_directories(arguments, now),
            "subdir" => {
                self.subdir(arguments, now);
                Self::nothing(now)
            }
            "subdir_done" => {
                self.end_file(now);
                Self::nothing(now)
            }
            "error" => {
                self.refuse(now);
                Self::nothing(now)
            }
            "assert" => {
                if let Some(test) = arguments.values.first() {
                    let is_true = self.truth_of(test, now);
                    let not = self.conditions.without(now, is_true);
                    self.refuse(not);
                }
                Self::nothing(now)
            }
            "executable" | "library" | "static_library" | "shared_library" | "shared_module"
            | "both_libraries" | "build_target" => self.add_target(name, arguments, now),
            "declare_dependency" => self.declare_dependency(arguments, now),
            "dependency" => self.dependency(arguments, now),
            "subproject" => self.subproject(arguments, now),
            "find_program" => self.find_program(arguments, now),
            "custom_target" | "configure_file" | "vcs_tag" => self.made_files(arguments, now),
            "generator" => {
                let output = self.named_texts(arguments, "output", now);
                let output: Vec<_> = output.into_iter().map(|(_, text)| text).collect();
                Cases::one(now, Value::Object(Object::Generator(output.into())))
            }
            "configuration_data" => {
                let mut known = Dictionary::default();
                if let Some(node) = arguments.values.first() {
                    for (when, value) in self.value(node, now).0 {
                        if let Value::Dictionary(all) = value {
                            for (there, key, value) in &all.entries {
                                let here = self.conditions.and(when, *there);
                                known.set(self.conditions, key.clone(), value.clone(), here);
                            }
                        }
                    }
                }
                self.data.push(known);
                Cases::one(now, Value::Object(Object::Data(self.data.len() - 1)))
            }
            "import" => {
                let name = self.first_text(arguments, now).pop();
                let name = name.map_or_else(|| "".into(), |(_, name)| name);
                Cases::one(now, Value::Object(Object::Module(name)))
            }
            "add_project_arguments" | "add_global_arguments" => {
                let languages = self.named_texts(arguments, "language", now);
                for (when, value) in self.all_values(&arguments.values, now) {
                    let text = self.text_in(&value);
                    for (there, language) in &languages {
                        let here = self.conditions.and(when, *there);
                        if here != When::NEVER {
                            let one = (here, language.clone(), text.clone());
                            self.scope.arguments.push(one);
                        }
                    }
                }
                Self::nothing(now)
            }
            "add_languages" => {
                let names = self.first_text(arguments, now);
                let (must, _) = self.needed(arguments, now);
                let name = names.first().map_or("c", |(_, name)| &**name).to_owned();
                let is_there = self.test(format!("the compiler of {name} is there"));
                let is_there = self.conditions.or(must, is_there);
                Cases::one(now, Value::Bool(is_there))
            }
            "run_command" => {
                let mut words = Vec::new();
                for (_, value) in self.all_values(&arguments.values, now) {
                    words.push(self.name_of(&value));
                }
                let command = Unknown::Shell(words.join(" ").into()).to_string();
                Cases::one(now, Value::Object(Object::Unknown(command.into())))
            }
            "join_paths" => {
                let mut found = Cases::text(now, "");
                for node in &arguments.values {
                    for (when, value) in self.all_values(std::slice::from_ref(node), now) {
                        let text = self.text_in(&value);
                        let root = crate::text::mark(self.root);
                        let next = Cases::text(when, text);
                        // The elements of a list come one after the other.
                        let left = self.conditions.without(now, when);
                        let same = found.inside(self.conditions, left);
                        let joined = self.for_pairs(found, next, |_, when, one, other| {
                            let (Value::Text(one), Value::Text(other)) = (one, other) else {
                                return Cases::default();
                            };
                            Cases::text(when, super::evaluator::joined_paths(&one, &other, root))
                        });
                        let mut all = joined.0;
                        all.extend(same.0);
                        found = self.together(all, "a path");
                    }
                }
                found
            }
            "set_variable" => {
                let value = match arguments.values.get(1) {
                    Some(node) => self.value(node, now),
                    None => Self::nothing(now),
                };
                for (when, name) in self.first_text(arguments, now) {
                    let value = value.inside(self.conditions, when);
                    self.assign(&name, value, when);
                }
                Self::nothing(now)
            }
            "get_variable" => {
                let mut found = Vec::new();
                for (when, name) in self.first_text(arguments, now) {
                    let known = self.variables_like(&name, when);
                    let there = known.when(self.conditions);
                    let left = self.conditions.without(when, there);
                    found.extend(known.0);
                    if let Some(node) = arguments.values.get(1) {
                        found.extend(self.value(node, left).0);
                    }
                }
                self.together(found, "get_variable")
            }
            "is_variable" => {
                let mut is_there = When::NEVER;
                for (when, name) in self.first_text(arguments, now) {
                    let known = self.scope.variables.get(&name).cloned().unwrap_or_default();
                    let there = known.when(self.conditions);
                    let here = self.conditions.and(there, when);
                    is_there = self.conditions.or(is_there, here);
                }
                Cases::one(now, Value::Bool(is_there))
            }
            "range" => {
                let mut ends = Vec::new();
                for (_, value) in self.all_values(&arguments.values, now) {
                    if let Value::Number(number) = value {
                        ends.push(number);
                    }
                }
                const MOST: i64 = 10_000;
                let (start, end, step) = match ends[..] {
                    [end] => (0, end, 1),
                    [start, end] => (start, end, 1),
                    [start, end, step] => (start, end, step.max(1)),
                    _ => (0, 0, 1),
                };
                let numbers = (start..end.min(start + MOST)).step_by(step as usize);
                let numbers = numbers.map(|number| (When::ALWAYS, Value::Number(number)));
                Cases::one(now, Value::List(Rc::new(numbers.collect())))
            }
            "environment" => Cases::one(now, Value::Object(Object::Unknown("environment".into()))),
            "disabler" => Cases::one(now, self.outside("", When::NEVER)),
            _ => {
                self.report(format!("a function that is not known: {name}"));
                Cases::one(now, Value::Object(Object::Unknown(name.into())))
            }
        }
    }

    /// Adds some configurations that the project refuses. They only make the other conditions shorter, so those that
    /// are long to say are left out.
    pub fn refuse(&mut self, now: When) {
        const MOST: usize = 60;
        let all = self.conditions.or(self.refused, now);
        if self.conditions.length(all) <= MOST {
            self.refused = all;
        }
    }

    fn option_value(&mut self, arguments: &Arguments, now: When) -> Cases {
        let mut found = Vec::new();
        for (when, name) in self.first_text(arguments, now) {
            let name = describe(self.conditions, &name);
            // The options of a project inside this one have its name before them.
            let shown = match &*self.scope.name {
                _ if self.scope.top == self.top => name.clone(),
                project => format!("{project}:{name}"),
            };
            let choices = self.scope.options.get(&*name).cloned();
            let option = self
                .conditions
                .unknown(Unknown::Option(shown.as_str().into()));
            let value = match choices.unwrap_or(Choices::Text) {
                Choices::Bool(usual) => Value::Bool(self.conditions.is_on(option, usual)),
                Choices::Feature => {
                    let enabled = self.conditions.is(option, "enabled");
                    let disabled = self.conditions.is(option, "disabled");
                    Value::Object(Object::Feature(enabled, disabled))
                }
                Choices::Several(choices) if choices.is_empty() => {
                    Value::Object(Object::Unknown(shown.into()))
                }
                Choices::Several(choices) => {
                    let text = crate::text::text_of(self.conditions, option);
                    let choices = choices.into_iter().map(|choice| {
                        let is_there = self.contains(&text, &choice);
                        (is_there, Value::Text(choice))
                    });
                    Value::List(Rc::new(choices.collect()))
                }
                Choices::Text => self.unknown_option(&shown),
            };
            found.push((when, value));
        }
        self.together(found, "an option")
    }

    /// `required`: when it must be there, and when nobody looks for it.
    pub fn needed(&mut self, arguments: &Arguments, now: When) -> (When, When) {
        let Some(values) = self.named(arguments, "required", now) else {
            return (now, When::NEVER);
        };
        let (mut must, mut off) = (When::NEVER, When::NEVER);
        for (when, value) in values.0 {
            let (enabled, disabled) = match value {
                Value::Object(Object::Feature(enabled, disabled)) => (enabled, disabled),
                value => (self.truth(&Cases::one(When::ALWAYS, value)), When::NEVER),
            };
            let enabled = self.conditions.and(when, enabled);
            let disabled = self.conditions.and(when, disabled);
            must = self.conditions.or(must, enabled);
            off = self.conditions.or(off, disabled);
        }
        (must, off)
    }

    fn include_directories(&mut self, arguments: &Arguments, now: When) -> Cases {
        let is_system = match self.named(arguments, "is_system", now) {
            Some(value) => self.truth(&value) != When::NEVER,
            None => false,
        };
        let mut found = Vec::new();
        for (when, value) in self.all_values(&arguments.values, now) {
            for (when, path) in self.folders_of(value, when) {
                let folders = Object::Folders([path].into(), is_system);
                found.push((when, Value::Object(folders)));
            }
        }
        if let [(when, folders)] = &found[..]
            && *when == now
        {
            return Cases::one(now, folders.clone());
        }
        Cases::one(now, Value::List(found.into()))
    }

    /// The folders that a text can be.
    pub fn folders_of(&mut self, value: Value, when: When) -> Vec<(When, Rc<str>)> {
        let text = self.text_in(&value);
        let folder = self.folder.clone();
        let Some(path) = self.path_from(&folder, &text) else {
            // Outside of the project.
            return vec![(when, text)];
        };
        let mut paths = self.paths_like(&path, when);
        if has_unknown(&path) {
            paths.retain(|(_, path)| self.files.has_folder(path));
        }
        paths
            .into_iter()
            .map(|(when, path)| (when, path.into()))
            .collect()
    }

    fn subdir(&mut self, arguments: &Arguments, now: When) {
        let mut now = now;
        // `if_found: library`
        if let Some(needed) = self.named(arguments, "if_found", now) {
            for (when, value) in self.flat(needed) {
                let is_there = self.is_found(&value);
                let not = self.conditions.without(when, is_there);
                now = self.conditions.without(now, not);
            }
        }
        for (when, name) in self.first_text(arguments, now) {
            let folder = self.folder.clone();
            let Some(path) = self.path_from(&folder, &name) else {
                continue;
            };
            let mut has_one = false;
            for (when, path) in self.paths_like(&path, when) {
                has_one |= self.read_folder(&path, when);
            }
            if !has_one {
                let shown = describe(self.conditions, &name);
                self.report(format!("a folder without its meson.build: {shown}"));
            }
        }
    }

    /// When a library or a program is there.
    pub fn is_found(&mut self, value: &Value) -> When {
        match value {
            Value::Object(Object::Library(library)) => library.found,
            Value::Object(Object::Program(found, _)) => *found,
            Value::Object(Object::Project(name)) if name.is_empty() => When::NEVER,
            Value::Object(Object::Unknown(name)) => {
                let name = name.clone();
                self.test(format!("{name} is there"))
            }
            _ => When::ALWAYS,
        }
    }

    fn declare_dependency(&mut self, arguments: &Arguments, now: When) -> Cases {
        let mut parts = Parts::default();
        self.add_parts(arguments, &mut parts, now);
        let options = self.named_texts(arguments, "compile_args", now);
        // Its own options come before those of the libraries that it uses.
        parts.options.splice(0..0, options);
        let sources = self.named(arguments, "sources", now).unwrap_or_default();
        for (when, value) in self.flat(sources) {
            let sources = self.source(value, when);
            parts.sources.extend(sources);
        }
        let library = Library {
            name: "internal".into(),
            found: When::ALWAYS,
            parts,
        };
        Cases::one(now, Value::Object(Object::Library(library.into())))
    }

    fn dependency(&mut self, arguments: &Arguments, now: When) -> Cases {
        let mut names = Vec::new();
        for (when, value) in self.all_values(&arguments.values, now) {
            names.push((when, self.text_in(&value)));
        }
        let Some((_, name)) = names.first().cloned() else {
            return Cases::one(now, self.outside("", When::NEVER));
        };
        if name.is_empty() {
            return Cases::one(now, self.outside("", When::NEVER));
        }
        let shown = describe(self.conditions, &name);
        let (must, off) = self.needed(arguments, now);
        // The project gives it itself.
        for (_, name) in &names {
            if let Some(known) = self.given.get(name).cloned() {
                let known = known.inside(self.conditions, now);
                let there = known.when(self.conditions);
                let left = self.conditions.without(now, there);
                let mut all = known.0;
                all.push((left, self.outside(&shown, must)));
                return self.together(all, &shown);
            }
        }
        let is_there = self.test(format!("the library {shown} is there"));
        let is_there = self.conditions.without(is_there, off);
        let not_there = self.conditions.without(now, is_there);
        let not_there = self.conditions.without(not_there, off);
        let (project, variable) = self.fallback(arguments, &name, now);
        let inner = match &project {
            Some(project) if not_there != When::NEVER => self.read_project(project, not_there),
            _ => false,
        };
        if inner {
            let known = project
                .as_deref()
                .and_then(|project| self.projects.get(project));
            let value = variable.as_deref().and_then(|variable| {
                known.and_then(|(_, scope)| scope.variables.get(variable).cloned())
            });
            let value = value.or_else(|| self.given.get(&name).cloned());
            if let Some(value) = value {
                let mut all = value.inside(self.conditions, not_there).0;
                let left = self.conditions.without(now, not_there);
                all.push((left, self.outside(&shown, is_there)));
                return self.together(all, &shown);
            }
        }
        let found = self.conditions.or(must, is_there);
        Cases::one(now, self.outside(&shown, found))
    }

    /// The project inside this one that can also give a library, and the variable that has it.
    fn fallback(
        &mut self,
        arguments: &Arguments,
        name: &str,
        now: When,
    ) -> (Option<Rc<str>>, Option<Rc<str>>) {
        let given = self.named_texts(arguments, "fallback", now);
        match &given[..] {
            [(_, project)] => return (Some(project.clone()), None),
            [(_, project), (_, variable), ..] => {
                return (Some(project.clone()), Some(variable.clone()));
            }
            [] => {}
        }
        // `zlib = zlib_dep` in `subprojects/zlib.wrap`
        let folder = inside(&self.scope.top, "subprojects");
        let start = format!("{folder}/");
        let wraps = self.files.paths();
        let wraps = wraps.filter(|path| path.starts_with(&start) && path.ends_with(".wrap"));
        for path in wraps.collect::<Vec<_>>() {
            let project = path[start.len()..].trim_end_matches(".wrap");
            let text = self.files.text(path).unwrap_or_default();
            let mut is_provided = false;
            for line in text.lines().map(str::trim) {
                if line.starts_with('[') {
                    is_provided = line == "[provide]";
                }
                let Some((key, value)) = line.split_once('=').filter(|_| is_provided) else {
                    continue;
                };
                let (key, value) = (key.trim(), value.trim());
                if key == name {
                    return (Some(project.into()), Some(value.into()));
                }
                let mut names = value.split(',').map(str::trim);
                if key == "dependency_names" && names.any(|one| one == name) {
                    return (Some(project.into()), None);
                }
            }
        }
        (Some(name.into()), None)
    }

    fn subproject(&mut self, arguments: &Arguments, now: When) -> Cases {
        let mut found = Vec::new();
        for (when, name) in self.first_text(arguments, now) {
            let (_, off) = self.needed(arguments, when);
            let here = self.conditions.without(when, off);
            let is_there = here != When::NEVER && self.read_project(&name, here);
            let left = match is_there {
                true => {
                    found.push((here, Value::Object(Object::Project(name))));
                    self.conditions.and(when, off)
                }
                false => when,
            };
            found.push((left, Value::Object(Object::Project("".into()))));
        }
        self.together(found, "a subproject")
    }

    fn find_program(&mut self, arguments: &Arguments, now: When) -> Cases {
        let values = self.all_values(&arguments.values, now);
        let Some((_, first)) = values.first().cloned() else {
            return Self::nothing(now);
        };
        let name = self.text_in(&first);
        let folder = self.folder.clone();
        let mut paths = values.iter().filter_map(|(_, value)| match value {
            Value::Text(text) => self.path_from(&folder, text),
            Value::File(path) => Some(path.to_string()),
            _ => None,
        });
        let is_ours = paths.any(|path| self.files.has(&path));
        let (must, off) = self.needed(arguments, now);
        let found = if is_ours {
            self.conditions.not(off)
        } else {
            let shown = describe(self.conditions, &name);
            let is_there = self.test(format!("the program {shown} is there"));
            let is_there = self.conditions.without(is_there, off);
            self.conditions.or(must, is_there)
        };
        Cases::one(now, Value::Object(Object::Program(found, name)))
    }

    /// The folder where the files of a folder are built.
    pub fn build_folder(&self, folder: &str) -> String {
        let from_top = folder.strip_prefix(&*self.top).unwrap_or(folder);
        inside(&inside(&self.top, BUILD), from_top.trim_start_matches('/'))
    }

    /// The files that a command writes: `output`, where `@BASENAME@` is the name of the first input.
    fn made_files(&mut self, arguments: &Arguments, now: When) -> Cases {
        let mut inputs = Vec::new();
        if let Some(input) = self.named(arguments, "input", now) {
            inputs = self.flat(input);
        }
        let first = inputs.first().cloned();
        let first = first
            .map(|(_, value)| self.path_of(&value))
            .unwrap_or_default();
        let folder = self.build_folder(&self.folder.clone());
        let outputs = self.named_texts(arguments, "output", now);
        let outputs = outputs.into_iter().map(|(_, output)| {
            let name = with_name(&output, &first);
            inside(&folder, &name).into()
        });
        let outputs: Rc<[Rc<str>]> = outputs.collect();
        Cases::one(now, Value::Object(Object::Made(outputs)))
    }

    /// The path of a value, to know its name.
    pub fn path_of(&mut self, value: &Value) -> Rc<str> {
        match value {
            Value::File(path) => path.clone(),
            Value::Object(Object::Made(paths)) => {
                paths.first().cloned().unwrap_or_else(|| "".into())
            }
            value => self.text_in(value),
        }
    }

    /// The variables that a name can be: `tests_$(target)` is `tests_arm` or `tests_x86`.
    fn variables_like(&mut self, name: &Rc<str>, now: When) -> Cases {
        if !has_unknown(name) {
            let known = self.scope.variables.get(name).cloned().unwrap_or_default();
            return known.inside(self.conditions, now);
        }
        let mut names: Vec<Rc<str>> = Vec::new();
        if only_unknown(name).is_none() {
            let all = self.scope.variables.keys();
            names.extend(all.filter(|other| can_be_same(name, other)).cloned());
        }
        names.sort();
        let mut found = Vec::new();
        for other in names {
            let is_it = are_same(self.conditions, name, &other);
            let here = self.conditions.and(is_it, now);
            let known = self.scope.variables[&other].clone();
            found.extend(known.inside(self.conditions, here).0);
        }
        self.together(found, name)
    }

    /// The files of an argument. When a part of a name is not known, some of the names that it can have are not files:
    /// this is not a problem when others are.
    pub fn sources_of(&mut self, node: &super::syntax::Node, now: When) -> Vec<(When, Source)> {
        let reports = self.not_read.len();
        let values = self.all_values(std::slice::from_ref(node), now);
        let is_one_of = values.len() > 1 && values.iter().all(|(when, _)| *when != now);
        let mut found = Vec::new();
        for (when, value) in values {
            found.extend(self.source(value, when));
        }
        if is_one_of && !found.is_empty() {
            self.not_read.truncate(reports);
        }
        found
    }

    /// The files that a value is.
    pub fn source(&mut self, value: Value, when: When) -> Vec<(When, Source)> {
        match value {
            Value::File(path) => vec![(when, Source::File(path))],
            Value::Object(Object::Made(paths)) => {
                let paths = paths.iter();
                paths
                    .map(|path| (when, Source::Made(path.clone())))
                    .collect()
            }
            Value::Text(text) => {
                let folder = self.folder.clone();
                let Some(path) = self.path_from(&folder, &text) else {
                    let shown = describe(self.conditions, &text);
                    self.report(format!("a file whose path is not known: {shown}"));
                    return Vec::new();
                };
                let mut found = Vec::new();
                // `$(NAME)` alone can be anything.
                if only_unknown(&text).is_none() {
                    found = self.paths_like(&path, when);
                }
                if has_unknown(&text) {
                    found.retain(|(_, path)| self.files.has(path));
                }
                if found.is_empty() {
                    let shown = describe(self.conditions, &text);
                    self.report(format!("a file whose name is not known: {shown}"));
                }
                let mut sources = Vec::new();
                for (when, path) in found {
                    let is_there = self.files.has(&path);
                    let build = self.build_folder("");
                    let is_made = path.starts_with(&format!("{build}/"));
                    sources.push(match is_there {
                        true => (when, Source::File(path.into())),
                        false if is_made => (when, Source::Made(path.into())),
                        false => {
                            self.report(format!("a file that is not in the project: {path}"));
                            continue;
                        }
                    });
                }
                sources
            }
            _ => Vec::new(),
        }
    }

    /// A question to the compiler, with the name that it is about.
    pub fn question(&mut self, name: &str, arguments: &Arguments, now: When) -> When {
        let about = match self.named_texts(arguments, "name", now).first() {
            Some((_, name)) => name.clone(),
            None => {
                let first = self.first_text(arguments, now);
                first
                    .first()
                    .map_or_else(|| "".into(), |(_, text)| text.clone())
            }
        };
        let about = describe(self.conditions, &about);
        let about = about.split_whitespace().collect::<Vec<_>>().join(" ");
        const MOST: usize = 80;
        let about: String = about.chars().take(MOST).collect();
        let verb = match name {
            "compiles" | "links" | "run" => "can build",
            "has_argument"
            | "has_multi_arguments"
            | "has_link_argument"
            | "has_multi_link_arguments" => "knows",
            _ => "has",
        };
        self.conditions
            .test(Test::Other(format!("the compiler {verb} {about}").into()))
    }
}

/// `@BASENAME@.c`, for an input.
pub(super) fn with_name(output: &str, input: &str) -> String {
    let name = input.rsplit('/').next().unwrap_or(input);
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let found = output.replace("@BASENAME@", stem);
    let found = found.replace("@PLAINNAME@", name);
    debug_assert!(!has_unknown(output) || has_unknown(&found) || output.contains('@'));
    found
}
