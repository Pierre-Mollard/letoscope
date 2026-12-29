//! Finds on the disk what a project uses outside its folder, such as ESP-IDF for an application, and the headers that it
//! has there. Nothing is run.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use build_files::{Build, Compiler, Framework};
use c_parser::{Includes, Source, TokenKind, is_header};

use super::disk::BuildTexts;
use super::in_parallel;
use super::system::inside;

/// A framework of the disk, and what a project sees of it.
#[derive(Debug, Default, PartialEq)]
pub struct Installed {
    pub name: &'static str,
    /// Where it is.
    pub root: PathBuf,
    /// Where the compiler looks for its headers, in order.
    pub folders: Vec<PathBuf>,
    /// The files that each path gives in these folders, in the same order.
    headers: HashMap<Box<str>, Vec<PathBuf>>,
    /// For the path of a header on the disk, how to write it, and the number of its folder.
    written: HashMap<Box<str>, (Box<str>, usize)>,
    examples: Examples,
    /// For each file of the project, the numbers of the folders where it finds the headers.
    of_files: BTreeMap<Box<str>, HashSet<usize>>,
}

/// How a header is included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    pub path: Box<str>,
    /// How many of the examples write it with `"`, then with `<`.
    pub counts: [usize; 2],
}

/// What the projects that show how to use a framework do.
#[derive(Debug, Default, PartialEq)]
struct Examples {
    /// How many files write each path, with `"`, then with `<`.
    paths: HashMap<Box<str>, [usize; 2]>,
    /// What each file includes.
    files: Vec<Vec<Box<str>>>,
    /// The numbers of the files that have each name.
    names: HashMap<Box<str>, Vec<u32>>,
}

/// The files of a folder, from another one.
fn list(root: &Path, folder: &Path, left_out: &[&str], found: &mut Vec<String>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        let is_left_out = |other: &&str| name == OsStr::new(other);
        if left_out.iter().any(is_left_out) || name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        // A link could lead around.
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_folder {
            list(root, &path, left_out, found);
        } else if let Some(path) = path.strip_prefix(root).ok().and_then(Path::to_str) {
            found.push(path.to_owned());
        }
    }
}

fn read_text(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The places where a framework can be, the best one first.
fn places(
    framework: &Framework,
    (projects, texts): (&[String], &BuildTexts),
    tools: Option<&Path>,
    variable: impl Fn(&str) -> Option<PathBuf>,
) -> Vec<PathBuf> {
    let written = |text: Option<String>, name: &str| {
        let values = Framework::values(&text.unwrap_or_default(), name);
        values.into_iter().map(PathBuf::from)
    };
    // The one that built this project, then the one of the shell.
    let (file, name) = framework.in_project;
    let of_projects = projects.iter();
    let of_projects = of_projects.flat_map(|project| {
        let path = match &**project {
            "" => file.to_owned(),
            project => format!("{project}/{file}"),
        };
        written(texts.read(&path), name)
    });
    let mut found: Vec<PathBuf> = of_projects.collect();
    found.extend(variable(framework.variable));
    let (file, name) = framework.in_tools;
    found.extend(
        tools
            .into_iter()
            .flat_map(|tools| written(read_text(&tools.join(file)), name)),
    );
    let home = variable("HOME");
    for path in home.iter().flat_map(|_| framework.usual) {
        let mut all: Vec<PathBuf> = home.iter().cloned().collect();
        for name in path.split('/') {
            all = match name {
                "*" => all.iter().flat_map(|folder| inside(folder)).collect(),
                _ => all.iter().map(|folder| folder.join(name)).collect(),
            };
        }
        found.extend(all);
    }
    found
}

impl Installed {
    /// What a project uses. `paths` are its files, and `read` gives their text. `None` when it is nowhere.
    pub fn find(
        texts: &BuildTexts,
        framework: &'static Framework,
        compiler: Option<&Compiler>,
        paths: &[String],
    ) -> Option<Self> {
        let read = |path: &str| texts.read(path);
        let projects = framework.projects(paths.iter().map(String::as_str), &read);
        let variable = |name: &str| env::var_os(name).map(PathBuf::from);
        let tools = compiler.and_then(super::system::tools);
        let places = places(framework, (&projects, texts), tools.as_deref(), variable);
        let mut places = places.into_iter();
        let root = places.find(|place| place.join(framework.start).is_file())?;
        Some(Self::read(texts, framework, root, paths))
    }

    fn read(texts: &BuildTexts, framework: &Framework, root: PathBuf, paths: &[String]) -> Self {
        let mut files = Vec::new();
        for useful in framework.useful {
            if root.join(useful).is_file() {
                files.push((*useful).to_owned());
            }
            list(&root, &root.join(useful), framework.useless, &mut files);
        }
        files.sort();
        let read = |path: &str| texts.read(path);
        let read_other = |path: &str| read_text(&root.join(path));
        let visible = framework.read(
            paths.iter().map(String::as_str),
            files.iter().map(String::as_str),
            &read,
            &read_other,
        );
        let examples = Self::examples(&root, framework);
        let mut headers: HashMap<Box<str>, Vec<PathBuf>> = HashMap::new();
        let mut written: HashMap<Box<str>, (Box<str>, usize)> = HashMap::new();
        // Another version of a header, for an option that is off.
        let mut hidden: HashSet<Box<str>> = HashSet::new();
        for (number, inside) in visible.folders.iter().enumerate() {
            let start = format!("{inside}/");
            let first = files.partition_point(|path| **path < *start);
            let files = files[first..].iter();
            let files = files.take_while(|path| path.starts_with(&start));
            for file in files.filter(|path| is_header(path)) {
                let path = &file[start.len()..];
                let real = root.join(file);
                let text: Box<str> = real.to_string_lossy().into();
                let same = headers.entry(path.into()).or_default();
                if same.is_empty() {
                    let new = || (path.into(), number);
                    let known = written.entry(text).or_insert_with(new);
                    // The one that the examples write, or else the shortest one.
                    let rank = |path: &str| {
                        let count = examples
                            .paths
                            .get(path)
                            .map_or(0, |counts| counts.iter().sum());
                        (std::cmp::Reverse::<usize>(count), path.len())
                    };
                    if rank(path) < rank(&known.0) {
                        *known = new();
                    }
                } else if number >= visible.usual {
                    hidden.insert(text);
                }
                same.push(real);
            }
        }
        written.retain(|file, _| !hidden.contains(file));
        Self {
            name: framework.name,
            folders: visible
                .folders
                .iter()
                .map(|one| root.join(&**one))
                .collect(),
            headers,
            written,
            examples,
            of_files: visible
                .of_files
                .into_iter()
                .map(|(file, folders)| (file, folders.into_iter().collect()))
                .collect(),
            root,
        }
    }

    /// The examples show which header is the usual one, and which names people need.
    fn examples(root: &Path, framework: &Framework) -> Examples {
        let mut files = Vec::new();
        list(root, &root.join(framework.examples), &[], &mut files);
        files.retain(|path| path.ends_with(".c"));
        let read = in_parallel(&files, |path| {
            let code = fs::read(root.join(path)).unwrap_or_default();
            let source = Source::new(&code);
            let tokens = source.tokens();
            let words = tokens.iter().filter(|token| token.kind == TokenKind::Word);
            let words: HashSet<Box<str>> = words
                .map(|token| String::from_utf8_lossy(&source.text(token)).into())
                .collect();
            Ok((Includes::find(path, &code).list, words))
        });
        let mut found = Examples::default();
        for ((included, words), number) in read.unwrap_or_default().into_iter().zip(0..) {
            for one in &included {
                let counts = found.paths.entry(one.path.clone()).or_default();
                counts[usize::from(!one.is_local)] += 1;
            }
            found
                .files
                .push(included.into_iter().map(|one| one.path).collect());
            for word in words {
                found.names.entry(word).or_default().push(number);
            }
        }
        found
    }

    /// The headers that a path gives, in the order of the folders.
    pub fn headers(&self, path: &str) -> &[PathBuf] {
        self.headers.get(path).map_or(&[], Vec::as_slice)
    }

    /// All the paths that can be written: those of its headers, and those that the examples include.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        let own = self.written.values().map(|(path, _)| path);
        own.chain(self.examples.paths.keys()).map(|path| &**path)
    }

    /// How many files of the examples have a name.
    pub fn count_uses(&self, name: &str) -> usize {
        self.examples.names.get(name).map_or(0, Vec::len)
    }

    /// Among these files, how many write each path.
    pub fn paths_with(&self, name: &str) -> HashMap<&str, usize> {
        let mut found: HashMap<&str, usize> = HashMap::new();
        let files = self.examples.names.get(name).into_iter().flatten();
        for path in files.flat_map(|&file| &self.examples.files[file as usize]) {
            *found.entry(path).or_default() += 1;
        }
        found
    }

    /// How many files there are in the examples.
    pub fn count_examples(&self) -> usize {
        self.examples.files.len()
    }

    /// How to include a header, from its path on the disk. `asked` is the path that found it.
    pub fn written(&self, header: &str, asked: &str) -> Written {
        let own = self.written.get(header);
        let path: Box<str> = own.map_or_else(|| asked.into(), |(path, _)| path.clone());
        Written {
            counts: self.examples.paths.get(&path).copied().unwrap_or_default(),
            path,
        }
    }

    /// Whether the compiler finds a header, from its path on the disk, when it reads a file of the project. A header of
    /// the project can be read for any of its files.
    pub fn is_in_reach(&self, file: &str, header: &str) -> bool {
        let Some((_, folder)) = self.written.get(header) else {
            return true;
        };
        let has = |folders: &HashSet<usize>| folders.contains(folder);
        match self.of_files.get(file) {
            Some(folders) => has(folders),
            None => self.of_files.is_empty() || self.of_files.values().any(has),
        }
    }
}

/// What the build files of a project ask for, when it isn't in its folder.
pub fn of_build(texts: &BuildTexts, build: &Build, paths: &[String]) -> Option<Installed> {
    Installed::find(texts, build.framework?, build.compiler, paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAMEWORK: Framework = Framework {
        name: "Test",
        variable: "TEST_PATH",
        in_project: ("build/about.json", "test_path"),
        in_tools: ("list.json", "path"),
        usual: &["test", ".tools/*/test"],
        start: "start.cmake",
        useful: &["parts"],
        useless: &["test"],
        examples: "examples",
    };

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let name = format!("letoscope-framework-{}-{name}", std::process::id());
            let folder = Self(env::temp_dir().join(name));
            for (path, text) in files {
                let path = folder.0.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            folder
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn where_it_can_be() {
        let folder = Folder::new(
            "places",
            &[
                ("one/build/about.json", r#"{ "test_path": "/of/one" }"#),
                (
                    "tools/list.json",
                    r#"{"all": {"a": {"path": "/first"}, "b": {"path": "/second"}}}"#,
                ),
                ("home/.tools/v5.1/test/a", ""),
                ("home/.tools/v5.10/test/a", ""),
            ],
        );
        let at = |path: &str| folder.0.join(path);
        let find = |variable: Option<&str>| {
            let projects = ["none", "one"].map(str::to_owned);
            let texts = BuildTexts::new(&folder.0);
            places(
                &FRAMEWORK,
                (&projects, &texts),
                Some(&at("tools")),
                |name| match name {
                    "HOME" => Some(at("home")),
                    name => (name == "TEST_PATH").then(|| variable.map(PathBuf::from))?,
                },
            )
        };
        let rest = ["/first", "/second"].map(PathBuf::from).into_iter();
        // The newest version first.
        let usual = [
            "home/test",
            "home/.tools/v5.10/test",
            "home/.tools/v5.1/test",
        ];
        let rest = rest.chain(usual.map(at));
        let expected = |start: &[&str]| -> Vec<PathBuf> {
            start
                .iter()
                .map(PathBuf::from)
                .chain(rest.clone())
                .collect()
        };
        assert_eq!(find(None), expected(&["/of/one"]));
        assert_eq!(find(Some("/given")), expected(&["/of/one", "/given"]));
    }

    #[test]
    fn what_the_examples_do() {
        let folder = Folder::new(
            "examples",
            &[
                ("examples/a/main.c", "#include \"a.h\"\nint a = SIZE;\n"),
                (
                    "examples/b/main.c",
                    "#include <a.h>\n#include \"b.h\"\nint b = SIZE;\n",
                ),
                ("examples/b/other.c", "#include \"a.h\"\n// SIZE\n"),
                ("examples/b/other.h", "#include \"a.h\"\n"),
            ],
        );
        let installed = Installed {
            examples: Installed::examples(&folder.0, &FRAMEWORK),
            ..Installed::default()
        };
        let written = installed.written("/a.h", "a.h");
        assert_eq!((&*written.path, written.counts), ("a.h", [2, 1]));
        assert_eq!(
            (installed.count_uses("SIZE"), installed.count_examples()),
            (2, 3)
        );
        let paths = installed.paths_with("SIZE");
        assert_eq!((paths["a.h"], paths["b.h"]), (2, 1));
    }
}
