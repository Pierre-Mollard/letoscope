//! What the commands make: programs, libraries and object files. Each command gives a step, and the
//! steps are joined by the paths of the files.

use std::collections::BTreeSet;
use std::rc::Rc;

use super::commands::{is_other_program, is_source};
use super::evaluator::Evaluator;
use super::shell::Command;
use crate::conditions::{Conditions, Unknown, When};
use crate::files::Files;
use crate::hash::{HashMap, HashSet};
use crate::text::{Word, are_same, has_unknown, is_unknown, only_unknown, unknown_of};
use crate::{Place, ProductKind};

/// `cp` with more names than this, which depend on the configuration, is not read.
const MAX_NAMES: usize = 12;

/// The object files that are linked together into another one, or renamed, in a row.
const MAX_DEPTH: usize = 20;

/// A command that makes some files from others.
#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub place: Place,
    pub when: When,
    pub kind: StepKind,
    /// From the folder of the project, as the paths of the inputs.
    pub outputs: Vec<Word>,
    pub inputs: Vec<Input>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepKind {
    Object,
    Product(ProductKind),
    /// `objcopy -O binary`: what is written in the memory, from a program.
    Image,
    Copy,
    /// The first file isn't there any more.
    Rename,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Input {
    pub when: When,
    pub path: Rc<str>,
    /// `-lpthread`, with the folders where it can be: `path` is only the name.
    pub library: Option<Rc<[(When, String)]>>,
}

/// A program or a library.
#[derive(Debug)]
pub(crate) struct Product {
    pub path: Rc<str>,
    pub kind: ProductKind,
    pub place: Place,
    pub when: When,
    pub files: Vec<Word>,
    /// Those of the project have a path, the others only a name.
    pub libraries: Vec<(Word, bool)>,
    /// What it needs and that nothing makes, or that is made from a file which isn't in the project.
    pub missing: Vec<Word>,
}

/// A compiler can come after another program: `ccache gcc`.
const MAX_BEFORE: usize = 3;

/// The options that are followed by a value, and that say nothing here.
const WITH_VALUE: [&str; 24] = [
    "-I",
    "-D",
    "-U",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "-imacros",
    "-MF",
    "-MT",
    "-MQ",
    "-x",
    "-arch",
    "-T",
    "-u",
    "-z",
    "-e",
    "-h",
    "-Xlinker",
    "-rpath",
    "-soname",
    "-framework",
    "-install_name",
    "-undefined",
];

/// Adds what a command makes. `folder` is where it runs, and `target` is the one of the rule.
pub(crate) fn read(
    all: &mut Evaluator,
    command: &Command,
    target: &Rc<str>,
    when: When,
    folder: &str,
    steps: &mut Vec<Step>,
) {
    // The program can depend on the configuration: `cp -pf` or `install`.
    let mut left = When::ALWAYS;
    for (at, first) in command.words.iter().enumerate() {
        let here = all.conditions.and(left, first.when);
        if here == When::NEVER {
            continue;
        }
        left = all.conditions.without(left, first.when);
        let when = all.conditions.and(when, here);
        if at == 0 && here == When::ALWAYS {
            one(all, command, target, when, folder, steps);
        } else if when != When::NEVER {
            let mut words = command.words[at..].to_vec();
            words.retain(|word| !all.conditions.are_never_both(word.when, here));
            let command = Command {
                when: command.when,
                words,
                depth: command.depth,
            };
            one(all, &command, target, when, folder, steps);
        }
        if left == When::NEVER {
            break;
        }
    }
}

fn one(
    all: &mut Evaluator,
    command: &Command,
    target: &Rc<str>,
    when: When,
    folder: &str,
    steps: &mut Vec<Step>,
) {
    let has = |option: &str| command.words.iter().any(|word| &*word.text == option);
    if command.words[0].text.starts_with('-') {
        return;
    }
    let program = program_name(all.conditions, &command.words[0]).unwrap_or_default();
    // `ccache gcc`
    let mut names = command.words.iter().take(MAX_BEFORE);
    let links = names.any(|word| {
        let name = program_name(all.conditions, word);
        name.map_or(has("-o"), |name| is_linker(&name))
    });
    if program.ends_with("objcopy") {
        objcopy(all, command, when, folder, steps);
    } else if is_archiver(&program) {
        archive(all, command, target, when, folder, steps);
    } else if is_copy(&program) {
        copy(all, command, when, folder, &program, steps);
    } else if (links || (has("-c") || has("-o")) && !is_other_program(command))
        && !(has("-E") || has("-M") || has("-MM") || has("-S"))
    {
        link(all, command, target, when, folder, steps);
    }
}

/// `gcc` for `/usr/bin/gcc-12` and for `$(CROSS)gcc`, and `ar` for `$(AR)` and `$(AR)-12`. `None` for
/// `$(shell ...)`.
fn program_name(conditions: &Conditions, word: &Word) -> Option<String> {
    let last = word.text.rsplit('/').next().unwrap_or_default();
    let mut names = Vec::new();
    let mut rest = last;
    while let Some(letter) = rest.chars().next_back() {
        let start = rest.rfind(is_unknown);
        if let Some(unknown) = unknown_of(letter) {
            if let Unknown::Option(name) | Unknown::Configure(name) = conditions.get(unknown) {
                names.push(name.to_ascii_lowercase());
            }
            rest = &rest[..rest.len() - letter.len_utf8()];
            continue;
        }
        let end = start.map_or(0, |at| {
            at + rest[at..].chars().next().map_or(0, char::len_utf8)
        });
        let is_version = |one: char| one.is_ascii_digit() || matches!(one, '.' | '-');
        let name = rest[end..].trim_end_matches(is_version);
        if !name.is_empty() {
            names.push(name.to_owned());
        }
        rest = &rest[..end];
    }
    // The end says the most, unless it is only a version: `$(CC)$(SUFFIX)`.
    let known = names.iter().position(|name| is_tool(name));
    let at = known.unwrap_or_default();
    (at < names.len()).then(|| names.swap_remove(at))
}

fn is_tool(name: &str) -> bool {
    is_linker(name) || is_archiver(name) || is_copy(name) || name.ends_with("objcopy")
}

fn is_copy(name: &str) -> bool {
    matches!(name, "cp" | "ln" | "install" | "mv")
}

/// `gcc`, `arm-none-eabi-ld`, `clang++`, or the name of a variable such as `HOSTCC`.
fn is_linker(name: &str) -> bool {
    let last = name.rsplit(['-', '_', '.']).next().unwrap_or(name);
    let ends = ["cc", "clang", "++", "cxx"];
    ends.iter().any(|end| last.ends_with(end))
        || matches!(
            last,
            "ld" | "lld" | "gold" | "bfd" | "link" | "icx" | "hostld"
        )
}

/// `ar`, `gcc-ar`, `HOSTAR`: not `tar`.
fn is_archiver(name: &str) -> bool {
    let before = name.strip_suffix("ar");
    before.is_some_and(|before| {
        before.is_empty()
            || before.ends_with(['-', '_'])
            || matches!(before, "host" | "build" | "target" | "cross" | "x")
    })
}

fn is_object(path: &str) -> bool {
    let ends = [".o", ".lo", ".obj", ".os", ".xo", ".po"];
    ends.iter().any(|end| path.ends_with(end))
}

/// Whether a name ends with `.@SOREV@`, or another extension of a shared library that is not known.
fn is_other_shared(conditions: &Conditions, name: &str) -> bool {
    let end = name.rsplit_once('.').map(|(_, end)| end);
    let unknown = end.and_then(|end| end.chars().next()).and_then(unknown_of);
    unknown.is_some_and(|unknown| match conditions.get(unknown) {
        Unknown::Option(name) | Unknown::Configure(name) => {
            let name = name.to_ascii_lowercase();
            ["so", "dll", "shlib"]
                .iter()
                .any(|start| name.starts_with(start))
        }
        _ => false,
    })
}

/// Whether the end of the name is not known, as in `a.@o@`: what makes the file says what it is.
fn has_other_end(path: &str) -> bool {
    let end = path.rsplit_once('.').map(|(_, end)| end);
    end.is_some_and(|end| only_unknown(end).is_some())
}

fn is_library(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ends = [".a", ".so", ".dylib", ".dll", ".lib", ".la"];
    ends.iter().any(|end| name.ends_with(end)) || name.contains(".so.")
}

/// `cc -c a.c`, `cc -o program a.o -lm`, `ld -shared -o a.so a.o`
fn link(
    all: &mut Evaluator,
    command: &Command,
    target: &str,
    when: When,
    folder: &str,
    steps: &mut Vec<Step>,
) {
    let mut outputs = Vec::new();
    let mut inputs: Vec<Input> = Vec::new();
    let mut folders: Vec<(When, String)> = Vec::new();
    let mut names: Vec<Word> = Vec::new();
    let (mut only_object, mut shared) = (When::NEVER, When::NEVER);
    // Where `-o` is not followed by a name: `find . -name a -o -name b`.
    let mut not_made = When::NEVER;
    // The options whose value is the next word.
    let mut open: Vec<(&str, When)> = Vec::new();
    for word in command.words.iter().skip(1) {
        let mut left = word.when;
        for (option, there) in std::mem::take(&mut open) {
            let here = all.conditions.and(left, there);
            if here == When::NEVER {
                // This word is for another configuration.
                open.push((option, there));
                continue;
            }
            left = all.conditions.without(left, here);
            let rest = all.conditions.without(there, here);
            if rest != When::NEVER {
                open.push((option, rest));
            }
            match option {
                "-o" if word.text.starts_with('-') => {
                    not_made = all.conditions.or(not_made, here);
                }
                "-o" => outputs.push(Word::new(here, word.text.clone())),
                "-L" => folders.extend(path(all, folder, &word.text).map(|path| (here, path))),
                "-l" => names.push(Word::new(here, word.text.clone())),
                _ => {}
            }
        }
        if left == When::NEVER {
            continue;
        }
        let text = &*word.text;
        match text {
            "-o" | "-L" | "-l" => open.push((
                match text {
                    "-o" => "-o",
                    "-L" => "-L",
                    _ => "-l",
                },
                left,
            )),
            "-c" | "-r" | "-Wl,-r" => only_object = all.conditions.or(only_object, left),
            "-shared" | "-dynamiclib" | "-bundle" | "-G" => {
                shared = all.conditions.or(shared, left);
            }
            _ if WITH_VALUE.contains(&text) => open.push(("", left)),
            _ if text.starts_with("-o") && text.len() > 2 && !text.starts_with("-os") => {
                outputs.push(Word::new(left, &text[2..]));
            }
            _ if text.starts_with("-L") => {
                folders.extend(path(all, folder, &text[2..]).map(|path| (left, path)));
            }
            _ if text.starts_with("-l") => names.push(Word::new(left, &text[2..])),
            _ if text.starts_with('-') => {}
            _ if is_source(text) || is_object(text) || is_library(text) || has_other_end(text) => {
                let Some(found) = path(all, folder, text) else {
                    continue;
                };
                // The shell replaces `*.o`: only the files of the project are known.
                let found = if found.contains(['*', '?', '[']) {
                    let found = all.files.matching(&found).into_iter();
                    found.map(Rc::from).collect::<Vec<Rc<str>>>()
                } else {
                    vec![found.into()]
                };
                inputs.extend(found.into_iter().map(|path| Input {
                    when: left,
                    path,
                    library: None,
                }));
            }
            _ => {}
        }
    }
    let folders: Rc<[(When, String)]> = folders.into();
    let when = all.conditions.without(when, not_made);
    if inputs.is_empty() || when == When::NEVER {
        return;
    }
    let with_objects = all.conditions.and(when, only_object);
    // `$(CTARGET)` can be `-o $@`.
    let has_unknown_options = command
        .words
        .iter()
        .any(|word| only_unknown(&word.text).is_some());
    let is_target = is_object(target) || has_other_end(target);
    if outputs.is_empty() && has_unknown_options && is_target && with_objects != When::NEVER {
        outputs.push(Word::new(When::ALWAYS, target));
    }
    if with_objects != When::NEVER {
        objects(all, &outputs, &inputs, with_objects, folder, steps);
    }
    let when = all.conditions.without(when, only_object);
    if when == When::NEVER {
        return;
    }
    inputs.extend(names.into_iter().map(|word| Input {
        when: word.when,
        path: word.text,
        library: Some(folders.clone()),
    }));
    if outputs.is_empty() {
        // `ldd liba.so` makes nothing.
        let is_part = |input: &Input| is_source(&input.path) || is_object(&input.path);
        if !has_unknown_options && !inputs.iter().any(is_part) {
            return;
        }
        let usual = if has_unknown_options { target } else { "a.out" };
        outputs.push(Word::new(When::ALWAYS, usual));
    }
    let outputs = located(all, outputs, folder);
    for output in outputs {
        let name = output.text.rsplit('/').next().unwrap_or_default();
        let mut shared = shared;
        if is_library(name) || is_other_shared(all.conditions, name) {
            shared = When::ALWAYS;
        }
        let usual = match is_object(&output.text) {
            true => StepKind::Object,
            false => StepKind::Product(ProductKind::Program),
        };
        let kinds = [
            (
                StepKind::Product(ProductKind::SharedLibrary),
                all.conditions.and(when, shared),
            ),
            (usual, all.conditions.without(when, shared)),
        ];
        for (kind, when) in kinds {
            if when != When::NEVER {
                steps.push(Step {
                    place: all.place.clone(),
                    when,
                    kind,
                    outputs: vec![output.clone()],
                    inputs: inputs.clone(),
                });
            }
        }
    }
}

/// `cc -c a.c b.c` makes `a.o` and `b.o` in the folder where it runs.
fn objects(
    all: &mut Evaluator,
    outputs: &[Word],
    inputs: &[Input],
    when: When,
    folder: &str,
    steps: &mut Vec<Step>,
) {
    let mut left = When::ALWAYS;
    if !outputs.is_empty() {
        for output in outputs {
            left = all.conditions.without(left, output.when);
        }
        steps.push(Step {
            place: all.place.clone(),
            when,
            kind: StepKind::Object,
            outputs: located(all, outputs.to_vec(), folder),
            inputs: inputs.to_vec(),
        });
    }
    let when = all.conditions.and(when, left);
    if when == When::NEVER {
        return;
    }
    for input in inputs.iter().filter(|input| is_source(&input.path)) {
        let name = input.path.rsplit('/').next().unwrap_or_default();
        let name = name.rsplit_once('.').map_or(name, |(name, _)| name);
        steps.push(Step {
            place: all.place.clone(),
            when,
            kind: StepKind::Object,
            outputs: located(
                all,
                vec![Word::new(input.when, format!("{name}.o"))],
                folder,
            ),
            inputs: vec![input.clone()],
        });
    }
}

/// `ar rcs liba.a a.o b.o`
fn archive(
    all: &mut Evaluator,
    command: &Command,
    target: &str,
    when: When,
    folder: &str,
    steps: &mut Vec<Step>,
) {
    let mut outputs = Vec::new();
    let mut inputs = Vec::new();
    let mut left = When::ALWAYS;
    for word in command.words.iter().skip(1) {
        let is_output = all.conditions.and(left, word.when);
        if is_library(&word.text) && is_output != When::NEVER {
            outputs.push(Word::new(is_output, word.text.clone()));
            left = all.conditions.without(left, is_output);
        } else if is_object(&word.text) || has_other_end(&word.text) {
            inputs.extend(path(all, folder, &word.text).map(|path| Input {
                when: word.when,
                path: path.into(),
                library: None,
            }));
        }
    }
    if outputs.is_empty() && (is_library(target) || has_other_end(target)) {
        outputs.push(Word::new(When::ALWAYS, target));
    }
    let outputs = located(all, outputs, folder);
    if !inputs.is_empty() && !outputs.is_empty() {
        steps.push(Step {
            place: all.place.clone(),
            when,
            kind: StepKind::Product(ProductKind::StaticLibrary),
            outputs,
            inputs,
        });
    }
}

/// The options of `objcopy` that are followed by a value. The long ones can also have a `=`.
const OBJCOPY_VALUES: [&str; 60] = [
    "-I",
    "-O",
    "-F",
    "-B",
    "-j",
    "-R",
    "-N",
    "-K",
    "-G",
    "-L",
    "-W",
    "-b",
    "--input-target",
    "--output-target",
    "--target",
    "--binary-architecture",
    "--only-section",
    "--remove-section",
    "--remove-relocations",
    "--strip-symbol",
    "--strip-symbols",
    "--strip-unneeded-symbol",
    "--strip-unneeded-symbols",
    "--keep-symbol",
    "--keep-symbols",
    "--localize-symbol",
    "--localize-symbols",
    "--globalize-symbol",
    "--globalize-symbols",
    "--keep-global-symbol",
    "--keep-global-symbols",
    "--weaken-symbol",
    "--weaken-symbols",
    "--byte",
    "--interleave-width",
    "--gap-fill",
    "--pad-to",
    "--set-start",
    "--change-start",
    "--adjust-start",
    "--change-addresses",
    "--adjust-vma",
    "--change-section-address",
    "--adjust-section-vma",
    "--change-section-lma",
    "--change-section-vma",
    "--rename-section",
    "--set-section-flags",
    "--set-section-alignment",
    "--add-section",
    "--dump-section",
    "--update-section",
    "--add-symbol",
    "--add-gnu-debuglink",
    "--redefine-sym",
    "--redefine-syms",
    "--srec-len",
    "--prefix-symbols",
    "--prefix-sections",
    "--prefix-alloc-sections",
];

/// The words of a command after the name of the program: each option of `with_value` with its value,
/// and the others alone. An option and its value can depend on the configuration.
fn arguments<'w>(
    all: &mut Evaluator,
    command: &'w Command,
    with_value: &[&str],
) -> Vec<(Option<&'w str>, Word)> {
    let mut found = Vec::new();
    let mut open: Vec<(&str, When)> = Vec::new();
    for word in command.words.iter().skip(1) {
        let mut left = word.when;
        for (option, there) in std::mem::take(&mut open) {
            let here = all.conditions.and(left, there);
            if here != When::NEVER {
                found.push((Some(option), Word::new(here, word.text.clone())));
                left = all.conditions.without(left, here);
            }
            let rest = all.conditions.without(there, here);
            if rest != When::NEVER {
                open.push((option, rest));
            }
        }
        if left == When::NEVER {
        } else if with_value.contains(&&*word.text) {
            open.push((&word.text, left));
        } else {
            found.push((None, Word::new(left, word.text.clone())));
        }
    }
    found
}

/// `objcopy -O binary a.elf a.bin` makes an image, `objcopy -I binary data.bin data.o` an object
/// file, and without a format, it is only a copy.
fn objcopy(
    all: &mut Evaluator,
    command: &Command,
    when: When,
    folder: &str,
    steps: &mut Vec<Step>,
) {
    let mut names = Vec::new();
    let mut is_image = When::NEVER;
    for (option, word) in arguments(all, command, &OBJCOPY_VALUES) {
        let text = &*word.text;
        let format = match option {
            Some("-O" | "-F" | "--output-target" | "--target") => Some(text),
            Some(_) => None,
            None => ["--output-target=", "--target=", "-O", "-F"]
                .iter()
                .find_map(|start| text.strip_prefix(start)),
        };
        if format.is_some_and(|name| matches!(name, "binary" | "ihex" | "srec" | "verilog")) {
            is_image = all.conditions.or(is_image, word.when);
        } else if option.is_none() && !text.starts_with('-') {
            names.push(word);
        }
    }
    copies(all, &names, when, &mut |all, from, to, when| {
        let input = path(all, folder, &from.text)?;
        let output = path(all, folder, &to.text)?;
        let image = all.conditions.and(when, is_image);
        let others = all.conditions.without(when, is_image);
        let kinds = if is_object(&output) {
            [(StepKind::Object, when), (StepKind::Copy, When::NEVER)]
        } else {
            [(StepKind::Image, image), (StepKind::Copy, others)]
        };
        for (kind, when) in kinds {
            // `objcopy --strip-debug a a` is the same file.
            if when == When::NEVER || kind == StepKind::Copy && input == output {
                continue;
            }
            steps.push(Step {
                place: all.place.clone(),
                when,
                kind,
                outputs: vec![Word::new(When::ALWAYS, output.as_str())],
                inputs: vec![Input {
                    when: When::ALWAYS,
                    path: input.as_str().into(),
                    library: None,
                }],
            });
        }
        Some(())
    });
}

/// Gives the first file and the second one, for each configuration that has two of them.
fn copies(
    all: &mut Evaluator,
    names: &[Word],
    when: When,
    add: &mut dyn FnMut(&mut Evaluator, &Word, &Word, When) -> Option<()>,
) {
    if names.len() > MAX_NAMES {
        return;
    }
    // Only the copy of one file is read: `cp a b c folder` says nothing.
    for (at, from) in names.iter().enumerate() {
        for to in &names[at + 1..] {
            let mut when = all.conditions.and(when, from.when);
            when = all.conditions.and(when, to.when);
            for other in names {
                if !std::ptr::eq(other, from) && !std::ptr::eq(other, to) {
                    when = all.conditions.without(when, other.when);
                }
            }
            if when != When::NEVER {
                // A path that is not known gives nothing.
                add(all, from, to, when);
            }
        }
    }
}

/// `cp a b`, `ln -sf a b`, `install a b`, or `mv a b`
fn copy(
    all: &mut Evaluator,
    command: &Command,
    when: When,
    folder: &str,
    program: &str,
    steps: &mut Vec<Step>,
) {
    let with_value = ["-m", "-o", "-g", "-t", "-S"];
    let has_values = !matches!(program, "ln" | "cp" | "mv");
    let with_value = if has_values { &with_value[..] } else { &[] };
    let words = arguments(all, command, with_value).into_iter();
    let words = words.filter(|(option, word)| option.is_none() && !word.text.starts_with('-'));
    let names: Vec<_> = words.map(|(_, word)| word).collect();
    copies(all, &names, when, &mut |all, from, to, when| {
        copy_one(all, (from, to), when, folder, program, steps);
        Some(())
    });
}

fn copy_one(
    all: &mut Evaluator,
    (from, to): (&Word, &Word),
    when: When,
    folder: &str,
    program: &str,
    steps: &mut Vec<Step>,
) {
    let Some(input) = path(all, folder, &from.text) else {
        return;
    };
    // The target of a link starts from the folder of the link.
    let mut place = path(all, folder, &to.text);
    if to.text.ends_with('/')
        || place
            .as_ref()
            .is_some_and(|path| all.files.has_folder(path))
    {
        let name = from.text.rsplit('/').next().unwrap_or_default();
        place = path(
            all,
            folder,
            &format!("{}/{name}", to.text.trim_end_matches('/')),
        );
    }
    let Some(place) = place.filter(|place| *place != input) else {
        return;
    };
    let input = match (program, place.rsplit_once('/')) {
        ("ln", Some((around, _))) if !from.text.contains('/') => format!("{around}/{}", from.text),
        _ => input,
    };
    steps.push(Step {
        place: all.place.clone(),
        when,
        kind: if program == "mv" {
            StepKind::Rename
        } else {
            StepKind::Copy
        },
        outputs: vec![Word::new(When::ALWAYS, place)],
        inputs: vec![Input {
            when: When::ALWAYS,
            path: input.into(),
            library: None,
        }],
    });
}

fn path(all: &mut Evaluator, folder: &str, text: &str) -> Option<String> {
    all.made_path(folder, text)
}

/// The paths of what is made, from the folder of the project. What is made outside is left out.
fn located(all: &mut Evaluator, words: Vec<Word>, folder: &str) -> Vec<Word> {
    let mut found = Vec::new();
    for word in words {
        match path(all, folder, &word.text) {
            Some(path) => found.push(Word::new(word.when, path)),
            None if has_unknown(&word.text) && !is_object(&word.text) => {
                all.report_path(
                    "a program or a library whose path is not known",
                    &word.text,
                    word.when,
                );
            }
            None => {}
        }
    }
    found
}

/// All the steps, by what they make.
#[derive(Default)]
pub(crate) struct Steps {
    made: HashMap<Rc<str>, Vec<Made>>,
    /// Those whose name has a part that is not known, for each folder.
    unknown: HashMap<Box<str>, BTreeSet<Rc<str>>>,
    /// The files that are renamed after they are made.
    renamed: HashMap<Rc<str>, When>,
}

/// How a file is made, and when.
struct Made {
    when: When,
    kind: StepKind,
    place: Place,
    inputs: Rc<[Input]>,
}

impl Steps {
    pub fn add(
        &mut self,
        conditions: &mut Conditions,
        output: &Rc<str>,
        when: When,
        step: &Step,
        inputs: &Rc<[Input]>,
    ) {
        if step.kind == StepKind::Rename {
            for input in &step.inputs {
                let known = self.renamed.entry(input.path.clone());
                let known = known.or_insert(When::NEVER);
                *known = conditions.or(*known, when);
            }
        }
        if has_unknown(output) {
            let folder = output.rsplit_once('/').map_or("", |(folder, _)| folder);
            let same = self.unknown.entry(folder.into()).or_default();
            same.insert(output.clone());
        }
        let made = self.made.entry(output.clone()).or_default();
        let is_same = |one: &&mut Made| one.kind == step.kind && one.inputs == *inputs;
        match made.iter_mut().find(is_same) {
            Some(known) => known.when = conditions.or(known.when, when),
            None => made.push(Made {
                when,
                kind: step.kind,
                place: step.place.clone(),
                inputs: inputs.clone(),
            }),
        }
    }

    /// Whether a file is a library, or a copy of one.
    fn makes_library(&self, path: &str, depth: usize) -> bool {
        let mut made = self.made.get(path).into_iter().flatten();
        depth < MAX_DEPTH
            && made.any(|one| match one.kind {
                StepKind::Object | StepKind::Image => false,
                StepKind::Product(kind) => kind != ProductKind::Program,
                StepKind::Copy | StepKind::Rename => {
                    self.makes_library(&one.inputs[0].path, depth + 1)
                }
            })
    }

    /// `lib/libjemalloc.a` is what makes `lib/@libprefix@jemalloc.@a@`.
    fn like(&self, conditions: &mut Conditions, path: &str) -> Option<&Rc<str>> {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let mut others = self.unknown.get(folder)?.iter();
        others.find(|other| are_same(conditions, other, path) != When::NEVER)
    }

    /// The programs and the libraries, in the order of their paths.
    pub fn products(&self, conditions: &mut Conditions, files: &Files) -> Vec<Product> {
        let mut paths: Vec<_> = self.made.keys().cloned().collect();
        paths.sort();
        let mut found = Vec::new();
        for path in paths {
            // A file of the project isn't made, even when a rule can make it again.
            if files.has(&path) {
                continue;
            }
            let renamed = self.renamed.get(&path).copied().unwrap_or(When::NEVER);
            for (kind, place, when) in self.kinds(conditions, &path, When::ALWAYS, 0) {
                let when = conditions.without(when, renamed);
                if when == When::NEVER {
                    continue;
                }
                let mut product = Product {
                    path: path.clone(),
                    kind,
                    place,
                    when,
                    files: Vec::new(),
                    libraries: Vec::new(),
                    missing: Vec::new(),
                };
                let mut parts = Parts {
                    steps: self,
                    files,
                    product: &mut product,
                    open: HashSet::default(),
                    places: HashMap::default(),
                };
                parts.add(conditions, &path, when);
                product.simplify(conditions);
                found.push(product);
            }
        }
        found
    }

    /// What a path is: usually one thing, but `fw` can be an image in some configurations, and a program
    /// in the others. Nothing for an object file.
    fn kinds(
        &self,
        conditions: &mut Conditions,
        path: &Rc<str>,
        around: When,
        depth: usize,
    ) -> Vec<(ProductKind, Place, When)> {
        let mut found: Vec<(ProductKind, Place, When)> = Vec::new();
        if depth >= MAX_DEPTH {
            return found;
        }
        let mut left = around;
        // The last command replaces what the others wrote.
        for made in self.made.get(path).into_iter().flatten().rev() {
            let when = conditions.and(made.when, left);
            if when == When::NEVER {
                continue;
            }
            let kinds = match made.kind {
                StepKind::Object => {
                    left = conditions.without(left, when);
                    continue;
                }
                StepKind::Product(kind) => vec![(kind, when)],
                StepKind::Image => vec![(ProductKind::Image, when)],
                StepKind::Copy | StepKind::Rename => {
                    let input = &made.inputs[0].path;
                    let inner = self.kinds(conditions, input, when, depth + 1);
                    inner
                        .into_iter()
                        .map(|(kind, _, when)| (kind, when))
                        .collect()
                }
            };
            for (kind, when) in kinds {
                left = conditions.without(left, when);
                match found.iter_mut().find(|(other, _, _)| *other == kind) {
                    Some((_, place, known)) => {
                        *place = made.place.clone();
                        *known = conditions.or(*known, when);
                    }
                    None => found.push((kind, made.place.clone(), when)),
                }
            }
        }
        found.reverse();
        found
    }
}

/// The search of what a product contains.
struct Parts<'s, 'f> {
    steps: &'s Steps,
    files: &'s Files<'f>,
    product: &'s mut Product,
    /// The files whose content is looked for, to stop when they need each other.
    open: HashSet<Rc<str>>,
    /// Where each file is in the lists of the product: a program can have thousands of them.
    places: HashMap<Rc<str>, usize>,
}

impl Parts<'_, '_> {
    /// Adds what a file that something makes contains.
    fn add(&mut self, conditions: &mut Conditions, path: &Rc<str>, around: When) {
        if self.open.len() > MAX_DEPTH || !self.open.insert(path.clone()) {
            return;
        }
        let steps = self.steps;
        for made in steps.made.get(path).into_iter().flatten() {
            let when = conditions.and(made.when, around);
            if when == When::NEVER {
                continue;
            }
            let is_copy = matches!(
                made.kind,
                StepKind::Image | StepKind::Copy | StepKind::Rename
            );
            for input in made.inputs.iter() {
                let when = conditions.and(input.when, when);
                if when == When::NEVER {
                } else if is_copy && steps.made.contains_key(&input.path) {
                    self.add(conditions, &input.path, when);
                } else {
                    self.add_input(conditions, input, when);
                }
            }
        }
        self.open.remove(path);
    }

    fn add_input(&mut self, conditions: &mut Conditions, input: &Input, when: When) {
        if let Some(folders) = &input.library {
            return self.add_library(conditions, &input.path, folders, when);
        }
        let path = &input.path;
        // A generated file is also one that something makes.
        if is_source(path) {
            return self.add_file(conditions, path, when);
        }
        let made = self.steps.made.get_key_value(path).map(|(path, _)| path);
        let Some(path) = made.or_else(|| self.steps.like(conditions, path)) else {
            if is_library(path) {
                // It is in the project, or a command whose result isn't known makes it.
                return add_library(conditions, self.product, path, true, when);
            }
            // Such as `data.bin`, that `objcopy` puts in an object file.
            return self.add_file(conditions, path, when);
        };
        if is_library(path) || self.steps.makes_library(path, 0) {
            return add_library(conditions, self.product, path, true, when);
        }
        self.add(conditions, path, when);
    }

    fn add_file(&mut self, conditions: &mut Conditions, path: &Rc<str>, when: When) {
        let list = if self.files.has(path) {
            &mut self.product.files
        } else {
            &mut self.product.missing
        };
        match self.places.get(path) {
            Some(&at) => list[at].when = conditions.or(list[at].when, when),
            None => {
                self.places.insert(path.clone(), list.len());
                list.push(Word::new(when, path.clone()));
            }
        }
    }

    /// `-lfoo`: one of the libraries of the project, or one of the system.
    fn add_library(
        &mut self,
        conditions: &mut Conditions,
        name: &Rc<str>,
        folders: &[(When, String)],
        when: When,
    ) {
        let mut left = when;
        for (there, folder) in folders {
            for end in [".so", ".dylib", ".a"] {
                let path = match &**folder {
                    "" => format!("lib{name}{end}"),
                    _ => format!("{folder}/lib{name}{end}"),
                };
                let Some((path, made)) = self.steps.made.get_key_value(&*path) else {
                    continue;
                };
                let mut here = When::NEVER;
                for one in made {
                    here = conditions.or(here, one.when);
                }
                here = conditions.and(here, *there);
                here = conditions.and(here, left);
                if here != When::NEVER {
                    add_library(conditions, self.product, path, true, here);
                    left = conditions.without(left, here);
                }
            }
        }
        if left != When::NEVER {
            add_library(conditions, self.product, name, false, left);
        }
    }
}

fn add_library(
    conditions: &mut Conditions,
    product: &mut Product,
    name: &Rc<str>,
    is_inside: bool,
    when: When,
) {
    let mut known = product.libraries.iter_mut();
    match known.find(|(word, inside)| word.text == *name && *inside == is_inside) {
        Some((known, _)) => known.when = conditions.or(known.when, when),
        None => product
            .libraries
            .push((Word::new(when, name.clone()), is_inside)),
    }
}

impl Product {
    /// Removes from the conditions what is true each time the product is made.
    fn simplify(&mut self, conditions: &mut Conditions) {
        let lists = self.files.iter_mut().chain(&mut self.missing);
        let libraries = self.libraries.iter_mut().map(|(word, _)| word);
        for word in lists.chain(libraries) {
            word.when = conditions.simplify(word.when, self.when);
        }
        self.files.sort_by(|one, other| one.text.cmp(&other.text));
        self.missing.sort_by(|one, other| one.text.cmp(&other.text));
    }
}
