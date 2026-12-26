//! Commands to try the reading of the build files by hand.

mod files;

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use build_files::{Build, Compiled, Condition, Configuration, FolderKind, Product, ProductKind};

/// The folders shown, from the one with the most files.
const SHOWN: usize = 10;

const USAGE: &str = "\
Usage:
  build-files check <folder> [NAME=value]...
                                       print how many files are compiled, and what can't be read
  build-files file <folder> <file> [NAME=value]...
                                       print how a file is compiled: where its headers are, and its
                                       macros
  build-files all <folder> [NAME=value]...
                                       the same for all the files, on one line each

  build-files products <folder> [NAME=value]...
                                       print the programs and the libraries
  build-files product <folder> <name> [NAME=value]...
                                       print the files and the libraries of one of them

Without any value, all the configurations are read at once, and each answer has its condition. With
some values, only one is read. A value can be an option, `BUILD_TLS=yes`, or what a command prints,
`uname -s=Linux`: a part of the command is enough. The options that are not given are empty, as for
Make.
";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match arguments[..] {
        ["check", folder, ref values @ ..] => check(Path::new(folder), values),
        ["file", folder, file, ref values @ ..] => one_file(Path::new(folder), file, values),
        ["all", folder, ref values @ ..] => every_file(Path::new(folder), values),
        ["products", folder, ref values @ ..] => products(Path::new(folder), values),
        ["product", folder, name, ref values @ ..] => one_product(Path::new(folder), name, values),
        _ => {
            eprint!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    let result = result.and_then(|text| io::stdout().write_all(text.as_bytes()));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// The values of the command line.
#[derive(Default)]
struct Values {
    options: Vec<(String, String)>,
    commands: Vec<(String, String)>,
    /// The commands whose result is not given.
    missing: RefCell<BTreeSet<String>>,
}

impl Values {
    fn new(given: &[&str]) -> Self {
        let mut values = Self::default();
        for one in given {
            let (name, value) = one.split_once('=').unwrap_or((one, ""));
            let is_option = |letter: char| letter.is_ascii_alphanumeric() || letter == '_';
            let list = if name.chars().all(is_option) {
                &mut values.options
            } else {
                &mut values.commands
            };
            list.push((name.into(), value.into()));
        }
        values
    }
}

impl Configuration for Values {
    fn option(&self, name: &str) -> Option<String> {
        let mut options = self.options.iter();
        let found = options.find(|(other, _)| other == name);
        found.map(|(_, value)| value.clone())
    }

    fn shell(&self, command: &str) -> String {
        let known = self.commands.iter();
        let known = known.filter(|(name, _)| command.contains(name));
        if let Some((_, value)) = known.max_by_key(|(name, _)| name.len()) {
            return value.clone();
        }
        self.missing.borrow_mut().insert(command.to_owned());
        String::new()
    }

    fn configure(&self, name: &str) -> String {
        self.shell(&format!("@{name}@"))
    }

    fn command_line(&self) -> Vec<(String, String)> {
        self.options.clone()
    }
}

fn read(folder: &Path, values: &[&str]) -> io::Result<(Vec<String>, Build)> {
    let paths = files::of_project(folder)?;
    let read = |path: &str| {
        let bytes = std::fs::read(folder.join(path)).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let all = paths.iter().map(String::as_str);
    if values.is_empty() {
        let build = Build::read(all, &read);
        return Ok((paths, build));
    }
    let values = Values::new(values);
    let build = Build::read_one(all, &read, &values);
    for command in values.missing.borrow().iter() {
        eprintln!("nothing is given for: {command}");
    }
    Ok((paths, build))
}

fn every_file(folder: &Path, values: &[&str]) -> io::Result<String> {
    let (_, build) = read(folder, values)?;
    let mut out = String::new();
    for one in &build.compiled {
        out += &one.file;
        for folder in &one.folders {
            let kind = match folder.kind {
                FolderKind::Usual => "-I",
                FolderKind::Quoted => "-iquote ",
                FolderKind::System => "-isystem ",
                FolderKind::Last => "-idirafter ",
            };
            let path = folder.path.as_ref().unwrap_or(&folder.text);
            let _ = write!(out, " {kind}{path}");
        }
        for one in &one.macros {
            let _ = match &one.value {
                Some(value) => write!(out, " -D{}={value}", one.name),
                None => write!(out, " -U{}", one.name),
            };
        }
        out.push('\n');
    }
    Ok(out)
}

fn check(folder: &Path, values: &[&str]) -> io::Result<String> {
    let (paths, build) = read(folder, values)?;
    let mut out = String::new();
    let is_source = |path: &&String| path.ends_with(".c");
    let sources: Vec<_> = paths.iter().filter(is_source).collect();
    let is_compiled = |path: &&&String| {
        let found = build
            .compiled
            .binary_search_by(|one| (*one.file).cmp(path.as_str()));
        found.is_ok()
    };
    let compiled = sources.iter().filter(is_compiled).count();
    let _ = writeln!(out, "{} files, {} of them in C", paths.len(), sources.len());
    let _ = writeln!(out, "{compiled} C files are compiled by a Makefile");
    let _ = writeln!(out, "{} ways to compile a file", build.compiled.len());
    let _ = writeln!(out, "{} programs and libraries", build.products.len());
    let others = sources.iter().filter(|path| !is_compiled(path));
    add_not_compiled(&mut out, &paths, others.map(|path| path.as_str()));
    if build.not_read.is_empty() {
        return Ok(out);
    }
    let _ = writeln!(
        out,
        "\n{} that can't be read without a build:",
        count(build.not_read.len(), "thing")
    );
    for one in &build.not_read {
        let _ = writeln!(
            out,
            "  {}:{}  {}",
            one.place.file, one.place.line, one.reason
        );
    }
    Ok(out)
}

/// Says which C files no Makefile compiles, and why it can be.
fn add_not_compiled<'p>(out: &mut String, paths: &[String], files: impl Iterator<Item = &'p str>) {
    let mut folders: BTreeMap<&str, usize> = BTreeMap::new();
    for path in files {
        let folder = path.rsplit_once('/').map_or(".", |(folder, _)| folder);
        *folders.entry(folder).or_default() += 1;
    }
    if folders.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "\nNot compiled by any Makefile, so nothing is known about them: {}",
        count(folders.values().sum(), "C file")
    );
    let mut folders: Vec<_> = folders.into_iter().collect();
    folders.sort_by_key(|(_, files)| Reverse(*files));
    for (folder, files) in folders.iter().take(SHOWN) {
        let _ = writeln!(out, "  {files:>6}  {folder}");
    }
    if folders.len() > SHOWN {
        let rest = count(folders.len() - SHOWN, "other folder");
        let _ = writeln!(out, "          and {rest}");
    }
    // What can compile them, and is not read.
    let others = [
        ("CMakeLists.txt", "of CMake"),
        ("meson.build", "of Meson"),
        ("SConstruct", "of SCons"),
        ("BUILD.bazel", "of Bazel"),
        ("Makefile.am", "of Automake"),
    ];
    let mut found = Vec::new();
    for (name, tool) in others {
        let is_named = |path: &&String| path.rsplit('/').next() == Some(name);
        let files = paths.iter().filter(is_named).count();
        if files > 0 {
            found.push(format!("{} {tool}", count(files, "file")));
        }
    }
    let scripts = paths.iter().filter(|path| path.ends_with(".sh")).count();
    if scripts > 0 {
        found.push(count(scripts, "shell script"));
    }
    if !found.is_empty() {
        let _ = writeln!(out, "These files are not read: {}", found.join(", "));
    }
}

fn one_file(folder: &Path, file: &str, values: &[&str]) -> io::Result<String> {
    let (_, build) = read(folder, values)?;
    let mut out = String::new();
    for one in build.compiled.iter().filter(|one| *one.file == *file) {
        describe(&mut out, one);
    }
    if out.is_empty() {
        out = format!("no Makefile compiles {file}\n");
    }
    Ok(out)
}

fn products(folder: &Path, values: &[&str]) -> io::Result<String> {
    let (_, build) = read(folder, values)?;
    let mut out = String::new();
    for one in &build.products {
        let _ = write!(
            out,
            "{}  {}, {}",
            one.path,
            kind_name(one.kind),
            count(one.files.len(), "file")
        );
        if !one.missing.is_empty() {
            let _ = write!(out, " and {} not in the project", one.missing.len());
        }
        add_condition(&mut out, &one.when);
    }
    let _ = writeln!(out, "\n{} programs and libraries", build.products.len());
    Ok(out)
}

/// `name` is the path of the product, or its end, without the parts that are not known:
/// `redis-server` for `src/redis-server$(PROG_SUFFIX)`.
fn one_product(folder: &Path, name: &str, values: &[&str]) -> io::Result<String> {
    let (_, build) = read(folder, values)?;
    let is_asked = |one: &&Product| {
        let known = one
            .path
            .split_once("$(")
            .map_or(&*one.path, |(known, _)| known);
        let before = one
            .path
            .strip_suffix(name)
            .or_else(|| known.strip_suffix(name));
        before.is_some_and(|before| before.is_empty() || before.ends_with('/'))
    };
    let mut out = String::new();
    for one in build.products.iter().filter(is_asked) {
        let kind = kind_name(one.kind);
        let place = match one.place.line {
            0 => format!("{}, with a usual rule of Make", one.place.file),
            line => format!("{}:{line}", one.place.file),
        };
        let _ = write!(out, "{}  {kind}, by {place}", one.path);
        add_condition(&mut out, &one.when);
        for (when, path) in &one.files {
            let _ = write!(out, "    {path}");
            add_condition(&mut out, when);
        }
        for library in &one.libraries {
            let name = match library.is_inside {
                true => format!("library  {}", library.name),
                false => format!("library  {}   outside the project", library.name),
            };
            let _ = write!(out, "    {name}");
            add_condition(&mut out, &library.when);
        }
        for (when, path) in &one.missing {
            let _ = write!(out, "    {path}   not in the project");
            add_condition(&mut out, when);
        }
    }
    if out.is_empty() {
        out = format!("no Makefile makes {name}\n");
    }
    Ok(out)
}

fn kind_name(kind: ProductKind) -> &'static str {
    match kind {
        ProductKind::Program => "program",
        ProductKind::StaticLibrary => "static library",
        ProductKind::SharedLibrary => "shared library",
        ProductKind::Image => "image",
    }
}

fn count(count: usize, name: &str) -> String {
    let end = if count == 1 { "" } else { "s" };
    format!("{count} {name}{end}")
}

fn describe(out: &mut String, one: &Compiled) {
    let _ = match one.place.line {
        0 => write!(
            out,
            "{}  by {}, with a usual rule of Make",
            one.file, one.place.file
        ),
        line => write!(out, "{}  by {}:{line}", one.file, one.place.file),
    };
    add_condition(out, &one.when);
    for folder in &one.folders {
        let kind = match folder.kind {
            FolderKind::Usual => "folder",
            FolderKind::Quoted => "folder, only for \"\"",
            FolderKind::System => "folder of the system",
            FolderKind::Last => "last folder",
        };
        let path = match &folder.path {
            Some(path) if path.is_empty() => ".",
            Some(path) => path,
            None => &folder.text,
        };
        let outside = if folder.path.is_none() {
            "   outside the project"
        } else {
            ""
        };
        let _ = write!(out, "    {kind}  {path}{outside}");
        add_condition(out, &folder.when);
    }
    for one in &one.macros {
        let _ = match one.value.as_deref() {
            Some("") => write!(out, "    macro  {} =", one.name),
            Some(value) => write!(out, "    macro  {} = {value}", one.name),
            None => write!(out, "    without the macro  {}", one.name),
        };
        add_condition(out, &one.when);
    }
    for (when, path) in &one.included {
        let _ = write!(out, "    included first  {path}");
        add_condition(out, when);
    }
    for (when, unknown) in &one.unknown {
        let _ = write!(out, "    options  {unknown}");
        add_condition(out, when);
    }
}

fn add_condition(out: &mut String, when: &Condition) {
    if *when != Condition::Always {
        let _ = write!(out, "   when {when}");
    }
    out.push('\n');
}
