//! The build that the user selects: which ones are on the disk, and what they say of the files of the project.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use build_files::{Build, Condition, Macro, OneBuild};
use c_linker::{GivenBuild, Project, Values};

use super::together::Built;
use super::with_path;

/// The files that a build leaves behind, and that describe it.
const NAMES: [&str; 3] = [".config", "sdkconfig", "compile_commands.json"];

/// Those that `./configure` writes for the Makefiles. A person can also write a file with this name.
const MADE: [&str; 2] = ["config.mak", "config.mk"];

/// How deep they are searched, from the folder of the project: `examples/wifi/scan/sdkconfig`.
const DEEPEST: usize = 4;
/// A project of this size has its build at its top.
const MOST_FOLDERS: usize = 20_000;

/// The macros of Kconfig that say whether an option is on, and what they add to its name.
const ENABLED: [(&str, &[&str]); 3] = [
    ("IS_ENABLED", &["", "_MODULE"]),
    ("IS_BUILTIN", &[""]),
    ("IS_MODULE", &["_MODULE"]),
];

/// A build that was found, or that the user described.
#[derive(Clone, Debug)]
pub struct SelectedBuild {
    /// The path of its file, or the values that the user gave.
    pub name: String,
    /// When its file was written: it can be older than the code.
    pub date: Option<SystemTime>,
    build: OneBuild,
}

/// When each C file is compiled, and with which macros, once for each way. Kbuild says it apart.
#[derive(Clone, Debug, Default)]
pub struct Ways {
    files: HashMap<Box<str>, Vec<Way>>,
}

#[derive(Clone, Debug)]
struct Way {
    when: Condition,
    macros: Arc<[Macro]>,
    /// The others are plain Makefiles.
    is_cmake: bool,
}

impl Ways {
    /// `is_unknown` is for the files that another tool can also compile.
    pub fn new(build: &Build, is_unknown: impl Fn(&str) -> bool) -> Self {
        let mut files: HashMap<_, Vec<_>> = HashMap::new();
        // The files of a program often have the same ones.
        let mut last: Arc<[Macro]> = Arc::new([]);
        for one in build.compiled.iter().filter(|one| !is_unknown(&one.file)) {
            if *last != *one.macros {
                last = one.macros.as_slice().into();
            }
            let ways = files.entry(one.file.clone()).or_default();
            ways.push(Way {
                when: one.when.clone(),
                macros: last.clone(),
                is_cmake: !one.place.file.contains("akefile"),
            });
        }
        Self { files }
    }

    /// The files, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let mut names: Vec<&str> = self.files.keys().map(|name| &**name).collect();
        names.sort();
        names.into_iter()
    }
}

/// The files that describe a build in a project, from its folder. Git ignores most of them.
pub fn builds(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut left = VecDeque::from([(PathBuf::new(), 0)]);
    let mut count = 0;
    while let Some((inside, depth)) = left.pop_front() {
        count += 1;
        if count > MOST_FOLDERS {
            break;
        }
        let Ok(entries) = fs::read_dir(folder.join(&inside)) else {
            continue;
        };
        let mut folders = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let path = inside.join(name);
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < DEEPEST && !name.starts_with('.') && name != "node_modules" {
                    folders.push((path, depth + 1));
                }
            } else if NAMES.contains(&name) || MADE.contains(&name) && is_made(&entry.path()) {
                found.extend(path.to_str().map(str::to_owned));
            }
        }
        folders.sort();
        left.extend(folders);
    }
    found
}

/// `config.mak`, when `./configure` wrote it.
pub fn is_made_by_configure(folder: &Path, path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    MADE.contains(&name) && is_made(&folder.join(path))
}

fn is_made(path: &Path) -> bool {
    let text = fs::read(path).unwrap_or_default();
    let name = path.to_str().unwrap_or_default();
    OneBuild::read(name, &String::from_utf8_lossy(&text)).is_some()
}

impl SelectedBuild {
    /// From the path of a file, in the folder of the project or not, or from values such as `BUILD_TLS=yes`.
    pub fn read(folder: &Path, name: &str) -> io::Result<Self> {
        let path = folder.join(name);
        if !path.exists()
            && let Some(build) = OneBuild::of_values(name)
        {
            return Ok(Self {
                name: name.to_owned(),
                date: None,
                build,
            });
        }
        let bytes = with_path(&path, fs::read(&path))?;
        let build = OneBuild::read(name, &String::from_utf8_lossy(&bytes));
        let build = build.ok_or_else(|| {
            io::Error::other(format!("{name} doesn't describe a build that is known"))
        })?;
        let date = fs::metadata(&path).and_then(|data| data.modified()).ok();
        Ok(Self {
            name: name.to_owned(),
            date,
            build,
        })
    }

    /// Whether its file is another one than when it was read.
    pub fn has_changed(&self, folder: &Path) -> bool {
        let date = fs::metadata(folder.join(&self.name)).and_then(|data| data.modified());
        self.date.is_some() && date.ok() != self.date
    }

    /// `.config, written 3 days ago`
    pub fn title(&self) -> String {
        let age = self.date.and_then(|date| date.elapsed().ok());
        let Some(age) = age else {
            return self.name.clone();
        };
        let (minutes, hours) = (age.as_secs() / 60, age.as_secs() / 3600);
        let (count, unit) = match (minutes, hours) {
            (0, _) => return format!("{}, just written", self.name),
            (_, 0) => (minutes, "minute"),
            (_, 1..48) => (hours, "hour"),
            _ => (hours / 24, "day"),
        };
        let end = if count == 1 { "" } else { "s" };
        format!("{}, written {count} {unit}{end} ago", self.name)
    }

    /// What the linker needs to know of it.
    pub fn given(
        &self,
        folder: &Path,
        project: &Project,
        ways: &Ways,
        built: Option<&Built>,
    ) -> GivenBuild {
        let options = self.build.options();
        let mut given = GivenBuild {
            macros: self.build.macros().into_iter().map(boxed).collect(),
            options: options.map(boxed).collect(),
            bits: self.build.bits(),
            ..GivenBuild::default()
        };
        let (there, never) = self.build.of_compiler();
        given.not_given.extend(never.into_iter().map(Into::into));
        for (name, value) in there {
            given.macros.entry(name.into()).or_insert(value.into());
        }
        if self.build.has_kconfig {
            given.complete.push("CONFIG_".into());
            let enabled = ENABLED.iter().map(|(name, ends)| {
                let ends = ends.iter().map(|&end| end.into());
                ((*name).into(), ends.collect())
            });
            given.enabled = enabled.collect();
        }
        if self.build.has_kconfig {
            // The build makes them: one that is in the project is there for a test.
            let paths = project.files().map(|file| project.file(file).path());
            let made = paths.filter(|path| {
                let name = path.rsplit('/').next();
                name.is_some_and(|name| matches!(name, "sdkconfig.h" | "autoconf.h"))
            });
            given.files.extend(made.map(|path| (path.into(), false)));
        }
        if let Some(commands) = &self.build.commands {
            self.add_commands(&mut given, folder, project, commands);
        } else {
            self.add_ways(&mut given, ways);
            if let Some(built) = built {
                self.add_kbuild(&mut given, project, built);
            }
        }
        given
    }

    fn add_commands(
        &self,
        given: &mut GivenBuild,
        folder: &Path,
        project: &Project,
        commands: &[build_files::Command],
    ) {
        given.has_commands = true;
        let folder = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
        let mut all: HashMap<Box<str>, Vec<Values>> = HashMap::new();
        for one in commands {
            let path = cleaned(Path::new(&one.file));
            let Some(path) = path.strip_prefix(&folder).ok().and_then(Path::to_str) else {
                continue;
            };
            let mut macros = Values::new();
            for (name, value) in &one.macros {
                match value {
                    Some(value) => _ = macros.insert(name.clone(), value.clone()),
                    None => _ = macros.remove(name),
                }
            }
            all.entry(path.into()).or_default().push(macros);
        }
        for file in project.files() {
            let path = project.file(file).path();
            if path.ends_with(".c") {
                given.files.insert(path.into(), all.contains_key(path));
            }
        }
        add_own(given, all);
    }

    fn add_ways(&self, given: &mut GivenBuild, ways: &Ways) {
        let mut all: HashMap<Box<str>, Vec<Values>> = HashMap::new();
        for (path, ways) in &ways.files {
            let whens = ways.iter().map(|way| self.is_way(way));
            let Some(is_there) = any_of(whens) else {
                continue;
            };
            given.files.insert(path.clone(), is_there);
            let is_other = |way: &&Way| self.build.has_kconfig && !way.is_cmake;
            let there = ways.iter().filter(|way| self.is_way(way) != Some(false));
            let there = there.filter(|way| !is_other(way));
            let macros = there.map(|way| {
                let mut values = Values::new();
                for one in &*way.macros {
                    match (self.build.is_true(&one.when), &one.value) {
                        (Some(true), Some(value)) => {
                            _ = values.insert(one.name.clone(), value.clone())
                        }
                        // Not sure, or removed: nothing is said of it.
                        (Some(false), _) => {}
                        _ => _ = values.remove(&one.name),
                    }
                }
                values
            });
            all.insert(path.clone(), macros.collect());
        }
        // What no file can get, whatever is not known.
        let macros = ways.files.values().flatten();
        let macros = macros.flat_map(|way| way.macros.iter().map(move |one| (way, one)));
        let mut can_be_given: HashMap<&str, bool> = HashMap::new();
        for (way, one) in macros {
            let whens = [self.is_way(way), self.build.is_true(&one.when)];
            let can_be = one.value.is_some() && !whens.contains(&Some(false));
            *can_be_given.entry(&one.name).or_default() |= can_be;
        }
        let never = can_be_given.into_iter().filter(|(_, can_be)| !can_be);
        given.not_given.extend(never.map(|(name, _)| name.into()));
        add_own(given, all);
    }

    /// Whether a file is compiled in this way. Kconfig says nothing of what a plain Makefile does: a test, most of the time.
    fn is_way(&self, way: &Way) -> Option<bool> {
        match self.build.has_kconfig && !way.is_cmake {
            true => None,
            false => self.build.is_true(&way.when),
        }
    }

    fn add_kbuild(&self, given: &mut GivenBuild, project: &Project, built: &Built) {
        for (path, whens) in built.whens() {
            let is_there = any_of(whens.iter().map(|when| self.build.is_true(when)));
            // A plain Makefile can also compile it.
            let is_known = |is_there: &bool| *is_there || !built.is_compiled_otherwise(path);
            if let Some(is_there) = is_there.filter(is_known) {
                given.files.insert(path.into(), is_there);
            }
        }
        let always = built.macros.iter().map(|(path, macros)| {
            let macros = macros.iter().filter(|one| one.is_always);
            // Nothing says their values.
            let macros = macros.map(|one| (one.name.clone(), "".into())).collect();
            (path.clone(), vec![macros])
        });
        add_own(given, always.collect());
        // What only another processor reads.
        let Some(own) = self
            .build
            .architecture
            .as_deref()
            .filter(|name| *name != "um")
        else {
            return;
        };
        let folders = project.files().filter_map(|file| {
            let (name, _) = project
                .file(file)
                .path()
                .strip_prefix("arch/")?
                .split_once('/')?;
            (name != own).then_some(name)
        });
        let folders: HashSet<&str> = folders.collect();
        let folders = folders
            .into_iter()
            .map(|name| format!("arch/{name}/").into());
        given.outside = folders.collect();
    }
}

fn boxed<T: Into<Box<str>>>((name, value): (T, T)) -> (Box<str>, Box<str>) {
    (name.into(), value.into())
}

/// `true` when one of them is, `None` when it isn't sure.
fn any_of(all: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut is_known = true;
    for one in all {
        match one {
            Some(true) => return Some(true),
            Some(false) => {}
            None => is_known = false,
        }
    }
    is_known.then_some(false)
}

/// Adds the macros of the files, each one with those of all its ways. What all the files of the build get is there for the
/// headers too.
fn add_own(given: &mut GivenBuild, all: HashMap<Box<str>, Vec<Values>>) {
    let mut everywhere: Option<Values> = None;
    for (path, ways) in all {
        if given.files.get(&path) == Some(&false) {
            continue;
        }
        let mut ways = ways.into_iter();
        let mut own = ways.next().unwrap_or_default();
        for other in ways {
            own.retain(|name, value| other.get(name) == Some(value));
        }
        match &mut everywhere {
            Some(all) => all.retain(|name, value| own.get(name) == Some(value)),
            None => everywhere = Some(own.clone()),
        }
        if !own.is_empty() {
            given.own.insert(path, own);
        }
    }
    for (name, value) in everywhere.into_iter().flatten() {
        given.macros.entry(name).or_insert(value);
    }
}

/// Without `..`: the file is not always there.
pub fn cleaned(path: &Path) -> PathBuf {
    let mut found = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => _ = found.pop(),
            Component::CurDir => {}
            part => found.push(part),
        }
    }
    found
}
