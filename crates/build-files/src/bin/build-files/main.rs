//! Commands to try the reading of the build files by hand.

// `c-project` uses the rest.
#[allow(dead_code)]
mod files;
mod left;

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use build_files::{
    Build, Compiled, Condition, Configuration, FolderKind, Kbuild, OneBuild, OptionKind, Product,
    ProductKind, Targets,
};

/// The folders shown, from the one with the most files.
const SHOWN: usize = 10;

const USAGE: &str = "\
Usage:
  build-files check <folder> [NAME=value]...
                                       print how many files are compiled, and what can't be read
  build-files left <folder>            print the C files that nothing compiles, each with the reason
  build-files file <folder> <file> [NAME=value]...
                                       print how a file is compiled: where its headers are, and its
                                       macros
  build-files all <folder> [NAME=value]...
                                       the same for all the files, on one line each

  build-files products <folder> [NAME=value]...
                                       print the programs and the libraries
  build-files targets <folder>
                                       print everything that can be asked to the build, by kind: the
                                       names such as `clean`, the programs, the generated files...
  build-files configurations <folder>  print the configurations that the project lists itself: its
                                       `defconfig` files, and the presets of CMake
  build-files configuration <folder> <name>
                                       print the values that one of them gives to all the options
  build-files product <folder> <name> [NAME=value]...
                                       print the files and the libraries of one of them

    build-files kbuild <folder>          for a project made with Kbuild, as Linux: print how many files
                                       are compiled, and what can't be read
  build-files kbuild <folder> <file or folder>
                                                                              print the options that each file needs. `.` is everything. For
                                       one file, also its folders and its macros
      build-files kbuild-option <folder> <CONFIG_NAME>
                                       print what an option needs, and what turns it on
  build-files kbuild-products <folder> [name]
                                       print the kernel, its modules, its libraries and its images,
                                       or the files of one of them
  build-files kbuild <folder> --config <.config>
                                       print the files that are compiled with the options of a build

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
        ["left", folder] => left_out(Path::new(folder)),
        ["file", folder, file, ref values @ ..] => one_file(Path::new(folder), file, values),
        ["all", folder, ref values @ ..] => every_file(Path::new(folder), values),
        ["kbuild", folder] => kbuild(Path::new(folder), ""),
        ["kbuild", folder, "--config", config] => kbuild_with(Path::new(folder), Path::new(config)),
        ["kbuild", folder, about] => kbuild(Path::new(folder), about),
        ["kbuild-option", folder, name] => kbuild_option(Path::new(folder), name),
        ["kbuild-products", folder] => kbuild_products(Path::new(folder), None),
        ["kbuild-products", folder, name] => kbuild_products(Path::new(folder), Some(name)),
        ["products", folder, ref values @ ..] => products(Path::new(folder), values),
        ["configurations", folder] => listed(Path::new(folder)),
        ["configuration", folder, name] => configured(Path::new(folder), name),
        ["targets", folder] => targets(Path::new(folder)),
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

/// What a build left behind only shows one configuration.
fn paths_of(folder: &Path) -> io::Result<Vec<String>> {
    Ok(files::of_project(folder)?.first)
}

fn read(folder: &Path, values: &[&str]) -> io::Result<(Vec<String>, Build)> {
    read_files(folder, paths_of(folder)?, values)
}

fn read_files(
    folder: &Path,
    paths: Vec<String>,
    values: &[&str],
) -> io::Result<(Vec<String>, Build)> {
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

fn listed(folder: &Path) -> io::Result<String> {
    let paths = paths_of(folder)?;
    let read = |path: &str| {
        let bytes = std::fs::read(folder.join(path)).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let all = build_files::configurations(paths.iter().map(String::as_str), &read);
    Ok(all.iter().map(|name| format!("{name}\n")).collect())
}

fn configured(folder: &Path, name: &str) -> io::Result<String> {
    let paths = paths_of(folder)?;
    let read = |path: &str| {
        let bytes = std::fs::read(folder.join(path)).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let build = OneBuild::configured(paths.iter().map(String::as_str), &read, name);
    let Some(build) = build else {
        return Ok(format!("{name} isn't a configuration of the project\n"));
    };
    let on = build
        .written()
        .map(|(name, value)| format!("{name}={value}"));
    let off = build.off().map(|name| format!("# {name} is not set"));
    let unclear = build.unclear().map(|name| format!("# {name} is not known"));
    let mut lines: Vec<String> = on.chain(off).chain(unclear).collect();
    lines.sort();
    Ok(lines.join("\n") + "\n")
}

fn targets(folder: &Path) -> io::Result<String> {
    let paths = paths_of(folder)?;
    let read = |path: &str| {
        let bytes = std::fs::read(folder.join(path)).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let all = Targets::read(paths.iter().map(String::as_str), &read);
    Ok(all.text())
}

fn every_file(folder: &Path, values: &[&str]) -> io::Result<String> {
    let (_, build) = read(folder, values)?;
    let mut out = String::new();
    for one in &build.compiled {
        out += &one.file;
        for folder in one.folders.iter() {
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
    let files::Listed { first, second, .. } = files::of_project(folder)?;
    let (paths, build) = read_files(folder, first, values)?;
    let mut out = String::new();
    let is_source = |path: &&String| path.ends_with(".c");
    let left = second.iter().filter(is_source).count();
    let sources: Vec<_> = paths.iter().filter(is_source).collect();
    let is_compiled = |path: &&&String| {
        let found = build
            .compiled
            .binary_search_by(|one| (*one.file).cmp(path.as_str()));
        found.is_ok()
    };
    let compiled = sources.iter().filter(is_compiled).count();
    let _ = writeln!(out, "{} files, {} of them in C", paths.len(), sources.len());
    let _ = writeln!(
        out,
        "{compiled} C files are compiled by a Makefile or by CMake"
    );
    if left > 0 {
        let _ = writeln!(
            out,
            "{} that a build made or that a .gitignore names, and not counted here",
            count(left, "C file")
        );
    }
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

/// The C files that nothing compiles, Kbuild included, with the reason of each one.
fn left_out(folder: &Path) -> io::Result<String> {
    let (paths, build) = read(folder, &[])?;
    let is_kbuild = paths
        .iter()
        .any(|path| path.ends_with("scripts/Makefile.build"));
    let kbuild = is_kbuild.then(|| read_with_kbuild(folder)).transpose()?;
    let compiled = build.compiled.iter().map(|one| &*one.file);
    let others = kbuild.iter().flat_map(|kbuild| &kbuild.files);
    let compiled: HashSet<&str> = compiled.chain(others.map(|one| &*one.file)).collect();
    let found = left::find(folder, &paths, &compiled);
    let mut out = String::new();
    for (path, reason) in &found {
        let _ = writeln!(out, "{path}   {reason}");
    }
    let sources = paths.iter().filter(|path| path.ends_with(".c")).count();
    let _ = writeln!(
        out,
        "\n{} of {} are not compiled:",
        found.len(),
        count(sources, "C file")
    );
    for (reason, files) in left::totals(&found) {
        let _ = writeln!(out, "  {files:>6}  {reason}");
    }
    Ok(out)
}

/// Says which C files nothing compiles, and why it can be.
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
        "\nNot compiled by any Makefile or by CMake, so nothing is known about them: {}",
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
    let _ = writeln!(out, "`build-files left` gives the reason of each one.");
    // What can compile them, and is not read.
    let others = [("SConstruct", "of SCons"), ("BUILD.bazel", "of Bazel")];
    let mut found = Vec::new();
    for (name, tool) in others {
        let is_named = |path: &&String| path.rsplit('/').next() == Some(name);
        let files = paths.iter().filter(is_named).count();
        if files > 0 {
            found.push(format!("{} {tool}", count(files, "file")));
        }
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
        out = format!("no Makefile and no file of CMake compiles {file}\n");
    }
    Ok(out)
}

fn read_with_kbuild(folder: &Path) -> io::Result<Kbuild> {
    let paths = paths_of(folder)?;
    let read = |path: &str| {
        let bytes = std::fs::read(folder.join(path)).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let found = Kbuild::read(paths.iter().map(String::as_str), &read);
    found.ok_or_else(|| {
        let message = "this project isn't made with Kbuild: scripts/Makefile.build is not there";
        io::Error::other(message)
    })
}

/// `about` is a file or a folder of the project. Without it, only the totals are shown.
fn kbuild(folder: &Path, about: &str) -> io::Result<String> {
    let mut build = read_with_kbuild(folder)?;
    let mut out = String::new();
    if about.is_empty() {
        let files: BTreeSet<_> = build.files.iter().map(|one| &one.file).collect();
        let _ = writeln!(out, "{} are compiled", count(files.len(), "file"));
        let is_module = |one: &&Product| one.kind == ProductKind::Module;
        let modules = build.products.iter().filter(is_module).count();
        let _ = writeln!(out, "{}", count(modules, "module"));
        let others = build.products.len() - modules;
        let _ = writeln!(out, "{others} kernels, images and libraries");
        let _ = writeln!(
            out,
            "\n{} can't be read:",
            count(build.not_read.len(), "thing")
        );
        for one in &build.not_read {
            let _ = writeln!(out, "  {}: {}", one.place.file, one.reason);
        }
        return Ok(out);
    }
    let about = about.trim_end_matches('/');
    let is_asked = |path: &str| {
        let rest = path.strip_prefix(about);
        about == "." || rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let asked: Vec<_> = build
        .files
        .iter()
        .filter(|one| is_asked(&one.file))
        .cloned()
        .collect();
    // Alone, a file is shown with its folders and its macros.
    let is_one = asked.iter().all(|one| *one.file == *about);
    for one in &asked {
        if is_one {
            let mut options = String::new();
            describe(&mut options, &build.options(one));
            // The Makefile only lists it: the rule is the one of Kbuild.
            out += &options.replacen(", with a usual rule of Make", "", 1);
            continue;
        }
        let _ = write!(out, "{}", one.file);
        add_condition(&mut out, &one.when);
    }
    if out.is_empty() {
        out = format!("Kbuild compiles nothing there: {about}\n");
    }
    for one in build
        .not_read
        .iter()
        .filter(|one| is_asked(&one.place.file))
    {
        let _ = writeln!(out, "not read: {}: {}", one.place.file, one.reason);
    }
    Ok(out)
}

/// What the Kconfig files say of an option.
fn kbuild_option(folder: &Path, name: &str) -> io::Result<String> {
    let mut build = read_with_kbuild(folder)?;
    let Some(option) = build.option(name) else {
        return Ok(format!("no Kconfig file describes {name}\n"));
    };
    let mut out = String::new();
    let kind = match option.kind {
        OptionKind::Bool => "y or nothing",
        OptionKind::Tristate => "y, m for a module, or nothing",
        OptionKind::Text => "a text or a number",
    };
    let _ = writeln!(out, "{}  {kind}", option.name);
    for place in &option.places {
        let _ = writeln!(out, "  in {}:{}", place.file, place.line);
    }
    let _ = write!(out, "  allowed");
    add_condition(&mut out, &option.needs);
    let lists = [
        ("turned on by", &option.selected_by),
        ("only one of it and", &option.instead_of),
    ];
    for (title, names) in lists.iter().filter(|(_, names)| !names.is_empty()) {
        let _ = writeln!(out, "  {title} {}", names.join(", "));
    }
    Ok(out)
}

/// The kernel, its modules, its libraries and its images, or only one with its files.
fn kbuild_products(folder: &Path, name: Option<&str>) -> io::Result<String> {
    let build = read_with_kbuild(folder)?;
    let mut out = String::new();
    for one in &build.products {
        let is_asked = name.is_none_or(|name| {
            let before = one.path.strip_suffix(name);
            before.is_some_and(|before| before.is_empty() || before.ends_with('/'))
        });
        if !is_asked {
            continue;
        }
        let files = count(one.files.len(), "file");
        let _ = write!(out, "{}  {}, {files}", one.path, kind_name(one.kind));
        add_condition(&mut out, &one.when);
        if name.is_some() {
            for (when, file) in &one.files {
                let _ = write!(out, "  {file}");
                add_condition(&mut out, when);
            }
        }
    }
    if out.is_empty() {
        out = "no kernel, module, library or image has this name\n".into();
    }
    Ok(out)
}

/// The options of a real build, made with Kbuild.
struct Options {
    all: HashMap<String, String>,
    architecture: String,
}

impl Options {
    fn read(config: &Path) -> io::Result<Self> {
        let text = std::fs::read_to_string(config)?;
        let options = text.lines().filter_map(|line| {
            let (name, value) = line.split_once('=')?;
            let is_option = name.starts_with("CONFIG_");
            is_option.then(|| (name.to_owned(), value.trim_matches('"').to_owned()))
        });
        let all: HashMap<_, _> = options.collect();
        // `# Linux/x86 7.0.0 Kernel Configuration`
        let name = text.lines().find_map(|line| {
            let (project, rest) = line.strip_prefix("# ")?.split_once('/')?;
            (!project.contains(' ')).then(|| rest.split(' ').next())?
        });
        let Some(name) = name else {
            let message = format!("{}: the architecture is not there", config.display());
            return Err(io::Error::other(message));
        };
        // Both have only one folder for the 32 and 64 bits.
        let architecture = match name {
            "x86_64" | "i386" => "x86",
            "sparc64" => "sparc",
            "parisc64" => "parisc",
            _ => name,
        };
        let architecture = architecture.to_owned();
        Ok(Self { all, architecture })
    }
}

impl Configuration for Options {
    fn option(&self, name: &str) -> Option<String> {
        match name {
            "ARCH" | "SRCARCH" => Some(self.architecture.clone()),
            _ => self.all.get(name).cloned(),
        }
    }

    fn shell(&self, _: &str) -> String {
        String::new()
    }

    fn configure(&self, _: &str) -> String {
        String::new()
    }
}

/// The files that a build compiles, from its `.config`.
fn kbuild_with(folder: &Path, config: &Path) -> io::Result<String> {
    let options = Options::read(config)?;
    let compiled = read_with_kbuild(folder)?.files;
    let mut out = String::new();
    let mut files = BTreeSet::new();
    let mut unclear = BTreeSet::new();
    for one in &compiled {
        match one.when.holds(&options) {
            Ok(true) => files.insert(&one.file),
            Ok(false) => false,
            Err(_) => unclear.insert(&one.file),
        };
    }
    for file in &files {
        let _ = writeln!(out, "{file}");
    }
    for file in unclear.difference(&files) {
        let _ = writeln!(out, "{file}   can't tell");
    }
    let _ = writeln!(out, "{} are compiled", count(files.len(), "file"));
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
        ProductKind::Module => "module",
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
    for folder in one.folders.iter() {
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
