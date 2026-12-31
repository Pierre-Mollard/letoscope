//! What the commands of a recipe do: compile some files, or start another Make.

use std::borrow::Cow;
use std::rc::Rc;

use super::evaluator::{Evaluator, Given, simple_path};
use super::links::Link;
use super::products::{self, Step};
use super::script::is_script;
use super::shell::{Command, Commands, has_quoted};
use super::walk::Ran;
use crate::conditions::{Conditions, NOT_KNOWN, Unknown, When};
use crate::files::Rivals;
use crate::hash::HashMap;
use crate::text::{Text, Word, describe, has_unknown, is_unknown, only_unknown, text_of};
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
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FolderOption {
    pub when: When,
    pub kind: FolderKind,
    /// As it is written, once the variables are replaced.
    pub text: Rc<str>,
    /// From the folder of the project, when it is inside.
    pub path: Option<Rc<str>>,
}

/// `-DNAME=1`, or `-UNAME`
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MacroOption {
    pub when: When,
    pub name: Rc<str>,
    /// `None` when it is removed.
    pub value: Option<Rc<str>>,
}

/// `$(MAKE) -C lib all CFLAGS=-g`
#[derive(Clone, Debug)]
pub(crate) struct SubMake {
    pub when: When,
    pub folder: String,
    pub file: Option<String>,
    pub targets: Vec<Word>,
    pub variables: Vec<Given>,
    /// `A=b make`: the Makefile can change them, unlike those after `make`.
    pub environment: Vec<Given>,
}

/// What some commands do.
#[derive(Default)]
pub(crate) struct Done {
    pub compiled: Vec<Compile>,
    pub makes: Vec<SubMake>,
    pub steps: Vec<Step>,
    /// The folders where `../configure` writes the Makefiles, and the folder of this one.
    pub configured: Vec<(String, String)>,
    pub links: Vec<Link>,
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

/// Where a command runs: the folder of `cd`, for each configuration. `None` when it is not known.
pub(crate) type Folders = Vec<(When, Option<String>)>;

/// Reads the commands of a line.
pub(crate) fn read(all: &mut Evaluator, mut ran: Ran, known: &mut Known, done: &mut Done) {
    let folder = Some(all.folder.to_string());
    let around = ran.folders.take();
    let around = around.unwrap_or_else(|| vec![(When::ALWAYS, folder)]);
    // One for each `(` that is open.
    let mut arounds = vec![around];
    // The variables of `for file in a b c`.
    let mut variables: HashMap<String, Vec<Word>> = HashMap::default();
    let place = std::mem::replace(&mut all.place, ran.place.clone());
    for mut command in std::mem::take(&mut ran.commands.list) {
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
            word.when = all.conditions.inside(word.when, command.when);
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
            one(all, &ran, command, around, known, done);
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

fn one(
    all: &mut Evaluator,
    ran: &Ran,
    mut command: Command,
    around: &mut Folders,
    known: &mut Known,
    done: &mut Done,
) {
    let (commands, target) = (&ran.commands, &ran.target);
    // `A=b "$(MAKE)"`: the quotes change nothing.
    let count = given_before(&command.words);
    if let Some(word) = command.words.get_mut(count)
        && has_quoted(&word.text)
        && let Some(text) = commands.text(&word.text).always()
    {
        word.text = text;
    }
    let after = command.words.get(count);
    let is_make = |word: &Word| matches!(word.text.rsplit('/').next(), Some("make" | "gmake"));
    let given: Vec<Word> = match after.is_some_and(is_make) {
        true => command
            .words
            .drain(..given_before(&command.words))
            .collect(),
        false => Vec::new(),
    };
    let Some(first) = command.words.first() else {
        return;
    };
    let first = first.text.clone();
    let name = first.rsplit('/').next().unwrap_or_default();
    let is_make = matches!(name, "make" | "gmake");
    if !is_make && command.words.iter().any(|word| has_quoted(&word.text)) {
        let mut words = Vec::with_capacity(command.words.len());
        for word in &command.words {
            if !has_quoted(&word.text) {
                words.push(word.clone());
                continue;
            }
            let key = (word.when, commands.text(&word.text));
            let choices = known.choices.entry(key);
            let choices = choices.or_insert_with(|| commands.choices(all.conditions, word));
            match choices {
                Some(choices) => words.extend(choices.iter().cloned()),
                None => all.report("a word of a command with too many different values"),
            }
        }
        command.words = words;
    }
    let command = &command;
    if name == "cd" {
        return change_folder(all, command, around);
    }
    for (when, folder) in around.clone() {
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
            sub_make(all, &given, commands, command, when, &folder, done);
            continue;
        }
        if start_script(all, command, when, &folder, done) {
            continue;
        }
        if name == "configure" {
            let source = all.path_from(&folder, &first);
            let source =
                source.map(|path| path.rsplit_once('/').map_or("", |(at, _)| at).to_owned());
            done.configured
                .extend(source.map(|source| (folder.clone(), source)));
        }
        done.links.extend(all.link_of(command, when, &folder));
        done.compiled
            .extend(compile(all, command, when, &folder, known));
        products::read(all, command, target, when, &folder, &mut done.steps);
    }
}

pub(crate) fn change_folder(all: &mut Evaluator, command: &Command, around: &mut Folders) {
    let mut folders = Vec::new();
    for (when, folder) in std::mem::take(around) {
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
    *around = folders;
}

/// `./build.sh release`, or `sh build.sh`. `false` when it is something else.
fn start_script(
    all: &mut Evaluator,
    command: &Command,
    when: When,
    folder: &str,
    done: &mut Done,
) -> bool {
    let Some(first) = command.words.first() else {
        return false;
    };
    if command.words.iter().any(|word| word.when != When::ALWAYS) {
        return start_scripts(all, command, when, folder, done);
    }
    let is_shell = matches!(
        &*first.text,
        "sh" | "bash" | "dash" | "/bin/sh" | "/bin/bash" | "exec"
    );
    let mut words = command.words.iter().skip(usize::from(is_shell));
    let is_option = |word: &&Word| is_shell && word.text.starts_with('-');
    let Some(script) = words.find(|word| !is_option(word)) else {
        return false;
    };
    let path = all.path_from(folder, &script.text);
    let path = path.filter(|path| is_script(path) && all.files.has(path));
    let Some(path) = path else {
        return false;
    };
    let given = (1..).zip(words).map(|(number, word)| Given {
        name: number.to_string().into(),
        when: word.when,
        value: Text::literal(word.text.clone()),
    });
    done.makes.push(SubMake {
        when,
        folder: folder.to_owned(),
        file: Some(path),
        targets: Vec::new(),
        variables: given.collect(),
        environment: Vec::new(),
    });
    true
}

/// The arguments that are looked at.
const MOST_ARGUMENTS: usize = 9;

/// What each word of a command can be, by its position: `$(LINK) $(A) b`, where `LINK` and `A` depend on options.
fn positions(all: &mut Evaluator, words: &[Word]) -> Vec<Vec<Word>> {
    let mut found: Vec<Vec<Word>> = Vec::new();
    // When there are 0, 1, 2... words before the next one.
    let mut counts = vec![When::ALWAYS];
    for word in words {
        for at in (0..counts.len().min(MOST_ARGUMENTS + 1)).rev() {
            let here = all.conditions.and(counts[at], word.when);
            if here == When::NEVER {
                continue;
            }
            if found.len() <= at {
                found.resize(at + 1, Vec::new());
            }
            found[at].push(Word::new(here, word.text.clone()));
            counts[at] = all.conditions.without(counts[at], here);
            if counts.len() <= at + 1 {
                counts.push(When::NEVER);
            }
            counts[at + 1] = all.conditions.or(counts[at + 1], here);
        }
    }
    found
}

/// The same as [`start_script`] when some words are not always there: `$(LINK) $(FOLDER) chip`, where `LINK` is one of two scripts.
fn start_scripts(
    all: &mut Evaluator,
    command: &Command,
    when: When,
    folder: &str,
    done: &mut Done,
) -> bool {
    let script_of = |all: &Evaluator, word: &Word| {
        let path = all.path_from(folder, &word.text);
        path.filter(|path| is_script(path) && all.files.has(path))
    };
    if !command
        .words
        .iter()
        .any(|word| script_of(all, word).is_some())
    {
        return false;
    }
    let positions = positions(all, &command.words);
    let Some((firsts, arguments)) = positions.split_first() else {
        return false;
    };
    let mut is_found = false;
    for first in firsts {
        let when = all.conditions.and(when, first.when);
        let Some(path) = script_of(all, first).filter(|_| when != When::NEVER) else {
            continue;
        };
        is_found = true;
        let mut variables = Vec::new();
        for (number, words) in (1..).zip(arguments) {
            let mut value = Text::default();
            let mut there = When::NEVER;
            for word in words {
                let here = all.conditions.and(word.when, when);
                value.push(here, word.text.clone());
                there = all.conditions.or(there, here);
            }
            if there != When::NEVER {
                variables.push(Given {
                    name: number.to_string().into(),
                    when: there,
                    value,
                });
            }
        }
        done.makes.push(SubMake {
            when,
            folder: folder.to_owned(),
            file: Some(path),
            targets: Vec::new(),
            variables,
            environment: Vec::new(),
        });
    }
    is_found
}

/// `A=b`
fn given_in(all: &mut Evaluator, commands: &Commands, word: &Word) -> Option<Given> {
    let (name, value) = word.text.split_once('=')?;
    let mut value = commands.text(value).when(all.conditions, word.when);
    value.pieces.retain(|piece| piece.when != When::NEVER);
    Some(Given {
        name: name.trim_end_matches([':', '+']).into(),
        when: word.when,
        value,
    })
}

/// How many words before the command give it a variable: `A=b C=d make`.
fn given_before(words: &[Word]) -> usize {
    let is_given = |word: &&Word| {
        word.text.split_once('=').is_some_and(|(name, _)| {
            let is_start = |one: char| one.is_ascii_alphabetic() || one == '_';
            name.starts_with(is_start)
                && name
                    .chars()
                    .all(|one| one.is_ascii_alphanumeric() || one == '_')
        })
    };
    words.iter().take_while(is_given).count()
}

fn sub_make(
    all: &mut Evaluator,
    given: &[Word],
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
        environment: given
            .iter()
            .filter_map(|word| given_in(all, commands, word))
            .collect(),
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
        } else if let Some(given) = given_in(all, commands, word) {
            found.variables.push(given);
        } else {
            found
                .targets
                .push(Word::new(word.when, simple_path(&word.text)));
        }
    }
    // `make -C chip`, when `chip` is a link that the build creates.
    let linked = all.follow_folder("", &found.folder);
    if found.file.is_none() && !linked.is_empty() {
        for word in linked.iter() {
            let when = all.conditions.and(found.when, word.when);
            if when != When::NEVER {
                done.makes.push(SubMake {
                    when,
                    folder: word.text.to_string(),
                    ..found.clone()
                });
            }
        }
        return;
    }
    // A script can start Make in a folder that it chooses: `make -C $dir`.
    if found.folder.contains('$') {
        return all.report("a Make in a folder that a script chooses");
    }
    done.makes.push(found);
}

/// The options that are followed by a value.
pub(crate) const WITH_VALUE: [&str; 14] = [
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

/// The options that are already read. The commands of a Makefile often have the same ones, by hundreds,
/// for different files.
#[derive(Default)]
pub(crate) struct Known {
    /// By the folder where the command runs, and its words. Without the files.
    compiles: HashMap<(Rc<str>, Vec<Word>), Compile>,
    /// The different texts of the words with quotes, as [`Commands::choices`] gives them.
    choices: HashMap<(When, Text), Option<Vec<Word>>>,
}

fn compile(
    all: &mut Evaluator,
    command: &Command,
    when: When,
    folder: &str,
    known: &mut Known,
) -> Option<Compile> {
    let has = |option: &str| command.words.iter().any(|word| &*word.text == option);
    let is_compiler = is_compiler(all.conditions, command);
    let has_object = has("-c");
    let is_only_read = !has_object && (has("-E") || has("-M") || has("-MM"));
    if is_only_read || !(is_compiler || has_object && !is_other_program(command)) {
        return None;
    }
    let words = &command.words[1..];
    let mut found = match without_files(words) {
        Some((same, files)) => {
            let mut sources = Compile::new(all.place.clone());
            for file in files {
                add_sources(all, &mut sources, &file.text, file.when, folder);
            }
            if sources.files.is_empty() {
                return None;
            }
            let key = (Rc::from(folder), same);
            let options = match known.compiles.get(&key) {
                Some(options) => options.clone(),
                None => {
                    let mut options = options(all, &key.1, folder);
                    options.merge(all.conditions, |folder| all.files.rivals(folder));
                    known.compiles.entry(key).or_insert(options).clone()
                }
            };
            Compile {
                place: sources.place,
                files: sources.files,
                ..options
            }
        }
        None => {
            let mut found = options(all, words, folder);
            found.merge(all.conditions, |folder| all.files.rivals(folder));
            found
        }
    };
    found.when = when;
    (!found.files.is_empty()).then_some(found)
}

/// The words of a command without what is only there for one file, and its files. The words that say
/// nothing are empty. `None` when a file can be the value of an option.
fn without_files(words: &[Word]) -> Option<(Vec<Word>, Vec<&Word>)> {
    let nothing: Rc<str> = "".into();
    let mut same = Vec::with_capacity(words.len());
    let mut files = Vec::new();
    // The option just before, when it is followed by a value.
    let mut before: Option<&str> = None;
    for word in words {
        let text = &*word.text;
        let is_option = text.starts_with('-');
        let option = WITH_VALUE.iter().find(|option| **option == text);
        let is_file = !is_option && is_source(text) && only_unknown(text).is_none();
        if is_file {
            if before.is_some() {
                return None;
            }
            files.push(word);
        }
        // `a.o` in `-o a.o`
        let is_read =
            before.is_some_and(is_useful) || is_option || text.starts_with(is_unknown) && !is_file;
        same.push(match is_read {
            true => word.clone(),
            false => Word::new(word.when, nothing.clone()),
        });
        before = option.copied();
    }
    Some((same, files))
}

/// Whether the value of an option of `WITH_VALUE` is read.
fn is_useful(option: &str) -> bool {
    !matches!(option, "-o" | "-MF" | "-MT" | "-MQ" | "-x" | "-arch")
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
                add_folder(all, &mut found, option, &word.text, here, folder);
                left = all.conditions.without(left, here);
            }
        }
        if left == When::NEVER {
            continue;
        }
        let text = &*word.text;
        if !text.starts_with('-') {
            if let Some(unknown) = only_unknown(text) {
                found.unknown.push(Word::new(left, text));
                // Its value is in a file that isn't read: it can have folders of the headers.
                let is_missing = matches!(
                    all.conditions.get(unknown),
                    Unknown::Option(name) if all.too_big.names.contains(name)
                );
                if is_missing {
                    let reason = all.conditions.unknown(Unknown::Text(NOT_KNOWN.into()));
                    let reason = text_of(all.conditions, reason);
                    found.unknown.push(Word::new(left, reason));
                }
            } else if is_source(text) {
                add_sources(all, &mut found, text, left, folder);
            } else if let Some(glued) = glued_folder(all, text, folder) {
                add_folder(all, &mut found, "-I", &glued, left, folder);
            }
        } else if let Some(option) = WITH_VALUE.iter().find(|option| **option == text) {
            open.push((option, left));
        } else if let Some(option) = WITH_VALUE[..4]
            .iter()
            .chain(&["-iquote"])
            .find(|option| text.starts_with(**option))
        {
            let value = &text[option.len()..];
            add_folder(all, &mut found, option, value, left, folder);
        }
    }
    found
}

/// The build for Windows can write the same path as `src\a`.
fn with_slashes(path: &str) -> Cow<'_, str> {
    match path.contains('\\') {
        true => path.replace('\\', "/").into(),
        false => path.into(),
    }
}

/// `$(INCDIR_PREFIX)$(TOPDIR)/include`, where a program of the project prints the first part: something stuck before a folder of the
/// project, in the command of a compiler, is the option that gives this folder.
fn glued_folder(all: &mut Evaluator, text: &str, folder: &str) -> Option<String> {
    let text = &*with_slashes(text);
    let starts = text.char_indices().skip(1);
    for (at, _) in starts.take_while(|(at, _)| text[..*at].chars().all(is_unknown)) {
        let rest = &text[at..];
        if !rest.starts_with(is_unknown) {
            return None;
        }
        // It starts from the folder of the project, not from anywhere.
        let Some(path) = all.made_path(folder, rest) else {
            continue;
        };
        if all.files.has_folder(&path) || !all.follow_folder(folder, rest).is_empty() {
            return Some(rest.to_owned());
        }
    }
    None
}

/// The same as [`add_option`], for a folder that can be a link that the build creates.
fn add_folder(
    all: &mut Evaluator,
    found: &mut Compile,
    option: &str,
    value: &str,
    when: When,
    folder: &str,
) {
    let slashes = with_slashes(value);
    let value = match folder_kind(option) {
        Some(_) => &*slashes,
        None => value,
    };
    let mut left = when;
    if folder_kind(option).is_some() {
        for word in all.follow_folder(folder, value) {
            let when = all.conditions.and(left, word.when);
            if when != When::NEVER {
                left = all.conditions.without(left, when);
                let path = || Some(word.text.to_string());
                add_option(all.conditions, found, option, value, when, path);
            }
        }
        if left != when {
            return;
        }
    }
    let path = || all.path_from(folder, value);
    add_option(all.conditions, found, option, value, left, path);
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
    ///
    /// The compiler ignores a folder that it already has. In the builds that don't have the first one, the second one
    /// comes after those between them. This only matters when one of these is a rival: it has a header with the same
    /// path. `rivals` gives those of a folder.
    pub fn merge(&mut self, conditions: &mut Conditions, rivals: impl Fn(&str) -> Rivals) {
        let mut folders: Vec<FolderOption> = Vec::with_capacity(self.folders.len());
        // Where each folder of the project is, and each one that is only a text.
        let mut places: HashMap<(FolderKind, bool, Rc<str>), Vec<usize>> = HashMap::default();
        let mut inside: HashMap<Rc<str>, Vec<usize>> = HashMap::default();
        for mut one in std::mem::take(&mut self.folders) {
            let name = one.path.as_ref().unwrap_or(&one.text).clone();
            let known = places.entry((one.kind, one.path.is_some(), name.clone()));
            let known = known.or_default();
            if let Some(&last) = known.last() {
                for &at in &*known {
                    one.when = conditions.without(one.when, folders[at].when);
                }
                let is_known = one.when == When::NEVER;
                let mut is_after = || {
                    let rivals = one.path.as_deref().map(&rivals);
                    let mut others = rivals.iter().flat_map(|rivals| rivals.iter());
                    others.any(|rival| {
                        let mut others = inside.get(&**rival).into_iter().flatten();
                        others.any(|&other| {
                            other > last
                                && !conditions.are_never_both(folders[other].when, one.when)
                        })
                    })
                };
                if is_known || !is_after() {
                    let known = &mut folders[last];
                    known.when = conditions.or(known.when, one.when);
                    continue;
                }
            }
            known.push(folders.len());
            if one.path.is_some() {
                inside.entry(name).or_default().push(folders.len());
            }
            folders.push(one);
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

/// Adds a folder, a macro or a header. `path` gives the one of a file or a folder, from the folder of the project.
pub(crate) fn add_option(
    conditions: &Conditions,
    found: &mut Compile,
    option: &str,
    value: &str,
    when: When,
    path: impl FnOnce() -> Option<String>,
) {
    let kind = match option {
        _ if let Some(kind) = folder_kind(option) => kind,
        "-D" | "-U" => {
            let (name, text) = value.split_once('=').unwrap_or((value, "1"));
            let name = describe(conditions, name).into();
            let text = describe(conditions, text).into();
            return found.macros.push(MacroOption {
                when,
                name,
                value: (option == "-D").then_some(text),
            });
        }
        "-include" | "-imacros" => {
            let shown = path().unwrap_or_else(|| describe(conditions, value));
            return found.included.push(Word::new(when, shown));
        }
        _ => return,
    };
    found.folders.push(FolderOption {
        when,
        kind,
        text: describe(conditions, value).into(),
        path: path().map(Into::into),
    });
}

/// The options that give a folder of the headers.
pub(crate) fn folder_kind(option: &str) -> Option<FolderKind> {
    Some(match option {
        "-I" => FolderKind::Usual,
        "-isystem" => FolderKind::System,
        "-iquote" => FolderKind::Quoted,
        "-idirafter" => FolderKind::Last,
        _ => return None,
    })
}

fn add_sources(all: &mut Evaluator, found: &mut Compile, text: &str, when: When, folder: &str) {
    let Some(path) = all.path_from(folder, &with_slashes(text)) else {
        return all.report_path(
            "a compiled file whose path is not known",
            text,
            When::ALWAYS,
        );
    };
    let linked = all.follow_from("", &path);
    for word in linked.iter() {
        let when = all.conditions.and(when, word.when);
        if when != When::NEVER {
            found.files.push(Word::new(when, word.text.clone()));
        }
    }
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
fn is_compiler(conditions: &Conditions, command: &Command) -> bool {
    const MOST: usize = 5;
    let is_assembly = |word: &Word| word.text.ends_with(".s") || word.text.ends_with(".S");
    let has_assembly = command.words.iter().any(is_assembly);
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
        let is_assembler = (name == "as" || name.ends_with("-as")) && has_assembly;
        let is_known = ends.iter().any(|end| name.ends_with(end))
            || matches!(name, "c" | "xlc")
            || is_assembler;
        is_known || is_option_compiler(conditions, command, text)
    })
}

/// `$(CC)`, or what `./configure` or a command gives for it. The name of the variable says what it is: `@PERL@ check.pl $(SOURCES)` only
/// reads the files. Any other name is the one of a compiler when it writes an object.
fn is_option_compiler(conditions: &Conditions, command: &Command, text: &str) -> bool {
    let is_program = has_unknown(text)
        && text
            .chars()
            .all(|one| is_unknown(one) || !one.is_alphanumeric());
    is_program && (is_compiler_name(&describe(conditions, text)) || writes_object(command))
}

/// Whether one of the names of a text is the one of a compiler: `CC`, `HOSTCC`, `CC_FOR_BUILD`, `CXX`, `COMPILE.c`, or `AS`.
fn is_compiler_name(text: &str) -> bool {
    let mut parts = text.split(|one: char| !one.is_ascii_alphanumeric());
    parts.any(|part| {
        let part = part.to_ascii_uppercase();
        let ends = ["CC", "CXX", "CLANG", "CPP", "CCLD", "OBJC"];
        // Not all that ends with them: `ALIAS`.
        let assemblers = ["AS", "GAS", "CCAS", "HOSTAS"];
        ends.iter().any(|end| part.ends_with(end))
            || part.contains("COMPILE")
            || assemblers.contains(&&*part)
    })
}

/// `-o a.o`
fn writes_object(command: &Command) -> bool {
    let is_object = |text: &str| [".o", ".obj", ".lo"].iter().any(|end| text.ends_with(end));
    let mut after = command.words.windows(2);
    after.any(|pair| &*pair[0].text == "-o" && is_object(&pair[1].text))
        || command
            .words
            .iter()
            .any(|word| word.text.starts_with("-o") && is_object(&word.text))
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
