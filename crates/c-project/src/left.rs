//! What a build left behind, and that says how some files are compiled: `compile_commands.json`, and the build files that the
//! project writes itself when it is configured. Each one belongs to one build, and only says what this build does.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use build_files::OneBuild;

use super::disk::BuildTexts;
use super::selected::{builds, file_of};

pub const COMMANDS: &str = "compile_commands.json";

/// The files that are in the folder of a build, and nowhere else.
const MARKS: [&str; 5] = [
    ".config",
    COMMANDS,
    "config.status",
    "config.mak",
    "config.mk",
];

/// The build files that a project can write: those that are read, with the `*.mk`.
const NAMES: [&str; 3] = ["Makefile", "GNUmakefile", "Kbuild"];

/// Where they appear once the project is configured.
const USUAL: [&str; 4] = [".config", "config.status", "Makefile", "build/Makefile"];

/// What the selected builds change in the reading of the project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Leftovers {
    /// The builds whose files can be used: only those in these folders. `None` when nobody looks at only one build.
    folders: Option<BTreeSet<String>>,
    /// The values that describe the build, `BOARD=uno`: they count for the Makefiles that are read for one value at a time.
    values: BTreeMap<String, String>,
}

impl Leftovers {
    /// Nobody looks at only one build.
    pub const ALL: Self = Self {
        folders: None,
        values: BTreeMap::new(),
    };

    /// Those of the build with this name. A configuration that was never built has nothing.
    pub fn of_build(folder: &Path, name: &str) -> Self {
        let file = file_of(name);
        let is_file = folder.join(file).is_file();
        let is_left = file == name && !name.ends_with("defconfig") && is_file;
        let own = is_left.then(|| folder_of(file).to_owned());
        let values = OneBuild::of_values(name).filter(|_| !is_file);
        Self {
            folders: Some(own.into_iter().collect()),
            values: values.map(|build| build.values()).unwrap_or_default(),
        }
    }

    /// Only the values of a build that they describe. The files of all the builds are used.
    pub fn of_values(folder: &Path, name: &str) -> Self {
        Self {
            folders: None,
            ..Self::of_build(folder, name)
        }
    }

    /// Several editors use the same project. When they don't give the same values, the usual ones are read.
    pub fn and(self, other: Self) -> Self {
        let values = match self.values == other.values {
            true => self.values,
            false => BTreeMap::new(),
        };
        let folders = self.folders.zip(other.folders).map(|(mut one, other)| {
            one.extend(other);
            one
        });
        Self { folders, values }
    }

    /// Whether the files of the build in this folder are used.
    pub fn has(&self, build: &str) -> bool {
        let folders = self.folders.as_ref();
        folders.is_none_or(|folders| folders.contains(build))
    }

    /// The value of an option, when one was chosen.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    pub fn values(&self) -> Vec<(Box<str>, Box<str>)> {
        let values = self.values.iter();
        values
            .map(|(name, value)| (name.as_str().into(), value.as_str().into()))
            .collect()
    }

    /// To compare it with the one of an index.
    pub fn text(&self) -> String {
        let mut text = match &self.folders {
            None => "all".into(),
            Some(folders) => folders
                .iter()
                .map(|one| format!("/{one}\n"))
                .collect::<String>(),
        };
        for (name, value) in &self.values {
            text += &format!("{name}={value}\n");
        }
        text
    }
}

/// [`Leftovers::ALL`], for those who only look at it.
pub static ALL: Leftovers = Leftovers::ALL;

fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// The folders of the builds of a project, except its own one, from the paths of its files.
pub fn folders_of_builds<'p>(paths: impl Iterator<Item = &'p String>) -> BTreeSet<String> {
    let marks = paths.filter(|path| MARKS.contains(&path.rsplit('/').next().unwrap_or(path)));
    let folders = marks.map(|path| folder_of(path).to_owned());
    folders.filter(|folder| !folder.is_empty()).collect()
}

/// The one around a file.
pub fn around<'b>(builds: &'b BTreeSet<String>, path: &str) -> Option<&'b str> {
    let ends = path.rmatch_indices('/').map(|(end, _)| &path[..end]);
    let mut around = ends.filter_map(|folder| builds.get(folder));
    around.next().map(String::as_str)
}

/// The folder of the build that wrote a file: the closest one around it. `""` is the one of the project.
pub fn build_of<'p>(folder: &Path, path: &'p str) -> &'p str {
    let mut own = folder_of(path);
    while !own.is_empty() {
        if MARKS
            .iter()
            .any(|name| folder.join(own).join(name).is_file())
        {
            return own;
        }
        own = folder_of(own);
    }
    ""
}

/// A file that a build left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Left {
    pub path: String,
    /// The folder of its build.
    pub build: String,
}

/// The `compile_commands.json` of all the builds.
pub fn commands(folder: &Path) -> Vec<Left> {
    let names = builds(folder).into_iter();
    let names = names.filter(|name| name.rsplit('/').next() == Some(COMMANDS));
    let found = names.map(|path| Left {
        build: folder_of(&path).to_owned(),
        path,
    });
    found.collect()
}

/// Whether a build file is one of those that a project can write.
pub fn can_be_generated(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    NAMES.contains(&name) || name.ends_with(".mk")
}

/// The build files that the project wrote, in order. Those that only repeat what a file of the project says are left out: the
/// ones that `./configure` makes from a template, and those of CMake. `first` are the files that people wrote, and `second` the
/// other ones, each list in order.
pub fn generated(folder: &Path, first: &[String], second: &[Box<str>]) -> Vec<Left> {
    let is_written = |path: &str| first.binary_search_by(|one| (**one).cmp(path)).is_ok();
    let mut found = Vec::new();
    for path in second.iter().filter(|path| can_be_generated(path)) {
        if !is_generated(&folder.join(&**path)) {
            continue;
        }
        let build = build_of(folder, path).to_owned();
        let inside = path.strip_prefix(&*build).unwrap_or(path);
        let inside = inside.trim_start_matches('/');
        let has_template = [".in", ".am"].iter().any(|end| {
            is_written(&format!("{inside}{end}")) || is_written(&format!("{path}{end}"))
        });
        if !has_template {
            found.push(Left {
                path: path.to_string(),
                build,
            });
        }
    }
    found
}

/// Whether a program wrote a file. It says it at the start.
fn is_generated(path: &Path) -> bool {
    const FIRST_LINES: usize = 10;
    let bytes = fs::read(path).unwrap_or_default();
    let mut lines = bytes.split(|&byte| byte == b'\n').take(FIRST_LINES);
    let first = lines.by_ref().map(String::from_utf8_lossy);
    let first: String = first.collect::<Vec<_>>().join("\n").to_ascii_lowercase();
    first.contains("generated") && !first.contains("cmake generated")
}

/// Asks for the files that are not there yet, so that the project is read again once it is configured.
pub fn wait_for_them(texts: &BuildTexts) {
    for name in USUAL {
        if !texts.folder().join(name).exists() {
            texts.read(name);
        }
    }
}

/// The paths of a list, with those of the project, in order.
pub fn with_written(written: &[String], left: &[Left]) -> Vec<String> {
    let mut all: BTreeSet<&str> = written.iter().map(String::as_str).collect();
    all.extend(left.iter().map(|one| &*one.path));
    all.into_iter().map(str::to_owned).collect()
}

/// The C files of the project that are not in `known`.
pub fn unexplained<'p>(paths: &'p [String], known: &HashSet<&str>) -> HashSet<&'p str> {
    let code = paths.iter().filter(|path| path.ends_with(".c"));
    let code = code.map(String::as_str);
    code.filter(|path| !known.contains(path)).collect()
}
