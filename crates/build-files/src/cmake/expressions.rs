//! The expressions between `$<` and `>`, whose value is only known once all the files are read:
//! `$<$<CONFIG:Debug>:-DDEBUG>`.

use std::cmp::Ordering;

use super::esp_idf::Asked;
use super::evaluator::Evaluator;
use super::made::{COMPILE_DEFINITIONS, COMPILE_OPTIONS, INCLUDE_DIRECTORIES, SOURCES};
use super::targets::folder_owner;
use super::value::{compare_versions, plain, shown};
use crate::conditions::{When, is_on};
use crate::text::{Text, Word, are_same, has_unknown, only_unknown};

/// Beyond this, the targets need each other.
const MAX_DEPTH: usize = 40;

/// Before the name of a target whose object files are used: `$<TARGET_OBJECTS:name>`.
pub(super) const OBJECTS: char = '\u{E005}';

/// What an expression is for.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Around<'a> {
    pub target: Option<usize>,
    /// `C`, `CXX`, `ASM`... Empty when it is not for a file.
    pub language: &'a str,
    pub depth: usize,
}

impl Evaluator<'_, '_> {
    /// The values of a property, without any expression left.
    pub fn values_of(&mut self, value: &Text, around: Around) -> Vec<Word> {
        let words = self.words(value);
        if !words.iter().any(|word| word.text.contains("$<")) {
            return words;
        }
        let mut found = Vec::with_capacity(words.len());
        let mut words = words.into_iter();
        while let Some(word) = words.next() {
            let mut depth = open_count(&word.text, 0);
            if depth == 0 && !word.text.contains("$<") {
                found.push(word);
                continue;
            }
            // `$<A:b;c>` is cut like any other list.
            let mut whole = Text { pieces: vec![word] };
            while depth > 0 {
                let Some(next) = words.next() else { break };
                depth = open_count(&next.text, depth);
                whole.push(next.when, format!(" {}", next.text));
            }
            for choice in self.exact_choices(&whole) {
                let value = self.with_expressions(&choice.text, around);
                for mut word in self.words(&value) {
                    word.when = self.conditions.and(word.when, choice.when);
                    if word.when != When::NEVER {
                        found.push(word);
                    }
                }
            }
        }
        found
    }

    fn with_expressions(&mut self, text: &str, around: Around) -> Text {
        let mut found = Text::default();
        let mut rest = text;
        while let Some(start) = rest.find("$<") {
            found.push(When::ALWAYS, &rest[..start]);
            let inside = &rest[start + 2..];
            let Some(end) = end_of(inside, '>') else {
                rest = &rest[start..];
                break;
            };
            found.append(self.expression(&inside[..end], around));
            rest = &inside[end + 1..];
        }
        found.push(When::ALWAYS, rest);
        found
    }

    fn expression(&mut self, inside: &str, around: Around) -> Text {
        if around.depth > MAX_DEPTH {
            self.report("expressions that need each other");
            return Text::default();
        }
        let around = Around {
            depth: around.depth + 1,
            ..around
        };
        let (name, rest) = match end_of(inside, ':') {
            Some(at) => (&inside[..at], &inside[at + 1..]),
            None => (inside, ""),
        };
        let name = self.with_expressions(name, around);
        let mut found = Text::default();
        for name in self.exact_choices(&name) {
            let value = match name.text.trim() {
                "0" | "" => continue,
                "1" => self.with_expressions(rest, around),
                name => self.named(name, rest, around),
            };
            found.append(value.when(self.conditions, name.when));
        }
        found
    }

    fn named(&mut self, name: &str, rest: &str, around: Around) -> Text {
        let mut arguments = Vec::new();
        let mut left = rest;
        while let Some(end) = end_of(left, ',') {
            arguments.push(&left[..end]);
            left = &left[end + 1..];
        }
        arguments.push(left);
        let count = arguments.len();
        let value = |all: &mut Self, at: usize| {
            let text = arguments.get(at).copied().unwrap_or_default();
            all.with_expressions(text, around)
        };
        let when = match name {
            "BUILD_INTERFACE"
            | "BUILD_LOCAL_INTERFACE"
            | "LINK_ONLY"
            | "GENEX_EVAL"
            | "COMPILE_ONLY" => {
                let value = self.with_expressions(rest, around);
                return match name {
                    "GENEX_EVAL" => Text::list(self.values_of(&value, around)),
                    _ => value,
                };
            }
            "INSTALL_INTERFACE" | "INSTALL_PREFIX" => return Text::default(),
            "LINK_LIBRARY" | "LINK_GROUP" => {
                let rest = rest.split_once(',').map_or("", |(_, rest)| rest);
                return self.with_expressions(&rest.replace(',', " "), around);
            }
            "TARGET_GENEX_EVAL" => {
                let around = Around {
                    target: self.target_of(arguments[0]),
                    ..around
                };
                let rest = rest.split_once(',').map_or("", |(_, rest)| rest);
                return self.with_expressions(rest, around);
            }
            "COMMA" => return Text::literal(","),
            "ANGLE-R" => return Text::literal(">"),
            "SEMICOLON" => return Text::literal(" "),
            "QUOTE" => return Text::literal("\""),
            "LOWER_CASE" | "UPPER_CASE" => {
                let mut value = value(self, 0);
                for piece in &mut value.pieces {
                    piece.text = match name {
                        "LOWER_CASE" => piece.text.to_lowercase().into(),
                        _ => piece.text.to_uppercase().into(),
                    };
                }
                return value;
            }
            "JOIN" => {
                let (list, between) = (value(self, 0), value(self, 1));
                let between = between.always().unwrap_or_default();
                let mut found = Text::default();
                let mut before = When::NEVER;
                for word in self.words(&list) {
                    let both = self.conditions.and(before, word.when);
                    found.push(both, between.clone());
                    before = self.conditions.or(before, word.when);
                    found.push(word.when, word.text);
                }
                return found;
            }
            "REMOVE_DUPLICATES" => return value(self, 0),
            "FILTER" => {
                let (list, kind, regex) = (value(self, 0), value(self, 1), value(self, 2));
                let is_kept = kind.always().is_some_and(|kind| &*kind == "INCLUDE");
                let regex = regex
                    .always()
                    .and_then(|text| super::regex::Regex::new(&plain(&text)));
                let mut words = self.words(&list);
                if let Some(regex) = regex {
                    words.retain(|word| regex.find(&plain(&word.text), 0).is_some() == is_kept);
                }
                return Text::list(words);
            }
            "TARGET_OBJECTS" => {
                let name = value(self, 0).always().unwrap_or_default();
                return Text::literal(format!("{OBJECTS}{name}"));
            }
            "TARGET_PROPERTY" => {
                let target = match count {
                    1 => around.target,
                    _ => value(self, 0)
                        .always()
                        .and_then(|name| self.target_of(&name)),
                };
                let property = value(self, count - 1).always().unwrap_or_default();
                return match target {
                    Some(target) => Text::list(self.property_of(target, &property, around)),
                    None => Text::default(),
                };
            }
            "TARGET_NAME_IF_EXISTS" => {
                let name = value(self, 0);
                let known = name
                    .always()
                    .is_some_and(|name| self.target_of(&name).is_some());
                return if known { name } else { Text::default() };
            }
            "CONFIG" if rest.is_empty() => return self.build_type(around),
            "C_COMPILER_ID"
            | "CXX_COMPILER_ID"
            | "PLATFORM_ID"
            | "C_COMPILER_VERSION"
            | "CXX_COMPILER_VERSION"
            | "COMPILE_LANGUAGE"
                if rest.is_empty() =>
            {
                return match name {
                    "PLATFORM_ID" => self.value("CMAKE_SYSTEM_NAME", When::ALWAYS),
                    "COMPILE_LANGUAGE" => Text::literal(around.language),
                    _ => self.value(&format!("CMAKE_{name}"), When::ALWAYS),
                };
            }

            // Those that are true or false.
            "CONFIG" => {
                let kind = self.build_type(around);
                self.is_one_of(&kind, rest, around, true)
            }
            "PLATFORM_ID" => {
                let system = self.value("CMAKE_SYSTEM_NAME", When::ALWAYS);
                self.is_one_of(&system, rest, around, false)
            }
            "C_COMPILER_ID" | "CXX_COMPILER_ID" | "ASM_COMPILER_ID" | "OBJC_COMPILER_ID" => {
                let compiler = self.value(&format!("CMAKE_{name}"), When::ALWAYS);
                self.is_one_of(&compiler, rest, around, false)
            }
            "C_COMPILER_VERSION" | "CXX_COMPILER_VERSION" => {
                let version = self.value(&format!("CMAKE_{name}"), When::ALWAYS);
                self.is_one_of(&version, rest, around, false)
            }
            "COMPILE_LANGUAGE" | "LINK_LANGUAGE" => {
                self.is_one_of(&Text::literal(around.language), rest, around, false)
            }
            "COMPILE_LANG_AND_ID" | "LINK_LANG_AND_ID" => {
                let language = value(self, 0).always().unwrap_or_default();
                if *language != *around.language {
                    When::NEVER
                } else {
                    let name = format!("CMAKE_{language}_COMPILER_ID");
                    let compiler = self.value(&name, When::ALWAYS);
                    let rest = rest.split_once(',').map_or("", |(_, rest)| rest);
                    self.is_one_of(&compiler, rest, around, false)
                }
            }
            "BOOL" => {
                let value = value(self, 0);
                self.is_text_true(&value)
            }
            "NOT" => {
                let value = value(self, 0);
                let when = self.is_text_true(&value);
                self.conditions.not(when)
            }
            "AND" | "OR" => {
                let is_and = name == "AND";
                let mut found = if is_and { When::ALWAYS } else { When::NEVER };
                for at in 0..count {
                    let one = value(self, at);
                    let one = self.is_text_true(&one);
                    found = match is_and {
                        true => self.conditions.and(found, one),
                        false => self.conditions.or(found, one),
                    };
                }
                found
            }
            "IF" => {
                let test = value(self, 0);
                let when = self.is_text_true(&test);
                let not = self.conditions.not(when);
                let mut found = value(self, 1).when(self.conditions, when);
                found.append(value(self, 2).when(self.conditions, not));
                return found;
            }
            "STREQUAL" | "EQUAL" => {
                let (one, other) = (value(self, 0), value(self, 1));
                self.are_same(&one, &other)
            }
            "STRLESS" | "STRGREATER" => When::NEVER,
            "IN_LIST" => {
                let (one, list) = (value(self, 0), value(self, 1));
                let mut found = When::NEVER;
                for word in self.words(&list) {
                    let is_same = self.are_same(&one, &Text::literal(word.text));
                    let here = self.conditions.and(is_same, word.when);
                    found = self.conditions.or(found, here);
                }
                found
            }
            "VERSION_LESS"
            | "VERSION_GREATER"
            | "VERSION_EQUAL"
            | "VERSION_LESS_EQUAL"
            | "VERSION_GREATER_EQUAL" => {
                let (one, other) = (value(self, 0), value(self, 1));
                self.compare_all(name, &one, &other)
            }
            "TARGET_EXISTS" => {
                let name = value(self, 0).always().unwrap_or_default();
                match self.target_of(&name) {
                    Some(target) => self.targets[target].when,
                    None => When::NEVER,
                }
            }
            // The path of what a target makes, and all the others.
            _ => {
                let shown = shown(self.conditions, &format!("$<{name}:{rest}>"));
                return Text::literal(self.unknown_text(shown));
            }
        };
        let mut found = Text::default();
        found.push(when, "1");
        let not = self.conditions.not(when);
        found.push(not, "0");
        found
    }

    /// `Debug`, `Release`... for the folder of a target.
    pub fn build_type(&mut self, around: Around) -> Text {
        let folder = around
            .target
            .map(|target| self.targets[target].folder.clone());
        let owner = folder_owner(&folder.unwrap_or_else(|| self.top.clone()));
        let known = self.property(&owner, "CMAKE_BUILD_TYPE");
        known.unwrap_or_else(|| self.value("CMAKE_BUILD_TYPE", When::ALWAYS))
    }

    fn is_one_of(&mut self, text: &Text, names: &str, around: Around, any_case: bool) -> When {
        let names = self.with_expressions(&names.replace(',', " "), around);
        let names = self.words(&names);
        let mut found = When::NEVER;
        for one in self.exact_choices(text) {
            for name in &names {
                let is_same = if any_case && one.text.eq_ignore_ascii_case(&name.text) {
                    When::ALWAYS
                } else {
                    are_same(self.conditions, &one.text, &name.text)
                };
                let here = self.conditions.and(one.when, name.when);
                let here = self.conditions.and(here, is_same);
                found = self.conditions.or(found, here);
            }
        }
        found
    }

    fn is_text_true(&mut self, text: &Text) -> When {
        let mut found = When::NEVER;
        for choice in self.exact_choices(text) {
            let text = choice.text.trim();
            let one = match only_unknown(text) {
                Some(option) => self.conditions.is_on(option, false),
                None if is_on(text) => When::ALWAYS,
                None => When::NEVER,
            };
            let one = self.conditions.and(one, choice.when);
            found = self.conditions.or(found, one);
        }
        found
    }

    fn compare_all(&mut self, name: &str, one: &Text, other: &Text) -> When {
        let mut found = When::NEVER;
        let others = self.exact_choices(other);
        for one in self.exact_choices(one) {
            for other in &others {
                let here = self.conditions.and(one.when, other.when);
                let is_true = if has_unknown(&one.text) || has_unknown(&other.text) {
                    let sign = match name {
                        "VERSION_LESS" => "<",
                        "VERSION_GREATER" => ">",
                        "VERSION_EQUAL" => "=",
                        "VERSION_LESS_EQUAL" => "<=",
                        _ => ">=",
                    };
                    let left = shown(self.conditions, &one.text);
                    let right = shown(self.conditions, &other.text);
                    self.unknown_test(format!("{left} {sign} {right}"))
                } else {
                    let order = compare_versions(&one.text, &other.text);
                    let is_true = match name {
                        "VERSION_LESS" => order == Ordering::Less,
                        "VERSION_GREATER" => order == Ordering::Greater,
                        "VERSION_EQUAL" => order == Ordering::Equal,
                        "VERSION_LESS_EQUAL" => order != Ordering::Greater,
                        _ => order != Ordering::Less,
                    };
                    if is_true { When::ALWAYS } else { When::NEVER }
                };
                let here = self.conditions.and(here, is_true);
                found = self.conditions.or(found, here);
            }
        }
        found
    }

    /// The number of a target. A component of ESP-IDF is searched from the folder that is read.
    pub fn find_target(&self, name: &str) -> Option<usize> {
        if let Some(number) = self.target_names.get(name) {
            return Some(*number);
        }
        match self.components.asked(name, &self.folder)? {
            Asked::One(found) => found.ok(),
            Asked::Maybe(found) => found,
            Asked::All(_) => None,
        }
    }

    /// The same, or the real one for a name that is only an alias.
    pub fn target_of(&self, name: &str) -> Option<usize> {
        let mut number = self.find_target(name)?;
        for _ in 0..MAX_DEPTH {
            let target = &self.targets[number];
            let Some((_, real)) = target.real.first().filter(|_| target.kinds.is_empty()) else {
                break;
            };
            number = self.find_target(real)?;
        }
        Some(number)
    }

    /// The properties that every target has.
    pub fn usual_property(&self, target: usize, name: &str) -> Option<String> {
        let known = &self.targets[target];
        Some(match name {
            "NAME" => known.name.to_string(),
            "SOURCE_DIR" => self.absolute(&known.folder),
            "BINARY_DIR" => self.built(&known.folder),
            _ => return None,
        })
    }

    /// `$<TARGET_PROPERTY:name,PROPERTY>`
    fn property_of(&mut self, target: usize, property: &str, around: Around) -> Vec<Word> {
        let shared = [
            SOURCES,
            INCLUDE_DIRECTORIES,
            COMPILE_DEFINITIONS,
            COMPILE_OPTIONS,
        ];
        for names in shared {
            if property == names.0 || property == names.1 {
                return self.all_values(target, names, property == names.0, around);
            }
        }
        let known = &self.targets[target];
        let owner = known.owner.clone();
        if let Some(value) = self.usual_property(target, property) {
            return vec![Word::new(When::ALWAYS, value)];
        }
        match self.property(&owner, property) {
            Some(value) => self.values_of(&value, around),
            None => Vec::new(),
        }
    }
}

/// How many `$<` are still open at the end of a text.
fn open_count(text: &str, mut depth: usize) -> usize {
    let bytes = text.as_bytes();
    for (at, byte) in bytes.iter().enumerate() {
        match byte {
            b'$' if bytes.get(at + 1) == Some(&b'<') => depth += 1,
            b'>' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

/// Where a letter is, outside of the expressions that are inside.
fn end_of(text: &str, wanted: char) -> Option<usize> {
    let mut depth = 0;
    let mut before = ' ';
    for (at, letter) in text.char_indices() {
        if depth == 0 && letter == wanted {
            return Some(at);
        }
        match letter {
            '<' if before == '$' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ => {}
        }
        before = letter;
    }
    None
}
