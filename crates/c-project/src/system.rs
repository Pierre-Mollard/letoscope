//! The headers of the system: those of the compiler and of the C library, such as `stdio.h`. They are read in a project
//! of their own, so that they never mix with the one of the user.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use c_linker::{FileContent, FileId, Project};
use c_parser::{Directives, Includes, Macros, SearchFolder, SearchPath, Source, saved_struct};

use super::in_parallel;
use super::selected::cleaned;

/// The headers that a project needs from the system.
pub struct System {
    /// Their paths start with `/`. It also has [`System::MAIN`].
    pub project: Project,
    /// The file of each `#include` that comes from the system.
    pub headers: HashMap<Box<str>, Box<str>>,
    /// All the headers that were searched, with those that are not there.
    asked: BTreeSet<Box<str>>,
    pub folders: SystemFolders,
}

/// The headers of a file that can come from the system.
fn needed(project: &Project, file: FileId) -> impl Iterator<Item = &str> {
    let includes = project.file(file).includes().iter();
    let needed = includes.filter(|include| {
        include.is_from_system() || project.headers().with_same_name(include).is_empty()
    });
    needed.map(|include| &*include.path)
}

/// Where a compiler looks for the headers, in order. Nothing is run: these are the usual places.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SystemFolders {
    /// Those of the compiler and of the C library.
    of_compiler: Vec<PathBuf>,
    /// The folders that the user gives, then those of the commands of a build, outside the project. They come before the
    /// compiler.
    others: Vec<PathBuf>,
    /// The folders of the project where a build can write headers. They come last, and only for a header that isn't one of the
    /// project.
    made: Vec<PathBuf>,
    /// The folder of the project. Empty when there is no such folder.
    root: PathBuf,
    /// All their headers, once somebody asks for them.
    headers: Arc<Listed>,
}

#[derive(Debug, Default)]
struct Listed(OnceLock<Vec<Box<str>>>);

impl PartialEq for Listed {
    /// They come from the folders.
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The folders inside a folder, the ones of the newest version first: `14.2.0` before `9.3.0`.
pub fn inside(folder: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut found: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
    found.retain(|path| path.is_dir());
    let version = |path: &PathBuf| {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let numbers = name.split(|one: char| !one.is_ascii_digit());
        let numbers: Vec<u64> = numbers.filter_map(|number| number.parse().ok()).collect();
        (numbers, name)
    };
    found.sort_by_key(|path| std::cmp::Reverse(version(path)));
    found
}

/// What an index has of the [`SystemFolders`].
#[derive(Debug, Default)]
pub struct SavedFolders {
    of_compiler: Vec<String>,
    others: Vec<String>,
    made: Vec<String>,
    root: String,
}

saved_struct!(SavedFolders {
    of_compiler,
    others,
    made,
    root
});

impl From<Vec<PathBuf>> for SystemFolders {
    fn from(of_compiler: Vec<PathBuf>) -> Self {
        Self {
            of_compiler,
            ..Self::default()
        }
    }
}

impl SystemFolders {
    /// Those of the compiler of this computer.
    pub fn new() -> Self {
        Self::under(Path::new("/"), env::consts::ARCH)
    }

    /// Those of an older reading. `None` when one of them is not there any more.
    pub fn saved(folders: &SavedFolders) -> Option<Self> {
        let list = |folders: &[String]| -> Option<Vec<PathBuf>> {
            let folders: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
            folders
                .iter()
                .all(|folder| folder.is_dir())
                .then_some(folders)
        };
        Some(Self {
            of_compiler: list(&folders.of_compiler)?,
            others: list(&folders.others)?,
            made: list(&folders.made)?,
            root: PathBuf::from(&folders.root),
            ..Self::default()
        })
    }

    /// The folders that the user gives come first. Those that are not there are left out.
    pub fn with_given(mut self, given: &[PathBuf]) -> Self {
        let given = given.iter().filter(|folder| folder.is_dir());
        self.others.splice(0..0, given.cloned());
        self
    }

    /// See [`SystemFolders`]: the folders of the commands of a build, outside the project and inside it.
    pub fn with_commands(mut self, outside: &[PathBuf], inside: &[PathBuf], root: &Path) -> Self {
        self.others.extend_from_slice(outside);
        self.made = inside.to_vec();
        self.root = root.to_owned();
        self
    }

    /// With the headers of another compiler: `/opt/gcc-arm/bin/arm-none-eabi-gcc`. `system` is its `--sysroot`. Nothing changes
    /// when its headers are not found.
    pub fn of_compiler_at(self, compiler: &Path, system: Option<&Path>) -> Self {
        let name = compiler.file_name().unwrap_or_default().to_string_lossy();
        let mut folders = Vec::new();
        // The place of a program that is only a name isn't known.
        if let Some(root) = compiler.parent().and_then(Path::parent) {
            // `arm-none-eabi-gcc-14`
            let of_name = inside(&root.join("lib/gcc")).into_iter().find(|one| {
                let own = one.file_name().unwrap_or_default().to_string_lossy();
                name.starts_with(&*own) || matches!(&*name, "gcc" | "cc")
            });
            if let Some(own) = of_name {
                let version = inside(&own).into_iter().next();
                folders.extend(version.map(|version| version.join("include")));
                let library = root.join(own.file_name().unwrap_or_default());
                folders.push(library.join("sys-include"));
                folders.push(library.join("include"));
                folders.push(library.join("sysroot/usr/include"));
            }
            let clang = inside(&root.join("lib/clang")).into_iter().next();
            folders.extend(clang.map(|version| version.join("include")));
        }
        folders.extend(system.map(|system| system.join("usr/include")));
        folders.retain(|folder| folder.is_dir());
        if folders.is_empty() {
            return self;
        }
        // One for this computer uses the same C library.
        let has_library = |folder: &PathBuf| folder.join("stdio.h").is_file();
        if !folders.iter().any(has_library) {
            folders.extend(self.of_compiler);
        }
        Self {
            of_compiler: folders,
            ..self
        }
    }

    /// The path in the project of a header that its build made. `None` for another one.
    pub fn made(&self, header: &str) -> Option<String> {
        let header = Path::new(header);
        let is_made = self.made.iter().any(|folder| header.starts_with(folder));
        let inside = header.strip_prefix(&self.root).ok().filter(|_| is_made)?;
        inside.to_str().map(str::to_owned)
    }

    /// How to write the `#include` of each header of the compiler and of the C library. Those that are only a part of
    /// another one, such as `bits/types.h`, are left out.
    pub fn installed_headers(&self) -> &[Box<str>] {
        /// `linux/usb/ch9.h`
        const DEEPEST: usize = 3;
        self.headers.0.get_or_init(|| {
            let mut found: BTreeSet<Box<str>> = BTreeSet::new();
            for root in &self.of_compiler {
                let mut left = vec![(root.clone(), String::new(), 0)];
                while let Some((folder, start, depth)) = left.pop() {
                    for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
                        let name = entry.file_name();
                        let Some(name) = name.to_str().filter(|name| !name.starts_with('_')) else {
                            continue;
                        };
                        if name.ends_with(".h") {
                            found.insert(format!("{start}{name}").into());
                            continue;
                        }
                        let path = entry.path();
                        let is_part = ["bits", "gnu", "c++"].contains(&name) || name.contains('.');
                        let is_root = self.of_compiler.contains(&path);
                        if depth < DEEPEST && !is_part && !is_root && path.is_dir() {
                            left.push((path, format!("{start}{name}/"), depth + 1));
                        }
                    }
                }
            }
            found.into_iter().collect()
        })
    }

    /// What [`SystemFolders::saved`] needs. `None` when it can't be used.
    pub fn to_save(&self) -> Option<SavedFolders> {
        let list = |folders: &[PathBuf]| -> Option<Vec<String>> {
            let folders = folders.iter().map(|folder| folder.to_str());
            folders.map(|folder| folder.map(str::to_owned)).collect()
        };
        Some(SavedFolders {
            of_compiler: list(&self.of_compiler)?,
            others: list(&self.others)?,
            made: list(&self.made)?,
            root: self.root.to_str()?.to_owned(),
        })
    }

    fn under(root: &Path, processor: &str) -> Self {
        let own = |path: &PathBuf| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with(processor)
        };
        let compilers = ["usr/lib/gcc", "usr/lib64/gcc"].map(|path| inside(&root.join(path)));
        let compilers = compilers.into_iter().flatten().filter(own);
        let gcc = compilers
            .flat_map(|one| inside(&one))
            .map(|one| one.join("include"));
        let clang = ["usr/lib/clang", "usr/lib64/clang"].map(|path| inside(&root.join(path)));
        let llvm = inside(&root.join("usr/lib")).into_iter();
        let llvm = llvm.flat_map(|one| inside(&one.join("lib/clang")));
        let clang = clang
            .into_iter()
            .flatten()
            .chain(llvm)
            .map(|one| one.join("include"));
        let mut compilers = gcc.chain(clang);
        let compiler = compilers.find(|folder| folder.join("stddef.h").is_file());
        let library = inside(&root.join("usr/include")).into_iter();
        // Debian: `usr/include/x86_64-linux-gnu`.
        let library = library.filter(|path| own(path) && path.join("bits").is_dir());
        let mut folders: Vec<PathBuf> = compiler.into_iter().collect();
        folders.push(root.join("usr/local/include"));
        folders.extend(library);
        folders.push(root.join("usr/include"));
        folders.retain(|folder| folder.is_dir());
        folders.into()
    }

    /// The first header with this path. `is_ours` says whether a file is one of the project.
    fn find(&self, path: &str, is_ours: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
        let found = self.find_all(path).next();
        found.or_else(|| self.find_made(path, is_ours))
    }

    /// One that a build made. `None` when two builds made it differently: nothing says which one is the good one.
    fn find_made(&self, path: &str, is_ours: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
        let files = self.made.iter().map(|folder| cleaned(&folder.join(path)));
        let mut files = files.filter(|file| file.is_file() && !is_ours(file));
        let first = files.next()?;
        let mut others = files.filter(|file| *file != first).peekable();
        if others.peek().is_some() {
            let text = fs::read(&first).ok()?;
            let is_same = |file: PathBuf| fs::read(file).is_ok_and(|other| other == text);
            return others.all(is_same).then_some(first);
        }
        Some(first)
    }

    /// Those that a header can include with this path. In the folders of the compiler, all of them:
    /// `#include_next` takes the second one.
    fn find_all(&self, path: &str) -> impl Iterator<Item = PathBuf> {
        let files = self.others.iter().chain(&self.of_compiler);
        let files = files.map(move |folder| folder.join(path));
        files.filter(|file| file.is_file())
    }

    /// All the folders, in order.
    fn all(&self) -> impl Iterator<Item = &PathBuf> {
        let ours = self.others.iter().chain(&self.of_compiler);
        ours.chain(&self.made)
    }
}

/// Says something of a file of the disk.
type IsOne<'f> = &'f dyn Fn(&Path) -> bool;

/// Whether a file of the disk is one of a project, that is read with it.
fn is_ours(project: &Project, root: &Path) -> impl Fn(&Path) -> bool {
    move |file| file_of(project, root, file).is_some()
}

/// The same for the files that people wrote: the compiler can be in the folder of the project too.
fn is_written(project: &Project, root: &Path) -> impl Fn(&Path) -> bool {
    move |file| file_of(project, root, file).is_some_and(|file| !project.is_second(file))
}

fn file_of(project: &Project, root: &Path, file: &Path) -> Option<FileId> {
    let inside = file.strip_prefix(root).ok().and_then(Path::to_str);
    // Without a folder, each path starts with it.
    let inside = inside.filter(|_| !root.as_os_str().is_empty());
    project.find_file(inside?)
}

impl System {
    /// A file that includes all the headers: it sees what a file of the user can see.
    pub const MAIN: &str = "/letoscope.c";

    /// Whether one of its headers gives a name.
    pub fn has(&self, name: &str) -> bool {
        let name = self.project.find_name(name);
        name.is_some_and(|name| !self.project.declared_as(name).is_empty())
    }

    /// Reads the headers that a project includes and doesn't have.
    pub fn read(project: &Project, folders: SystemFolders) -> io::Result<Self> {
        // The same paths are in thousands of files.
        let mut is_missing: HashMap<&str, bool> = HashMap::new();
        let mut asked: BTreeSet<Box<str>> = BTreeSet::new();
        for include in project
            .files()
            .flat_map(|file| project.file(file).includes())
        {
            let headers = project.headers();
            let has_none = || {
                let same_name = headers.with_same_name(include);
                let mut paths = same_name.iter().map(|&header| headers.path(header));
                paths.all(|path| headers.is_second(path))
            };
            let is_missing = is_missing.entry(&include.path);
            if include.is_from_system() || *is_missing.or_insert_with(has_none) {
                asked.insert(include.path.clone());
            }
        }
        let root = folders.root.clone();
        let (is_ours, is_written) = (is_ours(project, &root), is_written(project, &root));
        Self::of_headers(asked, folders, (&is_ours, &is_written))
    }

    /// The same after a change.
    pub fn read_again(&self, project: &Project) -> io::Result<Self> {
        Self::read(project, self.folders.clone())
    }

    /// Whether a file needs another header, that is there: they have to be read again.
    pub fn needs_more(&self, project: &Project, path: &str) -> bool {
        self.needs_more_for(project, project.find_file(path))
    }

    /// The same for any file.
    pub fn needs_other(&self, project: &Project) -> bool {
        self.needs_more_for(project, project.files())
    }

    fn needs_more_for(&self, project: &Project, files: impl IntoIterator<Item = FileId>) -> bool {
        let needed = files.into_iter().flat_map(|file| needed(project, file));
        let is_known =
            |header: &&str| self.headers.contains_key(*header) || self.asked.contains(*header);
        let mut others = needed.filter(|header| !is_known(header));
        others.any(|header| {
            self.folders
                .find(header, &is_ours(project, &self.folders.root))
                .is_some()
        })
    }

    fn of_headers(
        asked: BTreeSet<Box<str>>,
        folders: SystemFolders,
        (is_ours, is_written): (IsOne, IsOne),
    ) -> io::Result<Self> {
        let mut headers = HashMap::new();
        let mut main = String::new();
        let mut known: HashSet<PathBuf> = HashSet::new();
        let mut left: Vec<PathBuf> = Vec::new();
        for path in &asked {
            if let Some(file) = folders.find(path, is_ours) {
                main += &format!("#include <{path}>\n");
                let text: Box<str> = file.to_string_lossy().into();
                headers.insert(path.clone(), text);
                left.push(file);
            }
        }
        // The headers that they include, and so on.
        let mut texts: Vec<(String, Vec<u8>)> = Vec::new();
        while let Some(file) = left.pop() {
            // One that the build made can include those of the project, that are already there.
            if !known.insert(file.clone()) || is_written(&file) {
                continue;
            }
            let Ok(code) = fs::read(&file) else {
                continue;
            };
            let path = file.to_string_lossy().into_owned();
            let source = Source::new(&code);
            let directives = Directives::read(&source, &source.tokens());
            for include in Includes::read(&path, &source, &directives).list {
                let own = file.parent().map(|folder| folder.join(&*include.path));
                match own.filter(|own| include.is_local && own.is_file()) {
                    Some(own) => left.push(cleaned(&own)),
                    None => {
                        let before = left.len();
                        left.extend(folders.find_all(&include.path));
                        if left.len() == before {
                            left.extend(folders.find_made(&include.path, is_ours));
                        }
                    }
                }
            }
            texts.push((path, code));
        }
        texts.sort();
        texts.push((Self::MAIN.to_owned(), main.into_bytes()));
        let is_header = |(path, _): &&(String, Vec<u8>)| path != Self::MAIN;
        let read: Vec<_> = texts.iter().filter(is_header).collect();
        let found = in_parallel(&read, |(path, code)| {
            let mut macros = Macros::default();
            macros.add(path, &Source::new(code));
            Ok(macros)
        });
        let mut macros = Macros::default();
        for found in found? {
            macros.join(found);
        }
        let folder = |folder: &PathBuf| SearchFolder {
            path: folder.to_string_lossy().into(),
            when: c_parser::BuildWhen::Always,
            is_quoted: false,
        };
        let way = SearchPath {
            folders: folders.all().map(folder).collect(),
            ..SearchPath::default()
        };
        let main = Includes::find(Self::MAIN, &texts[texts.len() - 1].1);
        macros.set_search_paths([(main, vec![way])]);
        let contents = in_parallel(&texts, |(path, code)| {
            Ok(FileContent::read(path, &Source::new(code), &macros))
        });
        Ok(Self {
            project: Project::new(macros, contents?),
            headers,
            asked,
            folders,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let name = format!("letoscope-system-{}-{name}", std::process::id());
            let folder = Self(env::temp_dir().join(name));
            for (path, text) in files {
                let path = folder.0.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            folder
        }

        fn inside(&self, folders: &SystemFolders) -> Vec<String> {
            let paths = folders.of_compiler.iter();
            let paths = paths.map(|path| path.strip_prefix(&self.0).unwrap());
            paths.map(|path| path.to_str().unwrap().into()).collect()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn folders_of_the_computer() {
        let files = [
            "usr/lib/gcc/arm-none-eabi/14/include/stddef.h",
            "usr/lib/gcc/x86_64-linux-gnu/9/include/stddef.h",
            "usr/lib/gcc/x86_64-linux-gnu/13/include/stddef.h",
            // Only its programs are there.
            "usr/lib/gcc/x86_64-linux-gnu/14/cc1",
            "usr/lib/clang/18/include/stddef.h",
            "usr/include/stdio.h",
            "usr/include/x86_64-linux-gnu/bits/types.h",
            "usr/include/x86_64-linux-gnu-other/a.h",
        ];
        let folder = Folder::new("computer", &files.map(|path| (path, "")));
        let found = SystemFolders::under(&folder.0, "x86_64");
        let expected = [
            "usr/lib/gcc/x86_64-linux-gnu/13/include",
            "usr/include/x86_64-linux-gnu",
            "usr/include",
        ];
        assert_eq!(folder.inside(&found), expected);
        // Without GCC.
        let folder = Folder::new(
            "clang",
            &files[4..]
                .iter()
                .map(|path| (*path, ""))
                .collect::<Vec<_>>(),
        );
        let found = SystemFolders::under(&folder.0, "x86_64");
        assert_eq!(folder.inside(&found)[0], "usr/lib/clang/18/include");
        let nothing = SystemFolders::under(&folder.0.join("nothing"), "x86_64");
        assert!(nothing.of_compiler.is_empty());
    }

    fn project(files: &[(&str, &str)]) -> Project {
        let mut macros = Macros::default();
        for (path, code) in files.iter().filter(|(path, _)| path.ends_with(".h")) {
            macros.add(path, &Source::new(code.as_bytes()));
        }
        let read = files
            .iter()
            .map(|(path, code)| FileContent::read(path, &Source::new(code.as_bytes()), &macros));
        let contents = read.collect();
        Project::new(macros, contents)
    }

    #[test]
    fn headers_that_are_needed() {
        let files = [
            (
                "first/limits.h",
                "#include_next <limits.h>\n#define FIRST\n",
            ),
            ("second/limits.h", "#define SECOND\n"),
            (
                "second/stdio.h",
                "#include <bits/types.h>\n#include \"near.h\"\nint printf();\n",
            ),
            ("second/bits/types.h", "typedef int own_t;\n"),
            ("second/near.h", ""),
            ("second/own.h", ""),
            ("second/unused.h", ""),
            ("second/later.h", ""),
        ];
        let folder = Folder::new("headers", &files);
        let folders = vec![folder.0.join("first"), folder.0.join("second")].into();
        let code =
            "#include <stdio.h>\n#include <limits.h>\n#include <own.h>\n#include <missing.h>\n";
        let before = project(&[("a.c", code), ("own.h", "")]);
        let system = System::read(&before, folders).unwrap();
        let mut names: Vec<_> = system.headers.keys().map(|name| &**name).collect();
        names.sort();
        assert_eq!(names, ["limits.h", "stdio.h"]);
        let files = system
            .project
            .files()
            .map(|file| system.project.file(file).path());
        let files = files.filter_map(|path| Path::new(path).strip_prefix(&folder.0).ok()?.to_str());
        let mut files: Vec<_> = files.collect();
        files.sort();
        let expected = [
            "first/limits.h",
            "second/bits/types.h",
            "second/limits.h",
            "second/near.h",
            "second/stdio.h",
        ];
        assert_eq!(files, expected);
        // After a change.
        assert!(!system.needs_more(&before, "a.c"));
        let code = format!("{code}#include <not_there.h>\n");
        assert!(!system.needs_more(&project(&[("a.c", &code), ("own.h", "")]), "a.c"));
        let after = project(&[("a.c", &format!("{code}#include <later.h>\n"))]);
        assert!(system.needs_more(&after, "a.c"));
        let system = system.read_again(&after).unwrap();
        assert!(system.headers.contains_key("later.h") && !system.needs_more(&after, "a.c"));
    }

    #[test]
    fn nothing_from_the_system() {
        let project = project(&[("a.c", "int a;\n")]);
        let system = System::read(&project, SystemFolders::default()).unwrap();
        assert!(system.headers.is_empty());
    }
}
