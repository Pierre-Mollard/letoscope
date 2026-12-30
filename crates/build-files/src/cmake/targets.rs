//! The commands that say what is made: the programs, the libraries, their files, their folders and their macros.

use std::rc::Rc;

use super::evaluator::{Evaluator, Level};
use super::syntax::{self, Argument};
use super::value::{Item, hidden, list, shown};
use super::variable::Variable;
use crate::Place;
use crate::conditions::{Unknown, When};
use crate::files::Files;
use crate::text::{Text, Word, has_unknown, is_unknown, mark, only_unknown};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Program,
    Static,
    Shared,
    Module,
    /// Only object files, for other targets.
    Object,
    /// Nothing is made: it only gives folders, macros and files to others.
    Interface,
    /// It comes from another project.
    Imported,
}

/// `add_library` or `add_executable`
#[derive(Clone, Debug)]
pub(super) struct Target {
    /// Nothing defines it: only its files are known.
    pub is_guessed: bool,
    pub name: Rc<str>,
    /// Who has its properties.
    pub owner: Rc<str>,
    /// It can be a static library or a shared one.
    pub kinds: Vec<(When, Kind)>,
    pub when: When,
    pub place: Place,
    /// The folder of its `CMakeLists.txt`.
    pub folder: Rc<str>,
    /// With `ALIAS`, the names of the real ones. In other configurations, it can also be a real one itself.
    pub real: Vec<(When, Rc<str>)>,
}

/// The words that come before the files in `add_library` and `add_executable`.
const KINDS: [&str; 12] = [
    "STATIC",
    "SHARED",
    "MODULE",
    "OBJECT",
    "INTERFACE",
    "IMPORTED",
    "UNKNOWN",
    "GLOBAL",
    "EXCLUDE_FROM_ALL",
    "WIN32",
    "MACOSX_BUNDLE",
    "ALIAS",
];

/// The names that a file of CMake uses without defining them: the modules that come with it.
const FROM_MODULES: [&str; 22] = [
    "check_include_file",
    "check_include_files",
    "check_symbol_exists",
    "check_function_exists",
    "check_c_source_compiles",
    "check_c_source_runs",
    "check_c_compiler_flag",
    "check_cxx_source_compiles",
    "check_cxx_compiler_flag",
    "check_cxx_symbol_exists",
    "check_source_compiles",
    "check_source_runs",
    "check_compiler_flag",
    "check_linker_flag",
    "check_library_exists",
    "check_type_size",
    "check_struct_has_member",
    "check_variable_exists",
    "check_prototype_definition",
    "check_include_file_cxx",
    "test_big_endian",
    "check_objc_source_compiles",
];

/// Those that say nothing of what is compiled.
pub(super) const WITHOUT_EFFECT: [&str; 55] = [
    "cmake_minimum_required",
    "cmake_policy",
    "install",
    "export",
    "mark_as_advanced",
    "add_test",
    "set_tests_properties",
    "enable_testing",
    "add_dependencies",
    "source_group",
    "add_custom_target",
    "define_property",
    "site_name",
    "include_external_msproject",
    "cmake_file_api",
    "target_link_options",
    "target_link_directories",
    "target_compile_features",
    "target_precompile_headers",
    "link_directories",
    "add_link_options",
    "variable_watch",
    "variable_requires",
    "build_command",
    "create_test_sourcelist",
    "cmake_push_check_state",
    "cmake_pop_check_state",
    "cmake_reset_check_state",
    "add_feature_info",
    "feature_summary",
    "set_package_properties",
    "configure_package_config_file",
    "write_basic_package_version_file",
    "find_package_handle_standard_args",
    "find_package_message",
    "find_dependency",
    "set_and_check",
    "check_required_components",
    "check_language",
    "enable_language",
    "include_regular_expression",
    "cpack_add_component",
    "cpack_add_component_group",
    "externalproject_add_step",
    "externalproject_get_property",
    "fetchcontent_declare",
    "fetchcontent_getproperties",
    "gtest_discover_tests",
    "gtest_add_tests",
    "check_ipo_supported",
    "generate_export_header",
    "print_variables",
    "cmake_print_variables",
    "cmake_print_properties",
    "processorcount",
];

/// The properties that say how the files are compiled, or the names of what is made. The others only matter when
/// the project reads them.
pub(super) const READ_PROPERTIES: [&str; 22] = [
    "SOURCES",
    "INCLUDE_DIRECTORIES",
    "COMPILE_DEFINITIONS",
    "COMPILE_OPTIONS",
    "LINK_LIBRARIES",
    "INTERFACE_SOURCES",
    "INTERFACE_INCLUDE_DIRECTORIES",
    "INTERFACE_COMPILE_DEFINITIONS",
    "INTERFACE_COMPILE_OPTIONS",
    "INTERFACE_LINK_LIBRARIES",
    "COMPILE_FLAGS",
    "DEFINE_SYMBOL",
    "HEADER_FILE_ONLY",
    "OUTPUT_NAME",
    "ARCHIVE_OUTPUT_NAME",
    "LIBRARY_OUTPUT_NAME",
    "RUNTIME_OUTPUT_NAME",
    "PREFIX",
    "SUFFIX",
    "ARCHIVE_OUTPUT_DIRECTORY",
    "LIBRARY_OUTPUT_DIRECTORY",
    "RUNTIME_OUTPUT_DIRECTORY",
];

/// The properties of a target that start with the value of a variable: `CMAKE_...`.
const FROM_VARIABLES: [&str; 3] = [
    "ARCHIVE_OUTPUT_DIRECTORY",
    "LIBRARY_OUTPUT_DIRECTORY",
    "RUNTIME_OUTPUT_DIRECTORY",
];

/// The file of a package, when the project has it: `NameConfig.cmake` or `name-config.cmake`. With two of them, nothing
/// says which one it is.
fn package_file(files: &Files, names: &[Rc<str>]) -> Option<String> {
    let mut found = names.iter().flat_map(|name| {
        let lower = name.to_ascii_lowercase();
        let own = [
            format!("{name}Config.cmake"),
            format!("{lower}-config.cmake"),
        ];
        own.into_iter().filter_map(|name| files.only_one(&name))
    });
    found.next().map(str::to_owned)
}

/// The folder that CMake was asked to search, when it finds this file: `share/a-package/cmake/aConfig.cmake` is in `""`.
fn prefix_of<'p>(path: &'p str, names: &[Rc<str>]) -> Option<&'p str> {
    let folders: Vec<&str> = path.split('/').rev().skip(1).collect();
    let is_cmake = |one: &&&str| one.eq_ignore_ascii_case("cmake");
    let mut left = folders.iter().peekable();
    let has_cmake = left.next_if(is_cmake).is_some();
    let is_name = |one: &&&str| {
        let one = one.to_ascii_lowercase();
        let mut names = names.iter();
        names.any(|name| one.starts_with(&*name.to_ascii_lowercase()))
    };
    let has_name = left.next_if(is_name).is_some();
    if has_name && !has_cmake {
        // `lib/cmake/a`
        left.next_if(is_cmake);
    }
    let is_share = |one: &&&str| **one == "share" || one.starts_with("lib");
    if has_name {
        left.next_if(is_share);
    }
    match left.count() {
        0 => Some(""),
        count => path
            .match_indices('/')
            .nth(count - 1)
            .map(|(at, _)| &path[..at]),
    }
}

/// Whether a folder can be the one of a text: each unknown can be any part of a path.
fn is_like(folder: &str, text: &str) -> bool {
    let mut left = folder;
    let mut parts = text.split(is_unknown);
    let first = parts.next().unwrap_or_default();
    if !first.is_empty() {
        let Some(rest) = left.strip_prefix(first) else {
            return false;
        };
        left = rest;
    }
    let parts: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
    let ends_with_unknown = text.ends_with(is_unknown);
    for (number, part) in parts.iter().enumerate() {
        if number + 1 == parts.len() && !ends_with_unknown {
            return left.ends_with(part);
        }
        // Between two unknowns, `/` is also there when one of them is empty.
        let Some(at) = left.find(part) else {
            return *part == "/" && number + 1 == parts.len();
        };
        left = &left[at + part.len()..];
    }
    true
}

impl Evaluator<'_, '_> {
    /// Runs a command that CMake knows by itself.
    pub fn known_command(&mut self, name: &str, arguments: &[Argument], now: When) {
        match name {
            "set" => self.set(arguments, now),
            "unset" => {
                let items = self.items(arguments, now);
                let Some(name) = items.first().and_then(Item::always) else {
                    return;
                };
                let level = match items.get(1) {
                    Some(item) if item.is("CACHE") => Level::Cache,
                    Some(item) if item.is("PARENT_SCOPE") => Level::Parent,
                    _ => Level::Here,
                };
                self.unset(&name, now, level);
            }
            "option" | "cmake_dependent_option" => self.option_command(name, arguments, now),
            "list" => self.list_command(arguments, now),
            "string" => self.string_command(arguments, now),
            "math" => self.math_command(arguments, now),
            "file" => self.file_command(arguments, now),
            "get_filename_component" => self.path_command(arguments, now),
            "cmake_path" => self.cmake_path(arguments, now),
            "get_cmake_property" | "cmake_host_system_information" | "pkg_get_variable" => {
                let items = self.items(arguments, now);
                let is_result = |item: &Item| item.is("RESULT");
                let at = items.iter().position(is_result).map_or(0, |at| at + 1);
                if let Some(name) = items.get(at).and_then(Item::always) {
                    self.assign_unknown(&name, now);
                }
            }
            "include" => self.include(arguments, now),
            "include_guard" => self.include_guard(now),
            "add_subdirectory" => self.add_folder(arguments, now),
            "project" => self.project(arguments, now),
            "add_library" | "add_executable" => {
                self.add_target(arguments, name == "add_executable", now);
            }
            "target_sources"
            | "target_include_directories"
            | "target_compile_definitions"
            | "target_compile_options"
            | "target_link_libraries" => {
                self.target_command(name, arguments, now);
            }
            "include_directories"
            | "add_definitions"
            | "add_compile_definitions"
            | "add_compile_options"
            | "link_libraries"
            | "remove_definitions" => {
                self.folder_command(name, arguments, now);
            }
            "set_target_properties"
            | "set_source_files_properties"
            | "set_directory_properties" => {
                self.set_properties(name, arguments, now);
            }
            "set_property" => self.set_property(arguments, now),
            "get_property" => self.get_property(arguments, now),
            "get_target_property" | "get_source_file_property" => {
                let items = self.items(arguments, now);
                let text = |at: usize| items.get(at).and_then(Item::always);
                let (Some(output), Some(owner), Some(property)) = (text(0), text(1), text(2))
                else {
                    return;
                };
                let target = self
                    .target_of(&owner)
                    .filter(|_| name == "get_target_property");
                let usual = target.and_then(|target| self.usual_property(target, &property));
                if let Some(usual) = usual {
                    return self.assign(&output, Text::literal(usual), now, Level::Here);
                }
                let owner = match name {
                    "get_target_property" => self.owner_of(&owner),
                    _ => self.owner_of_file(&owner),
                };
                let mut value = self.property_in(&owner, &property, now);
                let defined = self.when_property(&owner, &property, now);
                let missing = self.conditions.not(defined);
                value.push(missing, format!("{output}-NOTFOUND"));
                self.assign(&output, value, now, Level::Here);
            }
            "get_directory_property" => {
                let items = self.items(arguments, now);
                let text = |at: usize| items.get(at).and_then(Item::always);
                let (Some(output), Some(property)) = (text(0), text(items.len() - 1)) else {
                    return;
                };
                let owner = folder_owner(&self.folder);
                let value = self.property(&owner, &property).unwrap_or_default();
                self.assign(&output, value, now, Level::Here);
            }
            "cmake_parse_arguments" => self.parse_arguments(arguments, now),
            // The files that the build writes are not in the project.
            "add_custom_command" | "configure_file" => {}
            "separate_arguments" => {
                // Without quotes, the spaces cut the text.
                let items = self.items(arguments, now);
                let Some(name) = items.first().and_then(Item::always) else {
                    return;
                };
                let value = match items.len() {
                    1 => self.value(&name, now),
                    _ => items
                        .last()
                        .map(|item| item.value.clone())
                        .unwrap_or_default(),
                };
                let space = super::value::hidden_letter(' ');
                let pieces = value.pieces.into_iter();
                let pieces =
                    pieces.map(|piece| Word::new(piece.when, piece.text.replace(space, " ")));
                let value = Text {
                    pieces: pieces.collect(),
                };
                self.assign(&name, value, now, Level::Here);
            }
            "aux_source_directory" => {
                let items = self.items(arguments, now);
                let text = |at: usize| items.get(at).and_then(Item::always);
                let (Some(folder), Some(output)) = (text(0), text(1)) else {
                    return;
                };
                let own = self.folder.clone();
                let Some(folder) = self.path_from(&own, &folder) else {
                    return;
                };
                let paths = self.files.matching(&format!("{folder}/*.c"));
                let paths = paths
                    .into_iter()
                    .map(|path| Word::new(When::ALWAYS, self.absolute(path)));
                let value = Text::list(paths);
                self.append(&output, value, now);
            }
            "find_library" | "find_path" | "find_file" | "find_program" | "try_compile"
            | "try_run" => {
                let items = self.items(arguments, now);
                if let Some(name) = items.first().and_then(Item::always) {
                    self.assign_missing(&name, now);
                }
            }
            "find_package" => self.find_package(arguments, now),
            "pkg_check_modules" | "pkg_search_module" => {
                let items = self.items(arguments, now);
                if let Some(name) = items.first().and_then(Item::always) {
                    for end in ["FOUND", "LIBRARIES", "INCLUDE_DIRS", "CFLAGS", "LDFLAGS"] {
                        self.assign_missing(&format!("{name}_{end}"), now);
                    }
                }
            }
            "execute_process" | "exec_program" => {
                let items = self.items(arguments, now);
                let outputs = [
                    "OUTPUT_VARIABLE",
                    "RESULT_VARIABLE",
                    "ERROR_VARIABLE",
                    "RETURN_VALUE",
                ];
                for (at, item) in items.iter().enumerate() {
                    if outputs.iter().any(|output| item.is(output))
                        && let Some(name) = items.get(at + 1).and_then(Item::always)
                    {
                        self.assign_unknown(&name, now);
                    }
                }
            }
            "cmake_language" => match arguments.split_first() {
                Some((what, [name, rest @ ..])) if what.is("CALL") => {
                    let name = self.argument(name, now);
                    match name.always() {
                        Some(name) => self.call_named(&name, rest, now),
                        None => self.report("a function whose name is not known"),
                    }
                }
                Some((what, _)) if what.is("EVAL") => {
                    self.report("commands that the project writes");
                }
                _ => {}
            },
            "fetchcontent_makeavailable" | "fetchcontent_populate" | "externalproject_add" => {
                let items = self.items(arguments, now);
                let name = items.first().and_then(Item::always);
                let shown = shown(self.conditions, &name.unwrap_or_default());
                self.report(format!("a project that the build downloads: {shown}"));
            }
            "message" => {
                let is_error = |first: &Argument| first.is("FATAL_ERROR") || first.is("SEND_ERROR");
                if !arguments.first().is_some_and(is_error) {
                    return;
                }
                // They stay apart: together, they would be a condition on all the options.
                let now = self.whole(now);
                if now == When::ALWAYS {
                    self.report("an error in all the configurations");
                } else if !self.refused.contains(&now) {
                    self.refused.push(now);
                }
            }
            _ if FROM_MODULES.contains(&name) => {
                let items = self.items(arguments, now);
                // The variable comes last, and after the first one for the size of a type.
                let words: Vec<_> = items.iter().filter_map(Item::always).collect();
                let at = match name {
                    "check_type_size" => 1,
                    "check_include_file"
                    | "check_include_files"
                    | "check_include_file_cxx"
                    | "check_function_exists"
                    | "check_c_source_compiles"
                    | "check_c_source_runs"
                    | "check_cxx_source_compiles"
                    | "check_objc_source_compiles" => 1,
                    "check_symbol_exists"
                    | "check_cxx_symbol_exists"
                    | "check_source_compiles"
                    | "check_source_runs"
                    | "check_compiler_flag"
                    | "check_linker_flag" => 2,
                    _ => words.len().saturating_sub(1),
                };
                if let Some(name) = words.get(at.min(words.len().saturating_sub(1))) {
                    self.assign_missing(name, now);
                }
            }
            _ if WITHOUT_EFFECT.contains(&name) => {}
            _ => self.report(format!("a function that is not known: {name}")),
        }
    }

    fn set(&mut self, arguments: &[Argument], now: When) {
        let Some((name, rest)) = arguments.split_first() else {
            return;
        };
        let name = self.argument(name, now);
        let is_parent = rest.last().is_some_and(|last| last.is("PARENT_SCOPE"));
        let cache = rest.iter().position(|one| one.is("CACHE"));
        let end = cache.unwrap_or(rest.len() - usize::from(is_parent));
        let values = &rest[..end];
        let value = match values {
            // A text with many different parts stays as it is.
            [one] => self.argument(one, now),
            _ => {
                let items = self.items(values, now);
                list(self.conditions, &items)
            }
        };
        let is_bare = values.iter().all(|one| one.kind == syntax::Kind::Bare);
        let missing = if is_bare {
            self.when_empty(&value)
        } else {
            When::NEVER
        };
        for name in self.exact_choices(&name) {
            let now = self.conditions.and(name.when, now);
            if now == When::NEVER || name.text.starts_with("ENV{") || name.text.starts_with("$ENV")
            {
                continue;
            }
            if let Some(at) = cache {
                let options = &rest[at + 1..];
                let kind = options
                    .first()
                    .map(|kind| kind.text.clone())
                    .unwrap_or_default();
                let is_forced = &*kind == "INTERNAL" || options.iter().any(|one| one.is("FORCE"));
                self.set_cache(&name.text, value.clone(), &kind, is_forced, now);
            } else {
                let level = match is_parent {
                    true => Level::Parent,
                    false => Level::Here,
                };
                self.assign(&name.text, value.clone(), now, level);
                // Without any value, `set(A ${B})` is `unset(A)`.
                let missing = self.conditions.and(now, missing);
                self.unset(&name.text, missing, level);
            }
        }
    }

    /// When a list has no value.
    pub fn when_empty(&mut self, value: &Text) -> When {
        const MOST: usize = 24;
        let is_always =
            |one: &Word| one.when == When::ALWAYS && &*one.text != " " && !has_unknown(&one.text);
        if value.pieces.iter().any(is_always) || value.pieces.len() > MOST {
            return When::NEVER;
        }
        let filled = value.is_filled(self.conditions);
        self.conditions.not(filled)
    }

    /// `set(NAME value CACHE STRING "...")`: the user can choose another value.
    fn set_cache(&mut self, name: &str, value: Text, kind: &str, is_forced: bool, now: When) {
        let known = self.when_defined(name, now);
        let now = if is_forced {
            now
        } else {
            self.conditions.without(now, known)
        };
        if now == When::NEVER {
            return;
        }
        if is_forced {
            self.assign(name, value, now, Level::Cache);
            // The one of the folder hides it.
            if known != When::NEVER {
                let value = self.value(name, now);
                self.assign(name, value, now, Level::Here);
            }
            return;
        }
        if kind == "BOOL" {
            return self.set_option(name, &value, now);
        }
        let option = self.option(name);
        let is_set = self.conditions.is_set(option);
        let missing = self.conditions.not(is_set);
        let given = Text::literal(hidden(&crate::text::text_of(self.conditions, option)));
        let mut all = given.when(self.conditions, is_set);
        all.append(value.when(self.conditions, missing));
        self.assign(name, all, now, Level::Cache);
    }

    /// `option(NAME "..." ON)`
    fn option_command(&mut self, command: &str, arguments: &[Argument], now: When) {
        let Some(name) = arguments.first() else {
            return;
        };
        let Some(name) = self.argument(name, now).always() else {
            return self.report("an option whose name is not known");
        };
        let known = self.when_defined(&name, now);
        let value = arguments.get(2).map(|value| self.argument(value, now));
        let value = value.unwrap_or_else(|| Text::literal("OFF"));
        if command == "option" {
            let now = self.conditions.without(now, known);
            return self.set_option(&name, &value, now);
        }
        // `cmake_dependent_option(NAME "..." ON "A;NOT B" OFF)`: only an option when the test is true.
        let test = arguments
            .get(3)
            .map(|test| self.argument(test, now))
            .unwrap_or_default();
        let mut possible = now;
        for test in self.words(&test) {
            let text = super::value::plain(&test.text);
            let (commands, _) = super::syntax::commands(&format!("if({text})"));
            let one = match commands.first() {
                Some(command) => self.test(&command.arguments, now),
                None => When::ALWAYS,
            };
            let not_there = self.conditions.not(test.when);
            let one = self.conditions.or(one, not_there);
            possible = self.conditions.and(possible, one);
        }
        self.set_option(&name, &value, possible);
        let other = self.conditions.without(now, possible);
        let forced = arguments.get(4).map(|value| self.argument(value, now));
        self.assign(&name, forced.unwrap_or_default(), other, Level::Here);
    }

    /// Something that is `ON` or `OFF`, and that the user can choose.
    fn set_option(&mut self, name: &str, usual: &Text, now: When) {
        if now == When::NEVER {
            return;
        }
        let option = self.option(name);
        let mut is_on = When::NEVER;
        for choice in self.exact_choices(usual) {
            let text = choice.text.trim();
            let one = match self.only_option(text) {
                // Another option gives the usual value.
                Some(other) => {
                    let usual = self.conditions.is_on(other, false);
                    let on = self.conditions.is_on(option, true);
                    let off = self.conditions.is_on(option, false);
                    let on = self.conditions.and(usual, on);
                    let off = self.conditions.without(off, usual);
                    self.conditions.or(on, off)
                }
                None => self
                    .conditions
                    .is_on(option, crate::conditions::is_on(text)),
            };
            let one = self.conditions.and(one, choice.when);
            is_on = self.conditions.or(is_on, one);
        }
        let mut value = Text::default();
        value.push(is_on, "ON");
        let off = self.conditions.not(is_on);
        value.push(off, "OFF");
        self.assign(name, value, now, Level::Cache);
    }

    fn include(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let Some(first) = items.first() else { return };
        let is_optional = items.iter().any(|item| item.is("OPTIONAL"));
        for name in self.choices_of(first, now) {
            let now = name.when;
            let text = &*name.text;
            let folder = self.folder.clone();
            // The others come with CMake.
            let is_file = text.contains(['/', '.']);
            let own = self
                .path_from(&folder, text)
                .filter(|path| self.can_read(path));
            let found = own.or_else(|| self.module(text, now));
            match found {
                Some(path) => _ = self.read_file(&path, now),
                None if text == "CTest" => {
                    self.set_option("BUILD_TESTING", &Text::literal("ON"), now)
                }
                // One that comes with CMake.
                None if !is_file || is_optional => {}
                None => {
                    let shown = self.shown_path(text);
                    self.report(format!("a file that is not in the project: {shown}"));
                }
            }
        }
    }

    /// A package whose `NameConfig.cmake` is in the project gives its functions. It isn't run: hundreds of projects can use the
    /// same one, and what it compiles is read once, from its own `CMakeLists.txt`. The others come from the computer.
    fn find_package(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let Some(name) = items.first().and_then(Item::always) else {
            return;
        };
        let words = items[1..].iter().filter_map(Item::always);
        let words: Vec<_> = words.skip_while(|one| **one != *"NAMES").skip(1).collect();
        let is_word = |one: &&Rc<str>| {
            let mut letters = one.chars();
            !letters.all(|one| one.is_ascii_uppercase() || one == '_')
        };
        let mut names: Vec<Rc<str>> = words.iter().take_while(is_word).cloned().collect();
        if names.is_empty() {
            names.push(name.clone());
        }
        let found = format!("{name}_FOUND");
        let Some(path) = package_file(self.files, &names) else {
            return self.assign_missing(&found, now);
        };
        self.assign(&found, Text::literal("1"), now, Level::Here);
        self.prove_folder(arguments, &path, &names);
        self.add_library();
    }

    /// `find_package(A HINTS $ENV{A_BASE})`: CMake only searches in some places of this folder, so finding the package there
    /// says which one it is.
    fn prove_folder(&mut self, arguments: &[Argument], path: &str, names: &[Rc<str>]) {
        let Some(folder) = prefix_of(path, names) else {
            return;
        };
        let after = arguments.iter();
        let after = after.skip_while(|one| !one.is("HINTS") && !one.is("PATHS"));
        let mut given = after.filter_map(|one| {
            let name = one.text.strip_prefix("$ENV{")?.strip_suffix('}')?;
            (!name.contains('$')).then(|| Rc::<str>::from(name))
        });
        let (Some(name), None) = (given.next(), given.next()) else {
            return;
        };
        let value = Text::literal(self.absolute(folder));
        self.environment.insert(name.clone(), value);
        // It is given there, and not in the command.
        if !self.has(&name) {
            self.unset(&name, When::ALWAYS, Level::Cache);
        }
    }

    /// The path of `NAME.cmake` in the folders of `CMAKE_MODULE_PATH`.
    fn module(&mut self, name: &str, now: When) -> Option<String> {
        if !self.has("CMAKE_MODULE_PATH") {
            return None;
        }
        let folders = self.value("CMAKE_MODULE_PATH", now);
        let own = self.folder.clone();
        self.words(&folders).into_iter().find_map(|folder| {
            let folder = self.path_from(&own, &folder.text)?;
            let path = crate::files::joined(&folder, &format!("{name}.cmake"))?;
            self.files.has(&path).then_some(path)
        })
    }

    fn include_guard(&mut self, now: When) {
        let file: Rc<str> = (*self.place.file).into();
        let owner: Rc<str> = format!("guard {file}").into();
        let known = self.guards.get(&owner).copied().unwrap_or(When::NEVER);
        let again = self.conditions.and(known, now);
        let now = self.whole(now);
        self.leave(again);
        let known = self.conditions.or(known, now);
        self.guards.insert(owner, known);
    }

    fn add_folder(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let Some(first) = items.first() else { return };
        for name in self.choices_of(first, now) {
            let now = name.when;
            let own = self.folder.clone();
            let path = self.path_from(&own, &name.text);
            // CMake refuses a folder that is already open: the text was empty.
            if path.as_ref().is_some_and(|path| self.is_open(path)) {
                continue;
            }
            if path.is_none() && has_unknown(&name.text) && self.add_any_folder(&name.text, now) {
                continue;
            }
            if !path
                .as_ref()
                .is_some_and(|path| self.read_folder(path, now))
            {
                let shown = self.shown_path(&name.text);
                self.report(format!(
                    "a folder without a CMakeLists.txt in the project: {shown}"
                ));
            }
        }
    }

    /// `add_subdirectory(${ARCH_DIR}/${ARCH})`, when nobody knows the folder: each one below this one, when no other command
    /// adds it, with its condition. `false` when there is none.
    fn add_any_folder(&mut self, text: &str, now: When) -> bool {
        let inside = text.strip_prefix(mark(self.root));
        let text = inside.map_or(text, |inside| inside.trim_start_matches('/'));
        let own = self.folder.to_string();
        let start = match &*own {
            "" => String::new(),
            own => format!("{own}/"),
        };
        let mut found: Vec<String> = Vec::new();
        // Another project, with all that is in it.
        let mut others = self.named_folders();
        for path in self.files.lists_in(&start) {
            let folder = path.strip_suffix("/CMakeLists.txt").unwrap_or_default();
            let is_inside = |other: &String| {
                let rest = folder.strip_prefix(other.as_str());
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            };
            let is_other = folder.is_empty()
                || *folder == *own
                || found.iter().chain(&others).any(is_inside)
                || self.known.contains_key(path)
                || !is_like(folder, text);
            match self.projects.contains(path) {
                true => others.push(folder.to_owned()),
                false if !is_other => found.push(folder.to_owned()),
                false => {}
            }
        }
        for folder in &found {
            let when = self.is_folder(text, folder);
            let now = self.conditions.and(now, when);
            if now != When::NEVER {
                self.read_folder(folder, now);
            }
        }
        !found.is_empty()
    }

    /// When a text that isn't known is this folder.
    fn is_folder(&mut self, text: &str, folder: &str) -> When {
        let (_, last) = text.rsplit_once('/').unwrap_or(("", text));
        let name = folder.rsplit('/').next().unwrap_or(folder);
        let is_whole = !text.contains('/');
        match only_unknown(last) {
            Some(option) if is_whole => self.conditions.is(option, folder),
            Some(option) => self.conditions.is(option, name),
            None => {
                // Only one of them is there.
                let shown = self.shown_path(text);
                let whole = self.conditions.unknown(Unknown::Text(shown.into()));
                self.conditions.is(whole, folder)
            }
        }
    }

    fn project(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let Some(name) = items.first().map(|item| item.value.clone()) else {
            return;
        };
        let folder = self.folder.clone();
        let (source, binary) = (self.absolute(&folder), self.built(&folder));
        let version = items.iter().position(|item| item.is("VERSION"));
        let version = version
            .and_then(|at| items.get(at + 1))
            .map(|item| item.value.clone());
        let known = name.always();
        let mut names = vec!["PROJECT".to_owned()];
        names.extend(known.map(|name| name.to_string()));
        for start in names {
            for (end, value) in [("SOURCE_DIR", &source), ("BINARY_DIR", &binary)] {
                self.assign(
                    &format!("{start}_{end}"),
                    Text::literal(value.as_str()),
                    now,
                    Level::Here,
                );
            }
            let whole = version.clone().unwrap_or_default();
            let parts = whole.always().unwrap_or_default();
            let mut parts = parts.split('.');
            for end in ["MAJOR", "MINOR", "PATCH", "TWEAK"] {
                let part = Text::literal(parts.next().unwrap_or_default());
                self.assign(&format!("{start}_VERSION_{end}"), part, now, Level::Here);
            }
            self.assign(&format!("{start}_VERSION"), whole, now, Level::Here);
        }
        if !self.has("CMAKE_PROJECT_NAME") {
            self.assign(
                "CMAKE_PROJECT_NAME",
                name.clone(),
                When::ALWAYS,
                Level::Cache,
            );
        }
        self.assign("PROJECT_NAME", name, now, Level::Here);
    }

    /// `add_library(name STATIC a.c b.c)`
    fn add_target(&mut self, arguments: &[Argument], is_program: bool, now: When) {
        let items = self.items(arguments, now);
        let Some((name, rest)) = items.split_first() else {
            return;
        };
        let mut kinds: Vec<(When, Kind)> = Vec::new();
        let mut start = 0;
        let mut is_alias = false;
        // `${KIND}` can be `STATIC` in some configurations and `SHARED` in the others.
        for item in rest {
            let words = self.choices_of(item, now);
            let is_word = |word: &Word| word.text.is_empty() || KINDS.contains(&&*word.text);
            if words.is_empty() || !words.iter().all(is_word) {
                break;
            }
            start += 1;
            for word in words {
                let kind = match &*word.text {
                    "STATIC" => Kind::Static,
                    "SHARED" => Kind::Shared,
                    "MODULE" => Kind::Module,
                    "OBJECT" => Kind::Object,
                    "INTERFACE" => Kind::Interface,
                    "IMPORTED" => Kind::Imported,
                    word => {
                        is_alias |= word == "ALIAS";
                        continue;
                    }
                };
                for (known, _) in &mut kinds {
                    *known = self.conditions.without(*known, word.when);
                }
                kinds.push((word.when, kind));
            }
        }
        let mut usual = now;
        for (when, _) in &kinds {
            usual = self.conditions.without(usual, *when);
        }
        if is_program {
            kinds.push((usual, Kind::Program));
        } else if usual != When::NEVER {
            let shared = self.is_on("BUILD_SHARED_LIBS", now);
            kinds.push((self.conditions.and(usual, shared), Kind::Shared));
            kinds.push((self.conditions.without(usual, shared), Kind::Static));
        }
        let rest = &rest[start..];
        for name in self.choices_of(name, now) {
            let now = name.when;
            if name.text.is_empty() || name.text.contains(' ') {
                self.report("a target whose name is not known");
                continue;
            }
            let number = self.target_number(&name.text, now);
            if is_alias {
                let real = rest.first().map(|item| self.choices_of(item, now));
                for real in real.unwrap_or_default() {
                    let when = self.whole(real.when);
                    self.targets[number].real.push((when, real.text));
                }
                continue;
            }
            for (when, kind) in &kinds {
                let when = self.conditions.and(*when, now);
                let when = self.whole(when);
                if when != When::NEVER {
                    self.targets[number].kinds.push((when, *kind));
                }
            }
            let owner = self.targets[number].owner.clone();
            self.start_target(&owner, now);
            let sources = self.values(rest, now);
            let folder = self.folder.clone();
            self.add_sources(&owner, "SOURCES", sources, &folder, now);
        }
    }

    fn target_number(&mut self, name: &Rc<str>, now: When) -> usize {
        let now = self.whole(now);
        // When a function of the project makes it, who calls this one says more.
        let place = self.called_from.as_ref().unwrap_or(&self.place).clone();
        if let Some(&number) = self.target_names.get(name) {
            let when = self.conditions.or(self.targets[number].when, now);
            let target = &mut self.targets[number];
            target.when = when;
            return number;
        }
        let number = self.targets.len();
        self.targets.push(Target {
            is_guessed: false,
            name: name.clone(),
            owner: format!("target {name}").into(),
            kinds: Vec::new(),
            when: now,
            place,
            folder: self.folder.clone(),
            real: Vec::new(),
        });
        self.target_names.insert(name.clone(), number);
        number
    }

    /// What a new target takes from its folder, and from some variables.
    fn start_target(&mut self, owner: &Rc<str>, now: When) {
        let folder = folder_owner(&self.folder);
        for name in [
            "INCLUDE_DIRECTORIES",
            "SYSTEM_DIRECTORIES",
            "COMPILE_OPTIONS",
            "LINK_LIBRARIES",
        ] {
            if let Some(value) = self.property(&folder, name) {
                self.add_property(owner, name, value, now);
            }
        }
        for name in FROM_VARIABLES {
            let variable = format!("CMAKE_{name}");
            let now = self.when_defined(&variable, now);
            if now != When::NEVER {
                let value = self.value(&variable, now);
                self.add_property(owner, name, value, now);
            }
        }
    }

    /// The sources of a target. A path starts from the folder of the command, or from where it is built.
    fn add_sources(
        &mut self,
        owner: &Rc<str>,
        name: &str,
        words: Vec<Word>,
        folder: &str,
        now: When,
    ) {
        let mut found = Text::default();
        for word in words {
            let text = self.whole_source(&word.text, folder);
            found.push(word.when, text);
            found.push(When::ALWAYS, " ");
        }
        self.add_property(owner, name, found, now);
    }

    pub fn whole_source(&self, text: &str, folder: &str) -> Rc<str> {
        let is_whole =
            text.starts_with('/') || text.starts_with("$<") || text.starts_with(is_unknown);
        if is_whole {
            return text.into();
        }
        match self.path_from(folder, text) {
            Some(path) if self.files.has(&path) => self.absolute(&path).into(),
            _ => self.whole_path(&self.built(folder), text).into(),
        }
    }

    /// The value of a property, when a command gives it one.
    pub fn property(&mut self, owner: &str, name: &str) -> Option<Text> {
        let known = self.properties.get_mut(&(owner.into(), name.into()))?;
        Some(known.alone(self.conditions, When::ALWAYS))
    }

    /// The same in some configurations.
    fn property_in(&mut self, owner: &str, name: &str, now: When) -> Text {
        let now = self.whole(now);
        let known = self.properties.get_mut(&(owner.into(), name.into()));
        known
            .map(|known| known.alone(self.conditions, now))
            .unwrap_or_default()
    }

    /// When a command gives a value to a property.
    pub fn when_property(&mut self, owner: &str, name: &str, now: When) -> When {
        let now = self.whole(now);
        let known = self.properties.get(&(owner.into(), name.into()));
        known.map_or(When::NEVER, |known| known.defined(self.conditions, now).0)
    }

    fn property_mut(&mut self, owner: &str, name: &str) -> &mut Variable {
        let known = self.properties.entry((owner.into(), name.into()));
        known.or_default()
    }

    /// Adds some values to a property.
    pub fn add_property(&mut self, owner: &str, name: &str, value: Text, now: When) {
        let now = self.whole(now);
        self.property_mut(owner, name).add(value, now);
    }

    fn replace_property(&mut self, owner: &str, name: &str, value: Text, now: When) {
        let now = self.whole(now);
        self.property_mut(owner, name).set(value, now);
    }

    /// Adds some values before the others.
    fn start_property(&mut self, owner: &str, name: &str, value: Text, now: When) {
        let now = self.whole(now);
        self.property_mut(owner, name).start(value, now);
    }

    /// Who has the properties of a target. Those of an alias are those of the real one.
    pub fn owner_of(&self, target: &str) -> Rc<str> {
        let number = self.target_of(target).or_else(|| self.find_target(target));
        number.map_or("target ".into(), |number| {
            self.targets[number].owner.clone()
        })
    }

    pub fn owner_of_file(&self, path: &str) -> Rc<str> {
        file_owner(&self.whole_source(path, &self.folder), &self.folder)
    }

    /// `target_compile_definitions(name PRIVATE A=1 PUBLIC B)`
    fn target_command(&mut self, command: &str, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let Some((target, rest)) = items.split_first() else {
            return;
        };
        let targets = self.choices_of(target, now);
        let rest = self.split(rest);
        let property = match command {
            "target_sources" => "SOURCES",
            "target_include_directories" => "INCLUDE_DIRECTORIES",
            "target_compile_definitions" => "COMPILE_DEFINITIONS",
            "target_compile_options" => "COMPILE_OPTIONS",
            _ => "LINK_LIBRARIES",
        };
        // Without a word before, a library is for the target and for those that use it.
        let given = property == "LINK_LIBRARIES";
        let mut is_given = if given { When::ALWAYS } else { When::NEVER };
        let (mut is_own, mut is_system) = (When::ALWAYS, When::NEVER);
        let mut is_first = false;
        let mut own = Text::default();
        let mut given = Text::default();
        let (mut system, mut given_system) = (Text::default(), Text::default());
        let mut skipped = 0;
        for item in &rest {
            if skipped > 0 {
                skipped -= 1;
                continue;
            }
            let when = item.when;
            match item.always().as_deref() {
                Some("PRIVATE" | "LINK_PRIVATE") => {
                    is_own = self.switch(is_own, when, true);
                    is_given = self.switch(is_given, when, false);
                }
                Some("PUBLIC" | "LINK_PUBLIC") => {
                    is_own = self.switch(is_own, when, true);
                    is_given = self.switch(is_given, when, true);
                }
                Some("INTERFACE" | "LINK_INTERFACE_LIBRARIES") => {
                    is_own = self.switch(is_own, when, false);
                    is_given = self.switch(is_given, when, true);
                }
                Some("SYSTEM") => is_system = self.switch(is_system, when, true),
                Some("BEFORE") => is_first = true,
                Some("AFTER" | "debug" | "optimized" | "general" | "FILES") => {}
                // `FILE_SET HEADERS BASE_DIRS a FILES b.h`: only headers.
                Some("FILE_SET" | "TYPE" | "BASE_DIRS") => skipped = 1,
                _ => {
                    for word in self.values(std::slice::from_ref(item), now) {
                        if property == "COMPILE_OPTIONS" && !is_useful(&word.text) {
                            continue;
                        }
                        let text = self.value_for(property, &word.text);
                        for (list, is_there) in [
                            (&mut own, is_own),
                            (&mut given, is_given),
                            (&mut system, self.conditions.and(is_system, is_own)),
                            (&mut given_system, self.conditions.and(is_system, is_given)),
                        ] {
                            if is_there != When::NEVER {
                                let when = self.conditions.and(word.when, is_there);
                                list.push(when, text.clone());
                                list.push(When::ALWAYS, " ");
                            }
                        }
                    }
                }
            }
        }
        for target in targets {
            let now = target.when;
            if self.find_target(&target.text).is_none() {
                // Its files are compiled somewhere: only the rest is not known.
                let has_name = !has_unknown(&target.text) && !target.text.is_empty();
                if property == "SOURCES" && has_name && self.has_library {
                    let number = self.target_number(&target.text, now);
                    let now = self.whole(now);
                    self.targets[number].kinds.push((now, Kind::Object));
                    self.targets[number].is_guessed = true;
                } else {
                    let shown = shown(self.conditions, &target.text);
                    self.report(format!("a target that is not known: {shown}"));
                    continue;
                }
            }
            let owner = self.owner_of(&target.text);
            for (start, value) in [("", &own), ("INTERFACE_", &given)] {
                let name = format!("{start}{property}");
                if value.pieces.is_empty() {
                    continue;
                }
                if is_first {
                    self.start_property(&owner, &name, value.clone(), now);
                } else {
                    self.add_property(&owner, &name, value.clone(), now);
                }
            }
            for (start, value) in [("", &system), ("INTERFACE_", &given_system)] {
                if !value.pieces.is_empty() {
                    let name = format!("{start}SYSTEM_DIRECTORIES");
                    self.add_property(&owner, &name, value.clone(), now);
                }
            }
        }
    }

    /// A value of a property, as it is kept: a folder has its whole path, and a macro no `-D`.
    fn value_for(&self, property: &str, text: &str) -> Rc<str> {
        let is_expression = text.starts_with("$<");
        match property {
            "SOURCES" => self.whole_source(text, &self.folder),
            "INCLUDE_DIRECTORIES" if !is_expression => {
                self.whole_path(&self.absolute(&self.folder), text).into()
            }
            "COMPILE_DEFINITIONS" => text.strip_prefix("-D").unwrap_or(text).into(),
            _ => text.into(),
        }
    }

    /// `include_directories(a b)`: for all the targets of the folder, and for the folders inside.
    fn folder_command(&mut self, command: &str, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let property = match command {
            "include_directories" => "INCLUDE_DIRECTORIES",
            "add_compile_options" => "COMPILE_OPTIONS",
            "link_libraries" => "LINK_LIBRARIES",
            _ => "COMPILE_DEFINITIONS",
        };
        let is_system = items.iter().any(|item| item.is("SYSTEM"));
        let is_first = items.iter().any(|item| item.is("BEFORE"));
        let words = items.iter().filter(|item| {
            !["SYSTEM", "BEFORE", "AFTER"]
                .iter()
                .any(|word| item.is(word))
        });
        let words: Vec<_> = words.cloned().collect();
        let (mut found, mut options) = (Text::default(), Text::default());
        for word in self.values(&words, now) {
            // `add_definitions(-DA -Wall)`: the others are options.
            let is_macro = ["-D", "/D"]
                .iter()
                .any(|start| word.text.starts_with(start));
            let is_option = command == "add_definitions" && !is_macro;
            if (is_option || property == "COMPILE_OPTIONS") && !is_useful(&word.text) {
                continue;
            }
            let list = match is_option {
                true => &mut options,
                false => &mut found,
            };
            let text = match command {
                "add_definitions" if is_macro => word.text[2..].into(),
                _ => self.value_for(property, &word.text),
            };
            list.push(word.when, text);
            list.push(When::ALWAYS, " ");
        }
        let owner = folder_owner(&self.folder);
        if command == "remove_definitions" {
            return;
        }
        // The folders are also for the targets that are already there.
        let mut owners = vec![owner.clone()];
        if property == "INCLUDE_DIRECTORIES" {
            let own = self
                .targets
                .iter()
                .filter(|target| target.folder == self.folder);
            owners.extend(own.map(|target| target.owner.clone()));
        }
        for owner in owners {
            if is_first {
                self.start_property(&owner, property, found.clone(), now);
            } else {
                self.add_property(&owner, property, found.clone(), now);
            }
            if is_system {
                self.add_property(&owner, "SYSTEM_DIRECTORIES", found.clone(), now);
            }
        }
        if !options.pieces.is_empty() {
            self.add_property(&owner, "COMPILE_OPTIONS", options, now);
        }
    }

    /// A folder starts with what the one around it has.
    pub fn start_folder(&mut self, around: &str) {
        let (from, to) = (folder_owner(around), folder_owner(&self.folder));
        let names = [
            "INCLUDE_DIRECTORIES",
            "SYSTEM_DIRECTORIES",
            "COMPILE_OPTIONS",
            "COMPILE_DEFINITIONS",
            "LINK_LIBRARIES",
        ];
        for name in names {
            let known = self.properties.get(&(from.clone(), name.into()));
            if let Some(known) = known.filter(|_| from != to).cloned() {
                self.properties.insert((to.clone(), name.into()), known);
            }
        }
    }

    /// At the end of a folder: the variables that count for all its targets, wherever they are set.
    pub fn end_folder(&mut self) {
        let owner = folder_owner(&self.folder);
        let types = ["DEBUG", "RELEASE", "RELWITHDEBINFO", "MINSIZEREL"];
        let mut names: Vec<String> = vec![
            "CMAKE_INCLUDE_CURRENT_DIR".into(),
            "CMAKE_BUILD_TYPE".into(),
        ];
        for language in ["C", "CXX", "ASM"] {
            names.push(format!("CMAKE_{language}_FLAGS"));
            names.extend(types.map(|kind| format!("CMAKE_{language}_FLAGS_{kind}")));
        }
        for name in names {
            if self.has(&name) {
                let value = self.value(&name, When::ALWAYS);
                self.replace_property(&owner, &name, value, When::ALWAYS);
            }
        }
    }

    /// `set_target_properties(a b PROPERTIES NAME value)`
    fn set_properties(&mut self, command: &str, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let Some(at) = items.iter().position(|item| item.is("PROPERTIES")) else {
            return;
        };
        let names = self.values(&items[..at], now);
        let owners: Vec<(When, Rc<str>)> = match command {
            "set_directory_properties" => vec![(When::ALWAYS, folder_owner(&self.folder))],
            "set_target_properties" => names
                .iter()
                .map(|name| (name.when, self.owner_of(&name.text)))
                .collect(),
            _ => names
                .iter()
                .map(|name| (name.when, self.owner_of_file(&name.text)))
                .collect(),
        };
        for pair in items[at + 1..].chunks(2) {
            let [name, value] = pair else { break };
            let Some(name) = name.always() else { continue };
            for (when, owner) in &owners {
                let now = self.conditions.and(*when, now);
                if now != When::NEVER {
                    self.replace_property(owner, &name, value.value.clone(), now);
                }
            }
        }
    }

    /// Who has a property: `TARGET a b`, `GLOBAL`, `DIRECTORY`...
    fn owners(&mut self, kind: &str, items: &[Item], now: When) -> Vec<(When, Rc<str>)> {
        let names = self.values(items, now);
        match kind {
            "GLOBAL" => vec![(When::ALWAYS, "global".into())],
            "DIRECTORY" if names.is_empty() => vec![(When::ALWAYS, folder_owner(&self.folder))],
            _ => {
                let owners = names.iter().map(|name| {
                    let own = self.folder.clone();
                    let owner = match kind {
                        "TARGET" => self.owner_of(&name.text),
                        "SOURCE" => self.owner_of_file(&name.text),
                        "DIRECTORY" => {
                            let path = self.path_from(&own, &name.text);
                            folder_owner(&path.unwrap_or_default())
                        }
                        _ => format!("{kind} {}", name.text).into(),
                    };
                    (name.when, owner)
                });
                owners.collect()
            }
        }
    }

    /// `set_property(TARGET a APPEND PROPERTY NAME value)`
    fn set_property(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let Some(at) = items.iter().position(|item| item.is("PROPERTY")) else {
            return;
        };
        let is_flag = |item: &Item| item.is("APPEND") || item.is("APPEND_STRING");
        let end = items[..at].iter().position(is_flag).unwrap_or(at);
        let is_added = end < at;
        let is_text = items[..at].iter().any(|item| item.is("APPEND_STRING"));
        let (Some(kind), Some(name)) =
            (items[0].always(), items.get(at + 1).and_then(Item::always))
        else {
            return;
        };
        let owners = self.owners(&kind, &items[1..end.max(1)], now);
        let value = list(self.conditions, &items[at + 2..]);
        for (when, owner) in owners {
            let now = self.conditions.and(when, now);
            if now == When::NEVER {
                continue;
            }
            if is_added && !is_text {
                self.add_property(&owner, &name, value.clone(), now);
            } else if is_added {
                let now = self.whole(now);
                self.property_mut(&owner, &name)
                    .add_text(value.clone(), now);
            } else {
                self.replace_property(&owner, &name, value.clone(), now);
            }
        }
    }

    /// `get_property(output TARGET a PROPERTY NAME)`
    fn get_property(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let Some(at) = items.iter().position(|item| item.is("PROPERTY")) else {
            return;
        };
        let text = |at: usize| items.get(at).and_then(Item::always);
        let (Some(output), Some(kind), Some(name)) = (text(0), text(1), text(at + 1)) else {
            return;
        };
        let owners = self.owners(&kind, &items[2.min(at)..at], now);
        let is_test = items
            .get(at + 2)
            .is_some_and(|item| item.is("SET") || item.is("DEFINED"));
        let mut found = Text::default();
        for (when, owner) in owners {
            let now = self.conditions.and(now, when);
            let mut value = Text::default();
            if is_test {
                let defined = self.when_property(&owner, &name, now);
                value.push(defined, "1");
                value.push(self.conditions.not(defined), "0");
            } else {
                value = self.property_in(&owner, &name, now);
            }
            found.append(value.when(self.conditions, when));
        }
        self.assign(&output, found, now, Level::Here);
    }

    /// `cmake_parse_arguments(PREFIX "OPTIONS" "ONE" "SEVERAL" ${ARGN})`
    fn parse_arguments(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        // `PARSE_ARGV 1 PREFIX ...` takes those of the function.
        let is_own = items.first().is_some_and(|item| item.is("PARSE_ARGV"));
        let start = if is_own { 2 } else { 0 };
        let Some(prefix) = items.get(start).and_then(Item::always) else {
            return self.report("arguments that are not understood");
        };
        let mut names = |at: usize| -> Vec<Rc<str>> {
            let value = items
                .get(start + at)
                .map(|item| item.value.clone())
                .unwrap_or_default();
            self.words(&value)
                .into_iter()
                .map(|word| word.text)
                .collect()
        };
        let (options, ones, lists) = (names(1), names(2), names(3));
        let given: Vec<Item> = if is_own {
            let from = items
                .get(1)
                .and_then(Item::always)
                .and_then(|text| text.parse().ok());
            let all = self.value("ARGV", now);
            let words = self.words(&all).into_iter().skip(from.unwrap_or(0));
            words.map(Item::word).collect()
        } else {
            self.split(items.get(start + 4..).unwrap_or_default())
        };
        let (mut texts, mut lost): (Vec<(Rc<str>, Text, When)>, Text) =
            (Vec::new(), Text::default());
        // The word before, for each configuration. `None` for those that belong to nothing.
        let mut states: Vec<(When, Option<Rc<str>>)> = vec![(When::ALWAYS, None)];
        let mut flags: Vec<(Rc<str>, When)> = Vec::new();
        for item in given {
            let word = item.always();
            let is_in = |names: &[Rc<str>]| word.as_ref().is_some_and(|word| names.contains(word));
            let is_option = is_in(&options);
            if is_option || is_in(&ones) || is_in(&lists) {
                let word = word.clone().expect("it is one of the names");
                let mut next = Vec::new();
                for (when, state) in states {
                    let without = self.conditions.without(when, item.when);
                    if without != When::NEVER {
                        next.push((without, state));
                    }
                }
                if is_option {
                    flags.push((word, item.when));
                    next.push((item.when, None));
                } else {
                    let known = texts.iter_mut().find(|(known, ..)| *known == word);
                    match known {
                        Some((.., defined)) => *defined = self.conditions.or(*defined, item.when),
                        None => texts.push((word.clone(), Text::default(), item.when)),
                    }
                    next.push((item.when, Some(word)));
                }
                states = next;
                continue;
            }
            let mut next = Vec::new();
            for (when, state) in states {
                let here = self.conditions.and(when, item.when);
                let Some(name) = state.clone().filter(|_| here != When::NEVER) else {
                    lost.append(item.value.clone().when(self.conditions, here));
                    lost.push(When::ALWAYS, " ");
                    next.push((when, state));
                    continue;
                };
                let known = texts.iter().position(|(known, ..)| *known == name);
                let known = known.unwrap_or_else(|| {
                    texts.push((name.clone(), Text::default(), When::NEVER));
                    texts.len() - 1
                });
                let is_one = ones.contains(&name);
                let value = item.value.clone().when(self.conditions, here);
                let (_, text, _) = &mut texts[known];
                if is_one {
                    // The last one wins.
                    let not_here = self.conditions.not(here);
                    *text = std::mem::take(text).when(self.conditions, not_here);
                    text.append(value);
                    let left = self.conditions.without(when, here);
                    next.push((here, None));
                    if left != When::NEVER {
                        next.push((left, state));
                    }
                } else {
                    text.append(value);
                    text.push(When::ALWAYS, " ");
                    next.push((when, state));
                }
            }
            // The configurations without any word before are together.
            let mut alone = When::NEVER;
            next.retain(|(when, state)| {
                if state.is_none() {
                    alone = self.conditions.or(alone, *when);
                }
                state.is_some()
            });
            next.push((alone, None));
            states = next;
        }
        for name in options {
            let mut when = When::NEVER;
            for (_, here) in flags.iter().filter(|(flag, _)| *flag == name) {
                when = self.conditions.or(when, *here);
            }
            let not = self.conditions.not(when);
            let mut value = Text::default();
            value.push(when, "TRUE");
            value.push(not, "FALSE");
            self.assign(&format!("{prefix}_{name}"), value, now, Level::Here);
        }
        for name in ones.iter().chain(&lists) {
            let found = texts.iter().find(|(known, ..)| known == name);
            let (value, defined) = match found {
                Some((_, value, defined)) => (value.clone(), *defined),
                None => (Text::default(), When::NEVER),
            };
            let name = format!("{prefix}_{name}");
            self.unset(&name, now, Level::Here);
            // A word without anything after it says nothing.
            let empty = self.when_empty(&value);
            let defined = self.conditions.without(defined, empty);
            let here = self.conditions.and(now, defined);
            if here != When::NEVER {
                self.assign(&name, value, here, Level::Here);
            }
        }
        self.assign(
            &format!("{prefix}_UNPARSED_ARGUMENTS"),
            lost,
            now,
            Level::Here,
        );
        self.assign(
            &format!("{prefix}_KEYWORDS_MISSING_VALUES"),
            Text::default(),
            now,
            Level::Here,
        );
    }
}

/// Whether an option of the compiler can say where the headers are, or give a macro. `-Wall` doesn't.
fn is_useful(option: &str) -> bool {
    let known = ["-D", "-U", "-I", "-i", "/D", "/U", "/I", "SHELL:"];
    let is_option = option.starts_with(['-', '/']) || option.starts_with("$<");
    !is_option || has_unknown(option) || known.iter().any(|known| option.contains(known))
}

/// The properties of a file are only for the targets of the folder that sets them.
pub(super) fn file_owner(path: &str, folder: &str) -> Rc<str> {
    format!("file {path} for {folder}").into()
}

pub(super) fn folder_owner(folder: &str) -> Rc<str> {
    format!("folder {folder}").into()
}
