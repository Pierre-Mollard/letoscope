//! The methods of the values of Meson.

use std::rc::Rc;

use super::evaluator::{Evaluator, Rule};
use super::functions::with_name;
use super::syntax::Arguments;
use super::value::{Cases, Dictionary, Library, Object, Parts, Source, Value};
use crate::conditions::{Test, Unknown, When};
use crate::text::{describe, has_unknown, partial};

/// The version of Meson and of the compilers: what a project asks of them is there.
const VERSION: &str = "99.0.0";

impl Evaluator<'_, '_> {
    pub fn method(&mut self, value: Value, name: &str, arguments: &Arguments, now: When) -> Cases {
        match value {
            Value::Text(text) => self.text_method(&text, name, arguments, now),
            Value::List(list) => self.list_method(&list, name, arguments, now),
            Value::Dictionary(all) => self.dictionary_method(&all, name, arguments, now),
            Value::Bool(is_true) => match name {
                "to_int" => {
                    let yes = self.conditions.and(now, is_true);
                    let no = self.conditions.without(now, is_true);
                    let cases = vec![(yes, Value::Number(1)), (no, Value::Number(0))];
                    self.together(cases, name)
                }
                _ => {
                    let texts = self.all_values(&arguments.values, now);
                    let mut texts = texts.into_iter().map(|(_, value)| value);
                    let text = |text: &str| Value::Text(text.into());
                    let yes = texts.next().unwrap_or_else(|| text("true"));
                    let no = texts.next().unwrap_or_else(|| text("false"));
                    let when = self.conditions.and(now, is_true);
                    let not = self.conditions.without(now, is_true);
                    self.together(vec![(when, yes), (not, no)], name)
                }
            },
            Value::Number(number) => match name {
                "is_even" | "is_odd" => {
                    let is_true = (number % 2 == 0) == (name == "is_even");
                    Cases::one(now, bool_value(is_true))
                }
                _ => Cases::text(now, number.to_string()),
            },
            Value::File(path) => match name {
                "full_path" => Cases::text(now, self.absolute(&path)),
                _ => Cases::one(now, Value::File(path)),
            },
            Value::Nothing => Cases::one(now, Value::Nothing),
            Value::Object(object) => self.object_method(object, name, arguments, now),
        }
    }

    fn unknown(&mut self, name: String, now: When) -> Cases {
        Cases::one(now, self.unknown_text(&name))
    }

    fn text_method(&mut self, text: &str, name: &str, arguments: &Arguments, now: When) -> Cases {
        let is_known = !has_unknown(text);
        match name {
            "format" => {
                let mut found = Cases::text(now, text);
                for (number, node) in arguments.values.iter().enumerate() {
                    let mark = format!("@{number}@");
                    if !text.contains(&mark) {
                        continue;
                    }
                    let values = self.value(node, now);
                    let mut shown = Vec::new();
                    for (when, value) in values.0 {
                        shown.extend(self.shown(value, when));
                    }
                    found = self.for_pairs(found, Cases(shown), |_, when, one, other| {
                        let (Value::Text(one), Value::Text(other)) = (one, other) else {
                            return Cases::default();
                        };
                        Cases::text(when, one.replace(&mark, &other))
                    });
                }
                found
            }
            "startswith" | "endswith" | "contains" => {
                let mut found = When::NEVER;
                for (when, part) in self.first_text(arguments, now) {
                    let is_it = if name == "contains" {
                        self.contains(text, &part)
                    } else if is_known && !has_unknown(&part) {
                        let is_it = match name {
                            "startswith" => text.starts_with(&*part),
                            _ => text.ends_with(&*part),
                        };
                        if is_it { When::ALWAYS } else { When::NEVER }
                    } else {
                        let form = match name {
                            "startswith" => format!("{part}%"),
                            _ => format!("%{part}"),
                        };
                        let whole = partial(self.conditions, text);
                        let form = partial(self.conditions, &form);
                        self.conditions.test(Test::Like(whole, form))
                    };
                    let is_it = self.conditions.and(is_it, when);
                    found = self.conditions.or(found, is_it);
                }
                Cases::one(now, Value::Bool(found))
            }
            "join" => {
                let values = self.all_values(&arguments.values, now);
                let mut found = String::new();
                for (at, (_, value)) in values.iter().enumerate() {
                    if at > 0 {
                        found += text;
                    }
                    found += &self.text_in(value);
                }
                // What is only there in some configurations: nobody needs the exact text.
                Cases::text(now, found)
            }
            "version_compare" => {
                let mut found = When::NEVER;
                for (when, wanted) in self.first_text(arguments, now) {
                    let is_it = match is_known && !has_unknown(&wanted) {
                        true if is_version(text, &wanted) => When::ALWAYS,
                        true => When::NEVER,
                        false => {
                            let shown = describe(self.conditions, text);
                            let wanted = describe(self.conditions, &wanted);
                            self.test(format!("{shown} {wanted}"))
                        }
                    };
                    let is_it = self.conditions.and(is_it, when);
                    found = self.conditions.or(found, is_it);
                }
                Cases::one(now, Value::Bool(found))
            }
            _ if !is_known => {
                let shown = describe(self.conditions, text);
                match name {
                    // `$(NAME)` stays recognizable.
                    "strip" => Cases::text(now, text),
                    "split" | "splitlines" => {
                        Cases::one(now, Value::Object(Object::Unknown(shown.into())))
                    }
                    "to_int" => Cases::one(now, Value::Object(Object::Unknown(shown.into()))),
                    _ => self.unknown(format!("{name}({shown})"), now),
                }
            }
            "to_upper" => Cases::text(now, text.to_uppercase()),
            "to_lower" => Cases::text(now, text.to_lowercase()),
            "underscorify" => {
                let is_kept = |one: char| one.is_ascii_alphanumeric();
                let letters = text.chars();
                let found: String = letters
                    .map(|one| if is_kept(one) { one } else { '_' })
                    .collect();
                Cases::text(now, found)
            }
            "strip" => {
                let letters = self.first_text(arguments, now).pop();
                let found = match letters {
                    Some((_, letters)) => text.trim_matches(|one| letters.contains(one)),
                    None => text.trim(),
                };
                Cases::text(now, found)
            }
            "split" | "splitlines" => {
                let cut = self.first_text(arguments, now).pop();
                let parts: Vec<&str> = match cut {
                    _ if name == "splitlines" => text.lines().collect(),
                    Some((_, cut)) if !cut.is_empty() => text.split(&*cut).collect(),
                    _ => text.split_whitespace().collect(),
                };
                let parts = parts
                    .into_iter()
                    .map(|part| (When::ALWAYS, Value::Text(part.into())));
                Cases::one(now, Value::List(Rc::new(parts.collect())))
            }
            "to_int" => Cases::one(now, Value::Number(text.trim().parse().unwrap_or_default())),
            "replace" => {
                let values = self.all_values(&arguments.values, now);
                let texts: Vec<_> = values
                    .iter()
                    .map(|(_, value)| self.text_in(value))
                    .collect();
                match &texts[..] {
                    [old, new] if !old.is_empty() => Cases::text(now, text.replace(&**old, new)),
                    _ => Cases::text(now, text),
                }
            }
            "substring" => {
                let values = self.all_values(&arguments.values, now);
                let length = text.chars().count() as i64;
                let at = |number: usize, usual: i64| match values.get(number) {
                    Some((_, Value::Number(at))) if *at < 0 => (length + at).max(0),
                    Some((_, Value::Number(at))) => (*at).min(length),
                    _ => usual,
                };
                let (start, end) = (at(0, 0), at(1, length));
                let count = usize::try_from(end - start).unwrap_or_default();
                let found: String = text.chars().skip(start as usize).take(count).collect();
                Cases::text(now, found)
            }
            _ => Cases::text(now, text),
        }
    }

    fn list_method(
        &mut self,
        list: &Rc<Vec<(When, Value)>>,
        name: &str,
        arguments: &Arguments,
        now: When,
    ) -> Cases {
        match name {
            "contains" => {
                let mut found = When::NEVER;
                for (when, value) in self.all_values(&arguments.values, now) {
                    let is_in = self.is_in(&value, &Value::List(list.clone()));
                    let is_in = self.conditions.and(is_in, when);
                    found = self.conditions.or(found, is_in);
                }
                Cases::one(now, Value::Bool(found))
            }
            "length" => {
                if list.iter().all(|(when, _)| *when == When::ALWAYS) {
                    return Cases::one(now, Value::Number(list.len() as i64));
                }
                // The exact number is rarely useful: 0, 1, or more.
                let empty = self.are_same(&Value::List(list.clone()), &Value::List(Rc::default()));
                let second = self.element_at(list, 1, now);
                let several = second.when(self.conditions);
                let none = self.conditions.and(now, empty);
                let left = self.conditions.without(now, none);
                let one = self.conditions.without(left, several);
                let cases = vec![
                    (none, Value::Number(0)),
                    (one, Value::Number(1)),
                    (several, Value::Number(list.len() as i64)),
                ];
                self.together(cases, name)
            }
            "get" => {
                let mut found = Vec::new();
                let index = match arguments.values.first() {
                    Some(node) => self.value(node, now),
                    None => Cases::default(),
                };
                for (when, index) in index.0 {
                    let Value::Number(index) = index else {
                        continue;
                    };
                    let cases = self.element_at(list, index, when);
                    let there = cases.when(self.conditions);
                    let left = self.conditions.without(when, there);
                    found.extend(cases.0);
                    if let Some(node) = arguments.values.get(1) {
                        found.extend(self.value(node, left).0);
                    }
                }
                self.together(found, name)
            }
            _ => Cases::one(now, Value::List(list.clone())),
        }
    }

    fn dictionary_method(
        &mut self,
        all: &Dictionary,
        name: &str,
        arguments: &Arguments,
        now: When,
    ) -> Cases {
        match name {
            "has_key" => {
                let mut found = When::NEVER;
                for (when, key) in self.first_text(arguments, now) {
                    let is_there = self.has_key(all, &key);
                    let is_there = self.conditions.and(is_there, when);
                    found = self.conditions.or(found, is_there);
                }
                Cases::one(now, Value::Bool(found))
            }
            "get" => {
                let mut found = Vec::new();
                for (when, key) in self.first_text(arguments, now) {
                    let cases = self.entry(all, &key, when);
                    let there = cases.when(self.conditions);
                    let left = self.conditions.without(when, there);
                    found.extend(cases.0);
                    if let Some(node) = arguments.values.get(1) {
                        found.extend(self.value(node, left).0);
                    }
                }
                self.together(found, name)
            }
            "keys" | "values" => {
                let entries = all.entries.iter().map(|(when, key, value)| match name {
                    "keys" => (*when, Value::Text(key.clone())),
                    _ => (*when, value.clone()),
                });
                Cases::one(now, Value::List(Rc::new(entries.collect())))
            }
            _ => Cases::default(),
        }
    }

    fn object_method(
        &mut self,
        object: Object,
        name: &str,
        arguments: &Arguments,
        now: When,
    ) -> Cases {
        match object {
            Object::Meson => self.meson_method(name, arguments, now),
            Object::Machine => {
                let shown = match name {
                    "system" => "the system",
                    "cpu_family" => "the processor",
                    "cpu" => "the model of the processor",
                    "endian" => "the order of the bytes",
                    "subsystem" => "the kind of the system",
                    "kernel" => "the kernel",
                    other => other,
                };
                Cases::one(now, self.unknown_option(shown))
            }
            Object::Compiler => self.compiler_method(name, arguments, now),
            Object::Library(library) => self.library_method(&library, name, arguments, now),
            Object::Program(found, program) => match name {
                "found" => Cases::one(now, Value::Bool(found)),
                "version" => self.unknown(format!("the version of {program}"), now),
                _ => Cases::text(now, program),
            },
            Object::Feature(enabled, disabled) => {
                self.feature_method((enabled, disabled), name, arguments, now)
            }
            Object::Target(number) => match name {
                "extract_all_objects" => {
                    Cases::one(now, Value::Object(Object::Objects(number, None)))
                }
                "extract_objects" => {
                    let folder = self.targets[number].folder.clone();
                    let around = std::mem::replace(&mut self.folder, folder);
                    let mut found: Vec<(When, Value)> = Vec::new();
                    for (when, value) in self.all_values(&arguments.values, now) {
                        for (when, source) in self.source(value, when) {
                            let (Source::File(path) | Source::Made(path)) = source;
                            let objects = Object::Objects(number, Some([path].into()));
                            found.push((when, Value::Object(objects)));
                        }
                    }
                    self.folder = around;
                    Cases::one(now, Value::List(found.into()))
                }
                "found" => Cases::one(now, Value::Bool(When::ALWAYS)),
                "name" => Cases::text(now, self.targets[number].name.clone()),
                "full_path" | "path" => {
                    let path = self.targets[number].path.clone();
                    Cases::text(now, self.absolute(&path))
                }
                "private_dir_include" => {
                    Cases::one(now, Value::Object(Object::Folders([].into(), false)))
                }
                _ => Cases::one(now, Value::Object(Object::Target(number))),
            },
            Object::Generator(outputs) => {
                let folder = self.build_folder(&self.folder.clone());
                let mut found = Vec::new();
                for (when, value) in self.all_values(&arguments.values, now) {
                    for (when, source) in self.source(value, when) {
                        let (Source::File(path) | Source::Made(path)) = source;
                        let made = outputs.iter().map(|output| {
                            let name = with_name(output, &path);
                            super::evaluator::inside(&folder, &name).into()
                        });
                        let made: Rc<[Rc<str>]> = made.collect();
                        found.push((when, Value::Object(Object::Made(made))));
                    }
                }
                Cases::one(now, Value::List(found.into()))
            }
            Object::Made(paths) => match name {
                "full_path" => {
                    let first = paths.first().cloned().unwrap_or_else(|| "".into());
                    Cases::text(now, self.absolute(&first))
                }
                "to_list" => {
                    let paths = paths.iter().map(|path| {
                        let made = Object::Made([path.clone()].into());
                        (When::ALWAYS, Value::Object(made))
                    });
                    Cases::one(now, Value::List(Rc::new(paths.collect())))
                }
                _ => Cases::one(now, Value::Object(Object::Made(paths))),
            },
            Object::Data(number) => self.data_method(number, name, arguments, now),
            Object::SourceSet(number) => self.set_method(number, name, arguments, now),
            Object::Chosen(parts) => {
                let list = match name {
                    "sources" => {
                        let sources = parts.sources.iter().map(|(when, source)| {
                            (
                                *when,
                                match source {
                                    Source::File(path) => Value::File(path.clone()),
                                    Source::Made(path) => {
                                        Value::Object(Object::Made([path.clone()].into()))
                                    }
                                },
                            )
                        });
                        sources.collect()
                    }
                    _ => {
                        let libraries = parts.libraries.iter();
                        let libraries = libraries.map(|(when, library)| {
                            (*when, Value::Object(Object::Library(library.clone())))
                        });
                        libraries.collect::<Vec<_>>()
                    }
                };
                Cases::one(now, Value::List(list.into()))
            }
            Object::Module(module) => self.module_method(&module, name, arguments, now),
            Object::Project(project) => match name {
                "found" => {
                    let is_there = !project.is_empty();
                    Cases::one(now, bool_value(is_there))
                }
                _ => {
                    let mut found = Vec::new();
                    for (when, variable) in self.first_text(arguments, now) {
                        let known = self.projects.get(&project);
                        let known = known.and_then(|(_, scope)| scope.variables.get(&variable));
                        let known = known.cloned().unwrap_or_default();
                        let known = known.inside(self.conditions, when);
                        let there = known.when(self.conditions);
                        let left = self.conditions.without(when, there);
                        found.extend(known.0);
                        if let Some(node) = arguments.values.get(1) {
                            found.extend(self.value(node, left).0);
                        }
                    }
                    self.together(found, name)
                }
            },
            Object::Folders(..) | Object::Objects(..) => Cases::one(now, Value::Object(object)),
            Object::Unknown(shown) => match name {
                "stdout" | "stderr" | "strip" | "full_path" | "path" | "version" => {
                    self.unknown(shown.to_string(), now)
                }
                "found" | "compiled" | "contains" | "has_key" => {
                    let about = self.first_text(arguments, now).pop();
                    let about = about.map_or_else(|| "".into(), |(_, text)| text);
                    let about = describe(self.conditions, &about);
                    let question = match name {
                        "contains" | "has_key" => format!("{shown} contains {about}"),
                        _ => format!("{shown} works"),
                    };
                    let is_true = self.test(question);
                    Cases::one(now, Value::Bool(is_true))
                }
                "returncode" => {
                    // 0 when it works. Nobody looks at the other numbers.
                    let works = self.test(format!("{shown} works"));
                    let yes = self.conditions.and(now, works);
                    let no = self.conditions.without(now, works);
                    let cases = vec![(yes, Value::Number(0)), (no, Value::Number(1))];
                    self.together(cases, name)
                }
                _ => Cases::one(now, Value::Object(Object::Unknown(shown))),
            },
        }
    }

    fn meson_method(&mut self, name: &str, arguments: &Arguments, now: When) -> Cases {
        let folder = match name {
            "current_source_dir" => Some(self.folder.to_string()),
            "current_build_dir" => Some(self.build_folder(&self.folder.clone())),
            "project_source_root" => Some(self.scope.top.to_string()),
            "source_root" | "global_source_root" => Some(self.top.to_string()),
            "project_build_root" => Some(self.build_folder(&self.scope.top.clone())),
            "build_root" | "global_build_root" => Some(self.build_folder(&self.top.clone())),
            _ => None,
        };
        if let Some(folder) = folder {
            return Cases::text(now, self.absolute(&folder));
        }
        match name {
            "project_name" => Cases::text(now, self.scope.name.clone()),
            "project_version" => Cases::text(now, self.scope.version.clone()),
            "version" => Cases::text(now, VERSION),
            "backend" => Cases::text(now, "ninja"),
            "get_compiler" => Cases::one(now, Value::Object(Object::Compiler)),
            "is_subproject" => Cases::one(now, bool_value(self.scope.top != self.top)),
            "is_unity" => Cases::one(now, bool_value(false)),
            "is_cross_build" => {
                let is_cross = self.test("the build is for another computer");
                Cases::one(now, Value::Bool(is_cross))
            }
            "can_run_host_binaries" | "has_exe_wrapper" => {
                let can_run = self.test("the programs can run on this computer");
                Cases::one(now, Value::Bool(can_run))
            }
            "override_dependency" => {
                let value = match arguments.values.get(1) {
                    Some(node) => self.value(node, now),
                    None => Cases::default(),
                };
                for (when, name) in self.first_text(arguments, now) {
                    let known = self.given.remove(&name).unwrap_or_default();
                    let not = self.conditions.not(when);
                    let mut all = known.inside(self.conditions, not).0;
                    all.extend(value.inside(self.conditions, when).0);
                    let all = self.together(all, &name);
                    self.given.insert(name, all);
                }
                Cases::one(now, Value::Nothing)
            }
            "get_external_property" | "get_cross_property" => {
                let first = self.first_text(arguments, now).pop();
                let first = first.map_or_else(|| "".into(), |(_, text)| text);
                let shown = describe(self.conditions, &first);
                self.unknown(format!("the property {shown}"), now)
            }
            "has_external_property" => {
                let first = self.first_text(arguments, now).pop();
                let first = first.map_or_else(|| "".into(), |(_, text)| text);
                let shown = describe(self.conditions, &first);
                let is_there = self.test(format!("the property {shown} is given"));
                Cases::one(now, Value::Bool(is_there))
            }
            _ => Cases::one(now, Value::Nothing),
        }
    }

    fn compiler_method(&mut self, name: &str, arguments: &Arguments, now: When) -> Cases {
        match name {
            "get_id" => Cases::one(now, self.unknown_option("the compiler")),
            "get_linker_id" => Cases::one(now, self.unknown_option("the linker")),
            "get_argument_syntax" => {
                Cases::one(now, self.unknown_option("the kind of the compiler"))
            }
            "version" => self.unknown("the version of the compiler".into(), now),
            // Those that the compiler doesn't know are warnings: nobody needs to know which ones.
            "get_supported_arguments" | "get_supported_link_arguments" => {
                let values = self.all_values(&arguments.values, now);
                Cases::one(now, Value::List(values.into()))
            }
            "first_supported_argument" | "first_supported_link_argument" => {
                let mut values = self.all_values(&arguments.values, now);
                values.truncate(1);
                Cases::one(now, Value::List(values.into()))
            }
            "cmd_array" => Cases::one(now, Value::Object(Object::Unknown("the compiler".into()))),
            "find_library" => {
                let first = self.first_text(arguments, now).pop();
                let library = first.map_or_else(|| "".into(), |(_, text)| text);
                let shown = describe(self.conditions, &library);
                let (must, off) = self.needed(arguments, now);
                let is_there = self.test(format!("the library {shown} is there"));
                let is_there = self.conditions.without(is_there, off);
                let found = self.conditions.or(must, is_there);
                Cases::one(now, self.outside(&shown, found))
            }
            "run" => {
                let works = self.question(name, arguments, now);
                let shown = self.conditions.describe(works).to_string();
                Cases::one(now, Value::Object(Object::Unknown(shown.into())))
            }
            "sizeof" | "alignment" | "compute_int" | "get_define" => {
                let first = self.first_text(arguments, now).pop();
                let first = first.map_or_else(|| "".into(), |(_, text)| text);
                let shown = describe(self.conditions, &first);
                Cases::one(now, self.unknown_option(&format!("{name}({shown})")))
            }
            "preprocess" => {
                let values = self.all_values(&arguments.values, now);
                Cases::one(now, Value::List(values.into()))
            }
            _ => {
                let mut is_true = self.question(name, arguments, now);
                // `required: true`: the build stops without it.
                if arguments.named("required").is_some() {
                    let (must, off) = self.needed(arguments, now);
                    let found = self.conditions.without(is_true, off);
                    is_true = self.conditions.or(must, found);
                }
                Cases::one(now, Value::Bool(is_true))
            }
        }
    }

    fn library_method(
        &mut self,
        library: &Rc<Library>,
        name: &str,
        arguments: &Arguments,
        now: When,
    ) -> Cases {
        let same =
            |library: Library| Cases::one(now, Value::Object(Object::Library(library.into())));
        match name {
            "found" => Cases::one(now, Value::Bool(library.found)),
            "name" => Cases::text(now, library.name.clone()),
            "type_name" => Cases::text(
                now,
                match &*library.name {
                    "internal" => "internal",
                    _ => "pkgconfig",
                },
            ),
            "version" => self.unknown(format!("the version of {}", library.name), now),
            "get_variable" | "get_pkgconfig_variable" | "get_configtool_variable" => {
                let mut variable = self.first_text(arguments, now);
                if variable.is_empty() {
                    variable = self.named_texts(arguments, "pkgconfig", now);
                }
                let variable = variable.pop().map_or_else(|| "".into(), |(_, text)| text);
                let shown = describe(self.conditions, &variable);
                self.unknown(format!("{shown} of {}", library.name), now)
            }
            "partial_dependency" => {
                let mut is_kept = |name: &str| {
                    let value = self.named(arguments, name, now);
                    value.is_some_and(|value| self.truth(&value) != When::NEVER)
                };
                let mut parts = Parts::default();
                if is_kept("compile_args") {
                    parts.options = library.parts.options.clone();
                }
                if is_kept("includes") {
                    parts.folders = library.parts.folders.clone();
                }
                if is_kept("links") {
                    parts.links = library.parts.links.clone();
                }
                if is_kept("sources") {
                    parts.sources = library.parts.sources.clone();
                }
                same(Library {
                    parts,
                    ..Library::clone(library)
                })
            }
            "as_system" => {
                let mut library = Library::clone(library);
                for (_, _, is_system) in &mut library.parts.folders {
                    *is_system = true;
                }
                same(library)
            }
            _ => Cases::one(now, Value::Object(Object::Library(library.clone()))),
        }
    }

    fn feature_method(
        &mut self,
        (enabled, disabled): (When, When),
        name: &str,
        arguments: &Arguments,
        now: When,
    ) -> Cases {
        let mut test = When::NEVER;
        if let Some(node) = arguments.values.first() {
            test = self.truth_of(node, now);
        }
        let any = self.conditions.or(enabled, disabled);
        let auto = self.conditions.not(any);
        let not = self.conditions.not(test);
        let auto_and = self.conditions.and(auto, test);
        let (enabled, disabled) = match name {
            "enabled" => return Cases::one(now, Value::Bool(enabled)),
            "disabled" => return Cases::one(now, Value::Bool(disabled)),
            "auto" => return Cases::one(now, Value::Bool(auto)),
            "allowed" => {
                let allowed = self.conditions.not(disabled);
                return Cases::one(now, Value::Bool(allowed));
            }
            "require" => {
                let refused = self.conditions.and(enabled, not);
                let refused = self.conditions.and(refused, now);
                self.refuse(refused);
                (
                    self.conditions.and(enabled, test),
                    self.conditions.or(disabled, not),
                )
            }
            "disable_auto_if" => (enabled, self.conditions.or(disabled, auto_and)),
            "enable_auto_if" => (self.conditions.or(enabled, auto_and), disabled),
            "disable_if" => (
                self.conditions.without(enabled, test),
                self.conditions.or(disabled, test),
            ),
            "enable_if" => (
                self.conditions.or(enabled, test),
                self.conditions.without(disabled, test),
            ),
            _ => (enabled, disabled),
        };
        Cases::one(now, Value::Object(Object::Feature(enabled, disabled)))
    }

    /// `configuration_data()`
    fn data_method(
        &mut self,
        number: usize,
        name: &str,
        arguments: &Arguments,
        now: When,
    ) -> Cases {
        match name {
            "set" | "set10" | "set_quoted" => {
                let value = match arguments.values.get(1) {
                    Some(node) => self.value(node, now),
                    None => Cases::default(),
                };
                let value = match name {
                    "set10" => {
                        let is_true = self.truth(&value);
                        let yes = self.conditions.and(now, is_true);
                        let no = self.conditions.without(now, is_true);
                        Cases(vec![(yes, Value::Number(1)), (no, Value::Number(0))])
                    }
                    _ => value,
                };
                for (when, key) in self.first_text(arguments, now) {
                    for (when, value) in value.inside(self.conditions, when).0 {
                        self.data[number].set(self.conditions, key.clone(), value, when);
                    }
                }
                Cases::one(now, Value::Nothing)
            }
            "merge_from" => {
                for (when, other) in self.all_values(&arguments.values, now) {
                    let Value::Object(Object::Data(other)) = other else {
                        continue;
                    };
                    for (there, key, value) in self.data[other].entries.clone() {
                        let here = self.conditions.and(when, there);
                        self.data[number].set(self.conditions, key, value, here);
                    }
                }
                Cases::one(now, Value::Nothing)
            }
            _ => {
                let all = self.data[number].clone();
                let name = match name {
                    "has" => "has_key",
                    "get_unquoted" => "get",
                    other => other,
                };
                self.dictionary_method(&all, name, arguments, now)
            }
        }
    }

    // The sets of sources.

    fn set_method(&mut self, number: usize, name: &str, arguments: &Arguments, now: When) -> Cases {
        match name {
            "add" | "add_all" => {
                let mut keys = Vec::new();
                let mut found = When::ALWAYS;
                let when = self.named(arguments, "when", now).unwrap_or_default();
                for (when, value) in self.flat(when) {
                    match value {
                        Value::Text(text) => keys.push((when, text)),
                        value => {
                            let is_there = self.is_found(&value);
                            let not = self.conditions.without(when, is_there);
                            found = self.conditions.without(found, not);
                        }
                    }
                }
                let yes = match arguments.named("if_true") {
                    Some(_) => self.named(arguments, "if_true", now).unwrap_or_default(),
                    None => Cases::default(),
                };
                let mut yes = self.flat(yes);
                yes.extend(self.all_values(&arguments.values, now));
                let no = self.named(arguments, "if_false", now).unwrap_or_default();
                let no = self.flat(no);
                if name == "add" {
                    let rule = Rule {
                        when: now,
                        around: Vec::new(),
                        keys,
                        found,
                        yes: self.set_parts(yes),
                        no: self.set_parts(no),
                    };
                    self.sets[number].push(rule);
                    return Cases::one(now, Value::Nothing);
                }
                for (when, other) in yes {
                    let Value::Object(Object::SourceSet(other)) = other else {
                        continue;
                    };
                    let when = self.conditions.and(when, found);
                    for mut rule in self.sets[other].clone() {
                        rule.when = self.conditions.and(rule.when, when);
                        rule.around.extend(keys.iter().cloned());
                        self.sets[number].push(rule);
                    }
                }
                Cases::one(now, Value::Nothing)
            }
            "apply" | "all_sources" | "all_dependencies" => {
                let mut given = Cases::default();
                if let Some(node) = arguments.values.first() {
                    given = self.value(node, now);
                }
                let mut parts = Parts::default();
                for rule in self.sets[number].clone() {
                    let around = self.conditions.and(rule.when, now);
                    let (yes, no) = match name {
                        "apply" => {
                            let is_around = self.are_given(&rule.around, &given);
                            let around = self.conditions.and(around, is_around);
                            let is_there = self.are_given(&rule.keys, &given);
                            let is_there = self.conditions.and(is_there, rule.found);
                            (
                                self.conditions.and(around, is_there),
                                self.conditions.without(around, is_there),
                            )
                        }
                        _ => (around, around),
                    };
                    parts.add_all(self.conditions, &rule.yes, yes);
                    parts.add_all(self.conditions, &rule.no, no);
                }
                let chosen = Object::Chosen(parts.into());
                match name {
                    "all_sources" => self.object_method(chosen, "sources", arguments, now),
                    "all_dependencies" => {
                        self.object_method(chosen, "dependencies", arguments, now)
                    }
                    _ => Cases::one(now, Value::Object(chosen)),
                }
            }
            _ => Cases::one(now, Value::Nothing),
        }
    }

    /// The files and the libraries of a set.
    fn set_parts(&mut self, values: Vec<(When, Value)>) -> Parts {
        let mut found = Parts::default();
        for (when, value) in values {
            match value {
                Value::Object(Object::Library(library)) => found.libraries.push((when, library)),
                value => {
                    let sources = self.source(value, when);
                    found.sources.extend(sources);
                }
            }
        }
        found
    }

    /// When all of these options are on, in what the project gives.
    fn are_given(&mut self, keys: &[(When, Rc<str>)], given: &Cases) -> When {
        let mut found = When::ALWAYS;
        for (when, key) in keys {
            let mut is_on = When::NEVER;
            for (there, all) in &given.0 {
                let all = match all {
                    Value::Dictionary(all) => Dictionary::clone(all),
                    Value::Object(Object::Data(number)) => self.data[*number].clone(),
                    _ => continue,
                };
                for (here, value) in self.entry(&all, key, *there).0 {
                    let is_true = match &value {
                        // The build writes `CONFIG_A=y`, or nothing.
                        Value::Text(text) if has_unknown(text) => {
                            crate::text::are_same(self.conditions, text, "y")
                        }
                        _ => self.truth(&Cases::one(When::ALWAYS, value)),
                    };
                    let is_true = self.conditions.and(is_true, here);
                    is_on = self.conditions.or(is_on, is_true);
                }
            }
            let not = self.conditions.without(*when, is_on);
            found = self.conditions.without(found, not);
        }
        found
    }

    // The modules.

    fn module_method(
        &mut self,
        module: &str,
        name: &str,
        arguments: &Arguments,
        now: When,
    ) -> Cases {
        match (module, name) {
            (_, "found") => Cases::one(now, bool_value(true)),
            ("sourceset", "source_set") => {
                self.sets.push(Vec::new());
                Cases::one(now, Value::Object(Object::SourceSet(self.sets.len() - 1)))
            }
            ("keyval" | "unstable-keyval", "load") => self.load(arguments, now),
            ("fs", _) => self.file_method(name, arguments, now),
            _ => {
                let shown = format!("{module}.{name}");
                Cases::one(now, Value::Object(Object::Unknown(shown.into())))
            }
        }
    }

    /// A file with a line `NAME=value` for each key.
    fn load(&mut self, arguments: &Arguments, now: When) -> Cases {
        let mut found = Vec::new();
        for (when, value) in self.all_values(&arguments.values, now) {
            let folder = self.folder.clone();
            let path = match &value {
                Value::File(path) => Some(path.to_string()),
                Value::Text(text) => self.path_from(&folder, text),
                _ => None,
            };
            let mut left = when;
            for (when, path) in path
                .map(|path| self.paths_like(&path, when))
                .unwrap_or_default()
            {
                let Some(text) = self.files.text(&path) else {
                    continue;
                };
                let mut all = Dictionary::default();
                for line in text.lines() {
                    let line = line.split('#').next().unwrap_or_default();
                    if let Some((key, value)) = line.split_once('=') {
                        let value = Value::Text(value.trim().into());
                        all.entries.push((When::ALWAYS, key.trim().into(), value));
                    }
                }
                let here = self.conditions.and(when, left);
                left = self.conditions.without(left, when);
                found.push((here, Value::Dictionary(all.into())));
            }
            // One of the files of the project: the build stops for any other name.
            if left != when {
                continue;
            }
            // The build writes it.
            let unknown = Dictionary {
                entries: Vec::new(),
                has_others: true,
            };
            found.push((left, Value::Dictionary(unknown.into())));
        }
        self.together(found, "keyval")
    }

    fn file_method(&mut self, name: &str, arguments: &Arguments, now: When) -> Cases {
        let mut found = Vec::new();
        let values = match arguments.values.first() {
            Some(node) => self.value(node, now),
            None => Cases::default(),
        };
        for (when, value) in self.flat(values) {
            let text = self.path_of(&value);
            let folder = self.folder.clone();
            let path = match &value {
                Value::File(path) => Some(path.to_string()),
                _ => self.path_from(&folder, &text),
            };
            let last = text.rsplit('/').next().unwrap_or(&text);
            let new = match name {
                "exists" | "is_file" | "is_dir" | "is_symlink" => {
                    let is_file = path.as_deref().is_some_and(|path| self.files.has(path));
                    let is_folder = path
                        .as_deref()
                        .is_some_and(|path| self.files.has_folder(path));
                    let is_there = match name {
                        "is_file" => is_file,
                        "is_dir" => is_folder,
                        _ => is_file || is_folder,
                    };
                    if is_there {
                        bool_value(true)
                    } else {
                        // Outside of the project, or a file that git doesn't track.
                        let shown = describe(self.conditions, &text);
                        Value::Bool(self.test(format!("{shown} exists")))
                    }
                }
                "stem" => {
                    let stem = last.rsplit_once('.').map_or(last, |(stem, _)| stem);
                    Value::Text(stem.into())
                }
                "name" => Value::Text(last.into()),
                "suffix" => {
                    let end = last.rfind('.').map_or("", |at| &last[at..]);
                    Value::Text(end.into())
                }
                "parent" => {
                    let parent = text.rsplit_once('/').map_or(".", |(parent, _)| parent);
                    Value::Text(parent.into())
                }
                "replace_suffix" => {
                    let nodes = arguments.values.get(1..).unwrap_or_default();
                    let new = self.all_values(nodes, when).pop();
                    let new = new.map_or_else(|| "".into(), |(_, value)| self.text_in(&value));
                    let stem = text.rsplit_once('.').map_or(&*text, |(stem, _)| stem);
                    Value::Text(format!("{stem}{new}").into())
                }
                "is_absolute" => bool_value(
                    text.starts_with('/') || text.starts_with(crate::text::mark(self.root)),
                ),
                "copyfile" => {
                    let folder = self.build_folder(&folder);
                    let path = super::evaluator::inside(&folder, last);
                    Value::Object(Object::Made([path.into()].into()))
                }
                "read" if path.as_deref().is_some_and(|path| self.files.has(path)) => {
                    let text = self.files.text(path.as_deref().unwrap_or_default());
                    Value::Text(text.unwrap_or_default())
                }
                "as_posix" | "expanduser" => Value::Text(text),
                "is_samepath" => {
                    let nodes = arguments.values.get(1..).unwrap_or_default();
                    let other = self.all_values(nodes, when).pop();
                    let other = other.map_or_else(|| "".into(), |(_, value)| self.path_of(&value));
                    let other = self.path_from(&folder, &other);
                    bool_value(path.is_some() && path == other)
                }
                _ => {
                    let shown = describe(self.conditions, &text);
                    let unknown = Unknown::Text(format!("{name} of {shown}").into());
                    self.unknown_text(&unknown.to_string())
                }
            };
            found.push((when, new));
        }
        self.together(found, name)
    }
}

fn bool_value(is_true: bool) -> Value {
    Value::Bool(if is_true { When::ALWAYS } else { When::NEVER })
}

/// `1.2.3` for `>=1.2`
fn is_version(version: &str, wanted: &str) -> bool {
    let start = wanted.find(|one: char| !"<>=! ".contains(one));
    let (sign, wanted) = wanted.split_at(start.unwrap_or(wanted.len()));
    let parts = |text: &str| -> Vec<Result<u64, String>> {
        let parts = text.split(|one: char| !one.is_ascii_alphanumeric());
        let parts = parts.filter(|part| !part.is_empty());
        parts
            .map(|part| part.parse().map_err(|_| part.to_owned()))
            .collect()
    };
    let order = parts(version).cmp(&parts(wanted));
    match sign.trim() {
        ">=" => order.is_ge(),
        ">" => order.is_gt(),
        "<=" => order.is_le(),
        "<" => order.is_lt(),
        "!=" => order.is_ne(),
        _ => order.is_eq(),
    }
}

#[cfg(test)]
mod tests {
    use super::is_version;

    #[test]
    fn versions() {
        assert!(is_version("1.10.2", ">=1.9") && !is_version("1.10.2", "<1.10"));
        assert!(is_version("2.0", "==2.0") && is_version("2.0", "!=2.1"));
    }
}
