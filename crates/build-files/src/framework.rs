//! What a project needs outside its own folder: an application for ESP-IDF is only a few files, and all that it calls is
//! in ESP-IDF, somewhere else on the disk.
//!
//! Both are read together, as if ESP-IDF was a folder of the application. Only the chip is known: the options that the
//! application doesn't have are unknown, so that their headers are still there.

use std::collections::BTreeMap;

use crate::conditions::{Configuration, Unknown};
use crate::files::Files;
use crate::hash::{HashMap, HashSet};
use crate::{Build, Condition, Part, cmake, kconfig};

/// Code that is installed once, and that many projects use.
#[derive(Debug, PartialEq, Eq)]
pub struct Framework {
    pub name: &'static str,
    /// The environment variable with its folder.
    pub variable: &'static str,
    /// A file that the last build left in a project, from its folder, and the name before the folder in it.
    pub in_project: (&'static str, &'static str),
    /// The same for the file of what is installed, from the folder of the tools: see [`Compiler`](crate::Compiler).
    pub in_tools: (&'static str, &'static str),
    /// Where it usually is, from the home of the user. `*` is any folder, such as a version.
    pub usual: &'static [&'static str],
    /// A file that is always there.
    pub start: &'static str,
    /// Its folders with something that a project can use.
    pub useful: &'static [&'static str],
    /// The names of the folders that nobody uses, in them.
    pub useless: &'static [&'static str],
    /// Its folder with projects that show how to use it.
    pub examples: &'static str,
}

/// Where the compiler looks for the headers of a framework. The folders are from the one of the framework.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Visible {
    /// All of them, in order: first those of the options that the project has, or the usual ones.
    pub folders: Vec<Box<str>>,
    /// How many of them are the first ones: the others need an option that is off.
    pub usual: usize,
    /// For each file that the project compiles, from its folder, the numbers of its own ones.
    pub of_files: BTreeMap<Box<str>, Vec<usize>>,
}

/// The names of the folders that hold the framework, and a project that uses all of it, when they are read together. No
/// project has them.
const INSIDE: &str = ".framework";
const WHOLE: &str = ".whole";

/// What an application says of its options. The first file has all of them, once it was configured.
const CONFIGURED: &str = "sdkconfig";
const DEFAULTS: &str = "sdkconfig.defaults";
const CHIP: &str = "CONFIG_IDF_TARGET";

/// `CONFIG_A=y`, `CONFIG_B="text"`
fn options(text: &str) -> HashMap<String, String> {
    let lines = text.lines().filter_map(|line| line.split_once('='));
    let lines = lines.filter(|(name, _)| name.starts_with("CONFIG_"));
    let lines = lines.map(|(name, value)| {
        let value = value.trim().trim_matches('"');
        (name.trim().to_owned(), value.to_owned())
    });
    lines.collect()
}

/// The options of a project.
struct Options {
    chip: String,
    /// All those that have a value.
    values: HashMap<String, String>,
}

impl Options {
    /// `paths` are all the files, with those of the framework.
    fn read(projects: &[String], paths: &[&str], read: &dyn Fn(&str) -> Option<String>) -> Self {
        let find = |name: &str| {
            let mut texts = projects
                .iter()
                .filter_map(|folder| read(&join(folder, name)));
            texts.next().map(|text| options(&text))
        };
        let chip = |values: &HashMap<String, String>| {
            let chip = values.get(CHIP).cloned();
            chip.unwrap_or_else(|| cmake::USUAL_CHIP.to_owned())
        };
        if let Some(values) = find(CONFIGURED) {
            return Self {
                chip: chip(&values),
                values,
            };
        }
        // The same as the first build does.
        let mut given = find(DEFAULTS).unwrap_or_default();
        let chip = chip(&given);
        given.extend(find(&format!("{DEFAULTS}.{chip}")).unwrap_or_default());
        let text = |path: &str| cmake::kconfig(path, paths, INSIDE, &chip, read);
        let first = [cmake::KCONFIG].into_iter();
        let added = first.chain(cmake::KCONFIG_LISTS);
        let files = Files::new(paths.iter().copied().chain(added), &text);
        let kconfig = kconfig::read(&files, "", false);
        let values = match kconfig {
            Some(kconfig) => kconfig.usual(&given),
            None => given,
        };
        Self { chip, values }
    }

    /// What depends on the chip alone.
    fn of_chip(&self, name: &str) -> Option<Option<String>> {
        let is = |is_on: bool| Some(is_on.then(|| "y".to_owned()));
        if name == "IDF_TARGET" {
            return Some(Some(self.chip.clone()));
        }
        let rest = name.strip_prefix(CHIP)?.strip_prefix('_');
        match rest {
            None => Some(Some(self.chip.clone())),
            Some("ARCH_XTENSA") => is(cmake::is_xtensa(&self.chip)),
            Some("ARCH_RISCV") => is(!cmake::is_xtensa(&self.chip) && self.chip != "linux"),
            Some(chip) => is(chip.eq_ignore_ascii_case(&self.chip)),
        }
    }
}

/// Only the chip is known.
struct OnlyChip<'o>(&'o Options);

impl Configuration for OnlyChip<'_> {
    fn is_known(&self, unknown: &Unknown) -> bool {
        // The rest is not an option of the project: what is built, for example.
        matches!(unknown, Unknown::Option(name) if !name.starts_with("CONFIG_") || self.0.of_chip(name).is_some())
    }

    fn option(&self, name: &str) -> Option<String> {
        self.0.of_chip(name).flatten()
    }

    fn shell(&self, _: &str) -> String {
        String::new()
    }

    fn configure(&self, _: &str) -> String {
        String::new()
    }
}

/// All the options are known: those that are not given are off.
struct Whole<'o>(&'o Options);

impl Configuration for Whole<'_> {
    fn option(&self, name: &str) -> Option<String> {
        let of_chip = self.0.of_chip(name);
        of_chip.unwrap_or_else(|| self.0.values.get(name).cloned())
    }

    fn shell(&self, _: &str) -> String {
        String::new()
    }

    fn configure(&self, _: &str) -> String {
        String::new()
    }
}

fn join(folder: &str, path: &str) -> String {
    match folder {
        "" => path.to_owned(),
        _ => format!("{folder}/{path}"),
    }
}

impl Framework {
    /// The folders of the projects that use it: each one can have its options, and a file that says where it is.
    pub fn projects<'p>(
        &self,
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
    ) -> Vec<String> {
        let folders = paths.into_iter().filter_map(cmake::folder_of_list);
        let folders = folders.filter(|folder| {
            let text = read(&join(folder, cmake::NAME));
            text.is_some_and(|text| cmake::starts_framework(&text))
        });
        folders.map(str::to_owned).collect()
    }

    /// The values of a name in a file such as `{ "idf_path": "/home/me/esp-idf" }`.
    pub fn values(text: &str, name: &str) -> Vec<String> {
        let name = format!("\"{name}\"");
        let after = text.split(&*name).skip(1);
        let values = after.filter_map(|after| {
            let after = after.trim_start().strip_prefix(':')?;
            let mut letters = after.trim_start().strip_prefix('"')?.chars();
            let mut value = String::new();
            loop {
                match letters.next()? {
                    '"' => return Some(value),
                    '\\' => value.push(letters.next()?),
                    letter => value.push(letter),
                }
            }
        });
        values.collect()
    }

    /// Reads both together. `own` are the files of the project, and `others` those of [`Self::useful`]. `read` gives the
    /// text of one of them, and `read_other` of the others. The options are read too, even if the project doesn't have
    /// them in its files.
    pub fn read<'p>(
        &self,
        own: impl IntoIterator<Item = &'p str>,
        others: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
        read_other: &dyn Fn(&str) -> Option<String>,
    ) -> Visible {
        let own: Vec<&str> = own.into_iter().collect();
        let projects = self.projects(own.iter().copied(), read);
        // A project that asks for nothing sees everything.
        let whole = [
            (join(WHOLE, cmake::NAME), cmake::WHOLE_PROJECT),
            (join(WHOLE, "main/CMakeLists.txt"), cmake::WHOLE_COMPONENT),
            (join(WHOLE, "main/main.c"), ""),
        ];
        let others = others.into_iter().map(|path| join(INSIDE, path));
        let others: Vec<String> = others.collect();
        let start = format!("{INSIDE}/");
        let read = |path: &str| match path.strip_prefix(&start) {
            Some(path) => read_other(path),
            None => match whole.iter().find(|(whole, _)| whole == path) {
                Some((_, text)) => Some((*text).to_owned()),
                None => read(path),
            },
        };
        let paths = own.iter().copied();
        let paths = paths.chain(others.iter().map(String::as_str));
        let paths = paths.chain(whole.iter().map(|(path, _)| &**path));
        let mut paths: Vec<&str> = paths.collect();
        paths.sort();
        let options = Options::read(&projects, &paths, &read);
        let part = Part {
            without: Some(INSIDE),
            ..Part::ALL
        };
        let build = Build::read_with(
            paths.iter().copied(),
            &read,
            Some(&OnlyChip(&options)),
            part,
        );
        self.visible(&build, &options)
    }

    fn visible(&self, build: &Build, options: &Options) -> Visible {
        let whole = join(WHOLE, "main/main.c");
        let of_whole = |file: &str| file == whole;
        let mut found = Visible::default();
        let mut numbers: HashMap<Box<str>, usize> = HashMap::default();
        let ways = || build.compiled.iter().filter(|one| one.file.ends_with(".c"));
        let start = format!("{INSIDE}/");
        let holds = |when: &Condition| when.holds(&Whole(options)).unwrap_or(true);
        // The usual ones first: two folders can have the same headers, one for each option.
        for is_usual in [true, false] {
            found.usual = found.folders.len();
            let mut ways: Vec<_> = ways().collect();
            ways.sort_by_key(|one| of_whole(&one.file));
            for folder in ways.iter().flat_map(|one| one.folders.iter()) {
                let path = folder
                    .path
                    .as_ref()
                    .and_then(|path| path.strip_prefix(&*start));
                let Some(path) = path.filter(|_| holds(&folder.when) == is_usual) else {
                    continue;
                };
                numbers.entry(path.into()).or_insert_with(|| {
                    found.folders.push(path.into());
                    found.folders.len() - 1
                });
            }
        }
        let is_own = |file: &str| !file.starts_with(&*start) && !of_whole(file);
        for one in ways().filter(|one| is_own(&one.file)) {
            let own = found.of_files.entry(one.file.clone()).or_default();
            let mut known: HashSet<usize> = own.iter().copied().collect();
            for folder in one.folders.iter() {
                let path = folder
                    .path
                    .as_ref()
                    .and_then(|path| path.strip_prefix(&*start));
                let number = path.and_then(|path| numbers.get(path)).copied();
                if let Some(number) = number.filter(|_| holds(&folder.when))
                    && known.insert(number)
                {
                    own.push(number);
                }
            }
        }
        found
    }
}

/// Whether some files are read with a framework, that is not in them.
pub(crate) fn is_apart(files: &Files, framework: &Framework) -> bool {
    !files.paths().any(|path| path.ends_with(framework.start))
}
