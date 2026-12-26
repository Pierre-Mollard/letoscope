//! What the commands of a recipe do: compile some files, or start another Make.

use std::rc::Rc;

use super::evaluator::{Evaluator, Given, simple_path};
use super::products::{self, Step};
use super::shell::{Command, Commands};
use super::walk::Ran;
use crate::conditions::{Conditions, When};
use crate::hash::HashMap;
use crate::text::{Word, describe, has_unknown, is_unknown, only_unknown};
use crate::{FolderKind, Place};

/// Files compiled together, with the options of the command.
#[derive(Clone, Debug)]
pub(crate) struct Compile {
    pub place: Place,
    pub when: When,
    /// From the folder of the project.
    pub files: Vec<Word>,
    pub folders: Vec<FolderOption>,
    pub macros: Vec<MacroOption>,
    /// The headers of `-include`.
    pub included: Vec<Word>,
    /// The options that are not known, such as `$(CFLAGS)`.
    pub unknown: Vec<Word>,
}

/// `-Isrc`
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FolderOption {
    pub when: When,
    pub kind: FolderKind,
    /// As it is written, once the variables are replaced.
    pub text: Rc<str>,
    /// From the folder of the project, when it is inside.
    pub path: Option<String>,
}

/// `-DNAME=1`, or `-UNAME`
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MacroOption {
    pub when: When,
    pub name: String,
    /// `None` when it is removed.
    pub value: Option<String>,
}

/// `$(MAKE) -C lib all CFLAGS=-g`
#[derive(Clone, Debug)]
pub(crate) struct SubMake {
    pub when: When,
    pub folder: String,
    pub file: Option<String>,
    pub targets: Vec<Word>,
    pub variables: Vec<Given>,
}

/// What some commands do.
#[derive(Default)]
pub(crate) struct Done {
    pub compiled: Vec<Compile>,
    pub makes: Vec<SubMake>,
    pub steps: Vec<Step>,
}

/// When something is compiled.
pub(crate) fn when_compiled(conditions: &mut Conditions, compiled: &[Compile]) -> When {
    let mut found = When::NEVER;
    for one in compiled {
        for file in &one.files {
            let when = conditions.and(one.when, file.when);
            found = conditions.or(found, when);
        }
    }
    found
}

impl Done {
    pub fn when_compiled(&self, conditions: &mut Conditions) -> When {
        when_compiled(conditions, &self.compiled)
    }

    /// Only keeps what is done in some configurations.
    pub fn limit(&mut self, conditions: &mut Conditions, limit: When) {
        for one in &mut self.compiled {
            one.when = conditions.and(one.when, limit);
        }
        for one in &mut self.makes {
            one.when = conditions.and(one.when, limit);
        }
        for one in &mut self.steps {
            one.when = conditions.and(one.when, limit);
        }
        self.compiled.retain(|one| one.when != When::NEVER);
        self.makes.retain(|one| one.when != When::NEVER);
        self.steps.retain(|one| one.when != When::NEVER);
    }
}

/// Where a command runs.
#[derive(Clone)]
struct Around {
    /// The folder of `cd`, for each configuration. `None` when it is not known.
    folders: Vec<(When, Option<String>)>,
}

/// Reads the commands of a line.
pub(crate) fn read(all: &mut Evaluator, ran: Ran, done: &mut Done) {
    let folder = Some(all.folder.to_string());
    let around = Around {
        folders: vec![(When::ALWAYS, folder)],
    };
    // One for each `(` that is open.
    let mut arounds = vec![around];
    // The variables of `for file in a b c`.
    let mut variables: HashMap<String, Vec<Word>> = HashMap::default();
    let place = std::mem::replace(&mut all.place, ran.place.clone());
    for mut command in ran.commands.list.clone() {
        while arounds.len() > command.depth + 1 {
            arounds.pop();
        }
        while arounds.len() <= command.depth {
            arounds.push(arounds[arounds.len() - 1].clone());
        }
        command.when = all.conditions.and(command.when, ran.when);
        if command.when == When::NEVER {
            continue;
        }
        for word in &mut command.words {
            let when = all.conditions.and(word.when, command.when);
            word.when = all.conditions.simplify(when, command.when);
        }
        command.words.retain(|word| word.when != When::NEVER);
        let is_start =
            |word: &Word| matches!(&*word.text, "do" | "then" | "else" | "{" | "!" | "if");
        while command.words.first().is_some_and(is_start) {
            command.words.remove(0);
        }
        if let Some((name, values)) = loop_of(&command) {
            variables.insert(name, values);
            continue;
        }
        for command in with_variables(all, command, &variables) {
            let around = arounds.last_mut().expect("there is always one");
            one(all, &ran, command, around, done);
        }
    }
    all.place = place;
}

/// `file` and its values, for `for file in a b c`.
fn loop_of(command: &Command) -> Option<(String, Vec<Word>)> {
    let [first, name, inside, values @ ..] = &command.words[..] else {
        return None;
    };
    let is_loop = &*first.text == "for" && &*inside.text == "in";
    is_loop.then(|| (name.text.to_string(), values.to_vec()))
}

/// The command for each value of the variable of a loop.
fn with_variables(
    all: &mut Evaluator,
    command: Command,
    variables: &HashMap<String, Vec<Word>>,
) -> Vec<Command> {
    for (name, values) in variables {
        let forms = [format!("${{{name}}}"), format!("${name}")];
        let is_used = |word: &Word| forms.iter().any(|form| word.text.contains(form));
        if !command.words.iter().any(is_used) {
            continue;
        }
        let mut found = Vec::new();
        for value in values {
            let mut command = command.clone();
            command.when = all.conditions.and(command.when, value.when);
            for word in &mut command.words {
                for form in &forms {
                    word.text = word.text.replace(form, &value.text).into();
                }
            }
            if command.when != When::NEVER {
                found.push(command);
            }
        }
        return found;
    }
    vec![command]
}

fn one(all: &mut Evaluator, ran: &Ran, mut command: Command, around: &mut Around, done: &mut Done) {
    let (commands, target) = (&ran.commands, &ran.target);
    let Some(first) = command.words.first() else {
        return;
    };
    let first = first.text.clone();
    let name = first.rsplit('/').next().unwrap_or_default();
    let is_make = matches!(name, "make" | "gmake");
    if !is_make {
        let mut words = Vec::with_capacity(command.words.len());
        for word in &command.words {
            match commands.choices(all.conditions, word) {
                Some(choices) => words.extend(choices),
                None => all.report("a word of a command with too many different values"),
            }
        }
        command.words = words;
    }
    let command = &command;
    if name == "cd" {
        return change_folder(all, command, around);
    }
    for (when, folder) in around.folders.clone() {
        let when = all.conditions.and(when, command.when);
        if when == When::NEVER {
            continue;
        }
        let Some(folder) = folder else {
            if is_make {
                all.report("a Make in a folder that is not known");
            }
            continue;
        };
        if is_make {
            sub_make(all, commands, command, when, &folder, done);
            continue;
        }
        done.compiled.extend(compile(all, command, when, &folder));
        products::read(all, command, target, when, &folder, &mut done.steps);
    }
}

fn change_folder(all: &mut Evaluator, command: &Command, around: &mut Around) {
    let mut folders = Vec::new();
    for (when, folder) in std::mem::take(&mut around.folders) {
        let without = all.conditions.without(when, command.when);
        let with = all.conditions.and(when, command.when);
        for word in command.words.iter().skip(1) {
            let when = all.conditions.and(with, word.when);
            if when != When::NEVER {
                let folder = folder.as_ref();
                let folder = folder.and_then(|folder| all.path_from(folder, &word.text));
                folders.push((when, folder));
            }
        }
        if without != When::NEVER {
            folders.push((without, folder));
        }
    }
    around.folders = folders;
}

fn sub_make(
    all: &mut Evaluator,
    commands: &Commands,
    command: &Command,
    when: When,
    folder: &str,
    done: &mut Done,
) {
    let mut found = SubMake {
        when,
        folder: folder.to_owned(),
        file: None,
        targets: Vec::new(),
        variables: Vec::new(),
    };
    let mut words = command.words.iter().skip(1).peekable();
    while let Some(word) = words.next() {
        let text = &*word.text;
        // `-C lib` or `-Clib`
        let mut value = |letter: &str| {
            let rest = text.strip_prefix(letter)?;
            if rest.is_empty() {
                words.next().map(|next| next.text.clone())
            } else {
                Some(rest.into())
            }
        };
        if let Some(folder) = value("-C").or_else(|| value("--directory=")) {
            let Some(path) = all.path_from(&found.folder, &folder) else {
                return all.report_path(
                    "a Make in a folder that is not known",
                    &folder,
                    When::ALWAYS,
                );
            };
            found.folder = path;
        } else if let Some(file) = value("-f").or_else(|| value("--file=")) {
            found.file = all.path_from(&found.folder, &file);
        } else if text.starts_with('-') || only_unknown(text).is_some() {
        } else if let Some((name, value)) = text.split_once('=') {
            let name = name.trim_end_matches([':', '+']);
            let mut value = commands.text(value).when(all.conditions, word.when);
            value.pieces.retain(|piece| piece.when != When::NEVER);
            found.variables.push(Given {
                name: name.into(),
                when: word.when,
                value,
            });
        } else {
            found
                .targets
                .push(Word::new(word.when, simple_path(&word.text)));
        }
    }
    // A script can start Make in a folder that it chooses: `make -C $dir`.
    if found.folder.contains('$') {
        return all.report("a Make in a folder that a script chooses");
    }
    done.makes.push(found);
}

/// The options that are followed by a value.
const WITH_VALUE: [&str; 14] = [
    "-I",
    "-D",
    "-U",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "-imacros",
    "-o",
    "-MF",
    "-MT",
    "-MQ",
    "-x",
    "-arch",
];

fn compile(all: &mut Evaluator, command: &Command, when: When, folder: &str) -> Option<Compile> {
    let has = |option: &str| command.words.iter().any(|word| &*word.text == option);
    let is_compiler = is_compiler(command);
    let is_only_read = !has("-c") && (has("-E") || has("-M") || has("-MM"));
    if is_only_read || !(is_compiler || has("-c") && !is_other_program(command)) {
        return None;
    }
    let mut found = options(all, &command.words[1..], folder);
    found.when = when;
    if found.files.is_empty() {
        return None;
    }
    found.merge(all.conditions);
    Some(found)
}

/// The files and the options of a command, without its first word.
pub(crate) fn options(all: &mut Evaluator, words: &[Word], folder: &str) -> Compile {
    let mut found = Compile::new(all.place.clone());
    // An option whose value is the next word.
    let mut open: Vec<(&str, When)> = Vec::new();
    for word in words {
        let mut left = word.when;
        for (option, there) in std::mem::take(&mut open) {
            let here = all.conditions.and(left, there);
            if here != When::NEVER {
                add_option(all, &mut found, option, &word.text, here, folder);
                left = all.conditions.without(left, here);
            }
        }
        if left == When::NEVER {
            continue;
        }
        let text = &*word.text;
        if let Some(option) = WITH_VALUE.iter().find(|option| **option == text) {
            open.push((option, left));
        } else if let Some(option) = WITH_VALUE[..4]
            .iter()
            .chain(&["-iquote"])
            .find(|option| text.starts_with(**option))
        {
            add_option(all, &mut found, option, &text[option.len()..], left, folder);
        } else if only_unknown(text).is_some() {
            found.unknown.push(Word::new(left, text));
        } else if !text.starts_with('-') && is_source(text) {
            add_sources(all, &mut found, text, left, folder);
        }
    }
    found
}

impl Compile {
    /// Whether there is no option.
    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.macros.is_empty() && self.included.is_empty()
    }

    pub fn new(place: Place) -> Self {
        Self {
            place,
            when: When::ALWAYS,
            files: Vec::new(),
            folders: Vec::new(),
            macros: Vec::new(),
            included: Vec::new(),
            unknown: Vec::new(),
        }
    }

    /// Adds the options of another command after its own, in some configurations.
    pub fn extend(&mut self, conditions: &mut Conditions, other: &Self, when: When) {
        self.extend_folders(conditions, other, when);
        let mut and = |list: &When| conditions.and(*list, when);
        self.macros
            .extend(other.macros.iter().map(|one| MacroOption {
                when: and(&one.when),
                ..one.clone()
            }));
        let included = other.included.iter();
        self.included
            .extend(included.map(|one| Word::new(and(&one.when), one.text.clone())));
    }

    /// The same for the folders only.
    pub fn extend_folders(&mut self, conditions: &mut Conditions, other: &Self, when: When) {
        let folders = other.folders.iter().map(|one| FolderOption {
            when: conditions.and(one.when, when),
            ..one.clone()
        });
        self.folders.extend(folders);
    }

    /// The same for only one of its files.
    pub fn for_file(&self, conditions: &mut Conditions, file: &Word, around: When) -> Self {
        let when = conditions.and(self.when, around);
        Self {
            when: conditions.and(when, file.when),
            files: vec![Word::new(When::ALWAYS, file.text.clone())],
            ..self.clone()
        }
    }

    /// Adds another way to compile the same file, when it is the same one or when they are never both
    /// used in one configuration. `false` when it isn't possible.
    pub fn join(&mut self, conditions: &mut Conditions, other: &Self) -> bool {
        let is_same = self.folders == other.folders
            && self.macros == other.macros
            && self.included == other.included
            && self.unknown == other.unknown;
        if is_same {
            self.when = conditions.or(self.when, other.when);
            return true;
        }
        if self.place != other.place || conditions.and(self.when, other.when) != When::NEVER {
            return false;
        }
        let whens = (self.when, other.when);
        let folders = joined(conditions, whens, &self.folders, &other.folders);
        let macros = joined(conditions, whens, &self.macros, &other.macros);
        let included = joined(conditions, whens, &self.included, &other.included);
        let unknown = joined(conditions, whens, &self.unknown, &other.unknown);
        let (Some(folders), Some(macros), Some(included), Some(unknown)) =
            (folders, macros, included, unknown)
        else {
            return false;
        };
        self.when = conditions.or(whens.0, whens.1);
        (self.folders, self.macros) = (folders, macros);
        (self.included, self.unknown) = (included, unknown);
        self.simplify(conditions, When::ALWAYS);
        true
    }

    /// Puts together the same options for different configurations.
    pub fn merge(&mut self, conditions: &mut Conditions) {
        let mut folders: Vec<FolderOption> = Vec::with_capacity(self.folders.len());
        for one in std::mem::take(&mut self.folders) {
            let same = |other: &&mut FolderOption| {
                let is_same_text = one.path.is_some() || other.text == one.text;
                (other.kind, &other.path) == (one.kind, &one.path) && is_same_text
            };
            match folders.iter_mut().find(same) {
                Some(known) => known.when = conditions.or(known.when, one.when),
                None => folders.push(one),
            }
        }
        self.folders = folders;
        let mut macros: Vec<MacroOption> = Vec::with_capacity(self.macros.len());
        for one in std::mem::take(&mut self.macros) {
            // `-DA=1 -DA=2 -DA=1`: the last one is the good one.
            let last = macros.iter_mut().rev().find(|other| other.name == one.name);
            match last.filter(|last| last.value == one.value) {
                Some(known) => known.when = conditions.or(known.when, one.when),
                None => macros.push(one),
            }
        }
        // Only the order of those with the same name matters.
        macros.sort_by(|one, other| one.name.cmp(&other.name));
        self.macros = macros;
        for list in [&mut self.unknown, &mut self.included] {
            let mut words: Vec<Word> = Vec::with_capacity(list.len());
            for one in std::mem::take(list) {
                match words.iter_mut().find(|other| other.text == one.text) {
                    Some(known) => known.when = conditions.or(known.when, one.when),
                    None => words.push(one),
                }
            }
            *list = words;
        }
    }

    /// Removes from the conditions what is always true.
    pub fn simplify(&mut self, conditions: &mut Conditions, valid: When) {
        self.when = conditions.simplify(self.when, valid);
        let known = conditions.and(self.when, valid);
        for one in &mut self.folders {
            one.when = conditions.simplify(one.when, known);
        }
        for one in &mut self.macros {
            one.when = conditions.simplify(one.when, known);
        }
        for list in [&mut self.unknown, &mut self.included, &mut self.files] {
            for one in list {
                one.when = conditions.simplify(one.when, known);
            }
        }
        self.folders.retain(|one| one.when != When::NEVER);
        self.macros.retain(|one| one.when != When::NEVER);
        self.unknown.retain(|one| one.when != When::NEVER);
        self.included.retain(|one| one.when != When::NEVER);
        self.files.retain(|one| one.when != When::NEVER);
    }
}

/// Something with a condition, in a list.
trait Conditional: Clone {
    fn when(&mut self) -> &mut When;
    /// Whether they are the same, whatever their conditions are.
    fn is_like(&self, other: &Self) -> bool;
}

impl Conditional for FolderOption {
    fn when(&mut self) -> &mut When {
        &mut self.when
    }

    fn is_like(&self, other: &Self) -> bool {
        (self.kind, &self.text, &self.path) == (other.kind, &other.text, &other.path)
    }
}

impl Conditional for MacroOption {
    fn when(&mut self) -> &mut When {
        &mut self.when
    }

    fn is_like(&self, other: &Self) -> bool {
        (&self.name, &self.value) == (&other.name, &other.value)
    }
}

impl Conditional for Word {
    fn when(&mut self) -> &mut When {
        &mut self.when
    }

    fn is_like(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

/// Two lists for different configurations, in one. `None` when they don't have the same order.
fn joined<T: Conditional>(
    conditions: &mut Conditions,
    whens: (When, When),
    one: &[T],
    other: &[T],
) -> Option<Vec<T>> {
    let mut found = Vec::with_capacity(one.len().max(other.len()));
    let mut rest = other.iter().cloned();
    for part in one {
        let mut part = part.clone();
        let mut when = conditions.and(*part.when(), whens.0);
        if other.iter().any(|other| other.is_like(&part)) {
            // Those before are only in the other list.
            loop {
                let mut next = rest.next()?;
                let there = conditions.and(*next.when(), whens.1);
                if next.is_like(&part) {
                    when = conditions.or(when, there);
                    break;
                }
                *next.when() = there;
                found.push(next);
            }
        }
        *part.when() = when;
        found.push(part);
    }
    for mut part in rest {
        *part.when() = conditions.and(*part.when(), whens.1);
        found.push(part);
    }
    Some(found)
}

fn add_option(
    all: &mut Evaluator,
    found: &mut Compile,
    option: &str,
    value: &str,
    when: When,
    folder: &str,
) {
    let kind = match option {
        "-I" => FolderKind::Usual,
        "-isystem" => FolderKind::System,
        "-iquote" => FolderKind::Quoted,
        "-idirafter" => FolderKind::Last,
        "-D" | "-U" => {
            let (name, text) = value.split_once('=').unwrap_or((value, "1"));
            let name = describe(all.conditions, name);
            let text = describe(all.conditions, text);
            return found.macros.push(MacroOption {
                when,
                name,
                value: (option == "-D").then_some(text),
            });
        }
        "-include" | "-imacros" => {
            let path = all.path_from(folder, value);
            let shown = path.unwrap_or_else(|| describe(all.conditions, value));
            return found.included.push(Word::new(when, shown));
        }
        _ => return,
    };
    let known = all.path_from(folder, value);
    found.folders.push(FolderOption {
        when,
        kind,
        text: describe(all.conditions, value).into(),
        path: known,
    });
}

fn add_sources(all: &mut Evaluator, found: &mut Compile, text: &str, when: When, folder: &str) {
    let Some(path) = all.path_from(folder, text) else {
        return all.report_path(
            "a compiled file whose path is not known",
            text,
            When::ALWAYS,
        );
    };
    // The shell replaces `*.c`.
    for file in all.files.matching(&path) {
        found.files.push(Word::new(when, file));
    }
}

pub(crate) fn is_source(text: &str) -> bool {
    let ends = [".c", ".cc", ".cpp", ".cxx", ".C", ".S", ".s", ".m", ".mm"];
    ends.iter().any(|end| text.ends_with(end))
}

/// Whether one of the first words is the name of a C compiler, or a compiler that is not known:
/// `ccache gcc-12`, `$(CC)`.
fn is_compiler(command: &Command) -> bool {
    const MOST: usize = 5;
    let mut first = command.words.iter().take(MOST);
    first.any(|word| {
        let text = &*word.text;
        if text.starts_with('-') || is_source(text) || text.contains('=') {
            return false;
        }
        let name = text.rsplit('/').next().unwrap_or_default();
        let name =
            name.trim_end_matches(|one: char| one.is_ascii_digit() || matches!(one, '.' | '-'));
        let ends = ["cc", "clang", "++", "tcc", "icx", "CC"];
        let is_known = ends.iter().any(|end| name.ends_with(end)) || matches!(name, "c" | "xlc");
        is_known || is_option_compiler(text)
    })
}

/// `$(CC)`, or what `./configure` or a command gives for it.
fn is_option_compiler(text: &str) -> bool {
    has_unknown(text)
        && text
            .chars()
            .all(|one| is_unknown(one) || !one.is_alphanumeric())
}

/// `sh -c` runs a script.
pub(crate) fn is_other_program(command: &Command) -> bool {
    let name = command.words.first().map(|word| &*word.text);
    let name = name
        .and_then(|name| name.rsplit('/').next())
        .unwrap_or_default();
    let names = [
        "sh", "bash", "dash", "zsh", "python", "python3", "perl", "git", "tar", "install", "cat",
        "wc", "grep", "cmp", "find", "sort", "echo", "printf", "test", "[", "rm", "cp", "mv",
    ];
    names.contains(&name)
}
