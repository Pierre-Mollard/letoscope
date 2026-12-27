//! A project written in the test.

// Each file of tests only uses a part of this.
#![allow(dead_code)]

use std::collections::BTreeSet;

use build_files::{Build, Condition, Configuration, FolderKind, Product, ProductKind};

pub type Files<'f> = &'f [(&'f str, &'f str)];

/// The options, the results of the commands, and what `./configure` decided.
#[derive(Clone, Debug, Default)]
pub struct Values(pub Vec<(&'static str, &'static str)>);

impl Values {
    fn get(&self, name: &str) -> Option<String> {
        let mut all = self.0.iter();
        let found = all.find(|(other, _)| *other == name);
        found.map(|(_, value)| value.to_string())
    }
}

impl Configuration for Values {
    fn option(&self, name: &str) -> Option<String> {
        self.get(name)
    }

    fn shell(&self, command: &str) -> String {
        self.get(command).unwrap_or_default()
    }

    fn configure(&self, name: &str) -> String {
        self.get(&format!("@{name}@")).unwrap_or_default()
    }

    fn command_line(&self) -> Vec<(String, String)> {
        let is_option = |name: &str| name.chars().all(|one| one.is_ascii_uppercase());
        let all = self.0.iter().filter(|(name, _)| is_option(name));
        all.map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }
}

/// Reads a project. The same is also read in several parts, as several threads do.
pub fn build(files: Files) -> Build {
    const PARTS: usize = 3;
    let paths = || files.iter().map(|(path, _)| *path);
    let read = |path: &str| text(files, path);
    let build = Build::read(paths(), &read);
    let parts = (0..PARTS).map(|number| Build::read_part(paths(), &read, number, PARTS));
    let joined = Build::join(parts);
    assert_eq!(joined.compiled, build.compiled);
    assert_eq!(joined.products, build.products);
    assert_eq!(joined.refused, build.refused);
    assert_eq!(joined.not_read, build.not_read);
    build
}

pub fn build_one(files: Files, values: &Values) -> Build {
    let paths = files.iter().map(|(path, _)| *path);
    Build::read_one(paths, &|path| text(files, path), values)
}

fn text(files: Files, path: &str) -> Option<String> {
    let mut files = files.iter();
    let found = files.find(|(other, _)| *other == path);
    found.map(|(_, text)| text.to_string())
}

fn with(text: String, when: &Condition) -> String {
    match when {
        Condition::Always => text,
        _ => format!("{text} when {when}"),
    }
}

/// How the files are compiled: `a.c: -Iinc, -DA=1 when B = yes`.
pub fn commands(build: &Build) -> Vec<String> {
    let commands = build.compiled.iter().map(|one| {
        let folders = one.folders.iter().map(|folder| {
            let kind = match folder.kind {
                FolderKind::Quoted => "-iquote ",
                FolderKind::Usual => "-I",
                FolderKind::System => "-isystem ",
                FolderKind::Last => "-idirafter ",
            };
            let path = folder.path.as_deref();
            let path = path.map_or(format!("({})", folder.text), str::to_owned);
            with(format!("{kind}{path}"), &folder.when)
        });
        let macros = one.macros.iter().map(|one| {
            let shown = match &one.value {
                Some(value) => format!("-D{}={value}", one.name),
                None => format!("-U{}", one.name),
            };
            with(shown, &one.when)
        });
        let included = one.included.iter();
        let included = included.map(|(when, path)| with(format!("-include {path}"), when));
        let unknown = one.unknown.iter();
        let unknown = unknown.map(|(when, unknown)| with(unknown.to_string(), when));
        let options: Vec<_> = folders
            .chain(macros)
            .chain(included)
            .chain(unknown)
            .collect();
        let file = with(one.file.to_string(), &one.when);
        if options.is_empty() {
            file
        } else {
            format!("{file}: {}", options.join(", "))
        }
    });
    commands.collect()
}

/// `prog (program): a.c, b.c when A = yes, [m]`. A library of the project is written `[lib/liba.a]`.
pub fn products(build: &Build) -> Vec<String> {
    build.products.iter().map(show).collect()
}

fn show(one: &Product) -> String {
    let kind = match one.kind {
        ProductKind::Program => "program",
        ProductKind::StaticLibrary => "static",
        ProductKind::SharedLibrary => "shared",
        ProductKind::Image => "image",
        ProductKind::Module => "module",
    };
    let files = one.files.iter();
    let files = files.map(|(when, path)| with(path.to_string(), when));
    let libraries = one.libraries.iter().map(|library| {
        let outside = if library.is_inside { "" } else { "-l" };
        with(format!("[{outside}{}]", library.name), &library.when)
    });
    let missing = one.missing.iter();
    let missing = missing.map(|(when, path)| with(format!("({path})"), when));
    let parts: Vec<_> = files.chain(libraries).chain(missing).collect();
    let name = with(format!("{} ({kind})", one.path), &one.when);
    format!("{name}: {}", parts.join(", "))
}

/// Checks that the reading of all the configurations says the same as the reading of each of these
/// ones.
#[track_caller]
pub fn agrees(files: Files, values: &[&[(&'static str, &'static str)]]) {
    let all = build(files);
    for values in values {
        let values = Values(values.to_vec());
        let alone = build_one(files, &values);
        let is_refused = |(_, when): &(Box<str>, Condition)| when.holds(&values) == Ok(true);
        if all.refused.iter().any(is_refused) {
            assert!(!alone.refused.is_empty(), "{values:?} is refused");
            continue;
        }
        assert_eq!(in_one(&all, &values), in_one(&alone, &values), "{values:?}");
    }
}

/// What is compiled and made in one configuration.
fn in_one(build: &Build, values: &Values) -> BTreeSet<String> {
    let holds = |when: &Condition| when.holds(values).expect("the values are all known");
    let mut found = BTreeSet::new();
    for one in build.compiled.iter().filter(|one| holds(&one.when)) {
        let folders = one.folders.iter().filter(|one| holds(&one.when));
        let folders: Vec<_> = folders.filter_map(|one| one.path.as_deref()).collect();
        let macros = one.macros.iter().filter(|one| holds(&one.when));
        let value = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let macros = macros.map(|one| (&one.name, one.value.as_deref().map(value)));
        let macros: Vec<_> = macros.collect();
        found.insert(format!("{} {folders:?} {macros:?}", one.file));
    }
    for one in build.products.iter().filter(|one| holds(&one.when)) {
        let files = one.files.iter().filter(|(when, _)| holds(when));
        let files: Vec<_> = files.map(|(_, path)| path).collect();
        let libraries = one.libraries.iter().filter(|one| holds(&one.when));
        let libraries: Vec<_> = libraries.map(|one| &one.name).collect();
        found.insert(format!(
            "{} {:?} {files:?} {libraries:?}",
            one.path, one.kind
        ));
    }
    found
}
