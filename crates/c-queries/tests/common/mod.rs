//! Small projects written in one text: `^` is just before the cursor, and `[[...]]` are the places that must be found.

// Each file of tests uses only a part of it.
#![allow(dead_code)]

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use c_linker::{FileContent, GivenBuild, Project};
use c_parser::{BuildWhen, IncludedFiles, Includes, Macros, SearchFolder, SearchPath, Source};
use c_queries::{
    Cache, Calls, Code, Definitions, FileCalls, FileUses, Framework, Hover, Signature, System,
};

/// A file without its marks.
pub struct File {
    pub path: String,
    pub code: String,
    pub cursor: Option<usize>,
    pub expected: Vec<Range<usize>>,
}

pub fn read(text: &str) -> Vec<File> {
    let files = text.trim().split("// file: ").skip(1);
    let files = files.map(|text| {
        let (path, marked) = text.split_once('\n').unwrap();
        let (mut code, mut cursor, mut expected) = (String::new(), None, Vec::new());
        let mut start = 0;
        let mut rest = marked;
        while let Some(one) = rest.chars().next() {
            let mark = ["^", "[[", "]]"]
                .into_iter()
                .find(|mark| rest.starts_with(mark));
            match mark {
                Some("^") => cursor = Some(code.len()),
                Some("[[") => start = code.len(),
                Some(_) => expected.push(start..code.len()),
                None => code.push(one),
            }
            rest = &rest[mark.map_or(one.len_utf8(), str::len)..];
        }
        File {
            path: path.to_owned(),
            code,
            cursor,
            expected,
        }
    });
    files.collect()
}

fn project<'f>(files: impl Iterator<Item = (&'f str, &'f str)>, folders: &[&str]) -> Project {
    let files: Vec<_> = files.collect();
    let mut included = IncludedFiles::default();
    for (path, code) in &files {
        included.add(path, code.as_bytes());
    }
    let headers = included.headers(files.iter().map(|(path, _)| path.to_string()));
    let mut macros = Macros::default();
    for (path, code) in &files {
        if headers.iter().any(|header| header == path) {
            macros.add(path, &Source::of_file(path, code.as_bytes()));
        }
    }
    // The compiler of the computer only looks in one folder.
    let main = files.iter().find(|(path, _)| *path == MAIN);
    let ways: Vec<_> = files
        .iter()
        .filter(|(path, _)| path.ends_with(".c") && *path != MAIN && !folders.is_empty())
        .map(|(path, code)| {
            let folders = folders.iter().map(|path| SearchFolder {
                path: (*path).into(),
                when: BuildWhen::Always,
                is_quoted: false,
            });
            let way = SearchPath {
                folders: folders.collect(),
                ..SearchPath::default()
            };
            (Includes::find(path, code.as_bytes()), vec![way])
        })
        .collect();
    let main = main.map(|(path, code)| {
        let folder = SearchFolder {
            path: SYSTEM.trim_end_matches('/').into(),
            when: BuildWhen::Always,
            is_quoted: false,
        };
        let way = SearchPath {
            folders: [folder].into(),
            ..SearchPath::default()
        };
        (Includes::find(path, code.as_bytes()), vec![way])
    });
    macros.set_search_paths(main.into_iter().chain(ways));
    let contents = files.iter().map(|(path, code)| {
        FileContent::read(path, &Source::of_file(path, code.as_bytes()), &macros)
    });
    let contents = contents.collect();
    Project::new(macros, contents)
}

const MAIN: &str = "/main.c";
const SYSTEM: &str = "/usr/include/";

/// What is read of some files. Those in `/usr/include/` are the headers of the system.
pub struct World {
    project: Project,
    system: Project,
    headers: HashMap<Box<str>, Box<str>>,
    /// Those that the project doesn't include.
    pub installed: Vec<Box<str>>,
    texts: HashMap<String, Arc<[u8]>>,
    /// The build that is selected.
    pub build: Option<Arc<GivenBuild>>,
    cache: Cache,
}

impl World {
    pub fn new(files: &[File]) -> Self {
        Self::with_folders(files, &[])
    }

    /// `folders` are those of `-I`.
    pub fn with_folders(files: &[File], folders: &[&str]) -> Self {
        let is_system = |file: &&File| file.path.starts_with(SYSTEM);
        let system: Vec<&File> = files.iter().filter(is_system).collect();
        let names = system.iter().map(|file| &file.path[SYSTEM.len()..]);
        let main: String = names
            .clone()
            .map(|name| format!("#include <{name}>\n"))
            .collect();
        let headers = names.map(|name| (name.into(), format!("{SYSTEM}{name}").into()));
        let own = |file: &File| (file.path.clone(), file.code.as_bytes().into());
        let others = system.iter().map(|file| (&*file.path, &*file.code));
        let inside = files.iter().filter(|file| !is_system(file));
        Self {
            headers: headers.collect(),
            installed: Vec::new(),
            project: project(inside.map(|file| (&*file.path, &*file.code)), folders),
            system: project(others.chain([(MAIN, &*main)]), &[]),
            texts: files.iter().map(own).collect(),
            build: None,
            cache: Cache::default(),
        }
    }

    pub fn ask<T>(&self, question: impl FnOnce(&Code) -> T) -> T {
        self.ask_with(None, question)
    }

    /// The headers of the system are then the ones of a framework.
    pub fn ask_with<T>(
        &self,
        framework: Option<&(dyn Framework + Sync)>,
        question: impl FnOnce(&Code) -> T,
    ) -> T {
        let read = |path: &str| self.texts.get(path).cloned();
        question(&Code {
            project: &self.project,
            system: Some(System {
                installed: &self.installed,
                framework,
                project: &self.system,
                main: MAIN,
                headers: &self.headers,
            }),
            read: &read,
            build: self.build.as_ref(),
            cache: Some(&self.cache),
        })
    }

    pub fn definition(&self, path: &str, offset: usize) -> Option<Definitions> {
        self.ask(|code| c_queries::definition(code, path, self.texts.get(path)?, offset))
    }

    pub fn declaration(&self, path: &str, offset: usize) -> Option<Definitions> {
        self.ask(|code| c_queries::declaration(code, path, self.texts.get(path)?, offset))
    }

    pub fn calls(&self, path: &str, offset: usize) -> Option<Calls> {
        self.ask(|code| c_queries::calls(code, path, self.texts.get(path)?, offset))
    }

    pub fn callers(&self, path: &str, offset: usize) -> Option<Vec<FileCalls>> {
        self.ask(|code| {
            let search = c_queries::callers(code, path, self.texts.get(path)?, offset)?;
            Some(
                (0..search.count())
                    .map(|number| search.in_file(number))
                    .collect(),
            )
        })
    }

    pub fn signatures(&self, path: &str, offset: usize) -> Option<Vec<Signature>> {
        self.ask(|code| c_queries::signatures(code, path, self.texts.get(path)?, offset))
    }

    pub fn hover(&self, path: &str, offset: usize) -> Option<Hover> {
        self.ask(|code| c_queries::hover(code, path, self.texts.get(path)?, offset))
    }

    /// All the files that are searched.
    pub fn uses(&self, path: &str, offset: usize) -> Option<Vec<(String, FileUses)>> {
        self.ask(|code| {
            let search = c_queries::uses(code, path, self.texts.get(path)?, offset)?;
            let files = (0..search.count()).map(|number| search.in_file(number));
            Some(
                files
                    .map(|(path, found)| (path.to_owned(), found))
                    .collect(),
            )
        })
    }
}

/// The file that has the cursor, and where it is.
pub fn cursor(files: &[File]) -> (&File, usize) {
    let mut files = files.iter();
    let found = files.find_map(|file| Some((file, file.cursor?)));
    found.expect("a file has the cursor")
}

/// The places that must be found, in order.
pub fn expected(files: &[File]) -> Vec<(String, Range<usize>)> {
    let places = files.iter().flat_map(|file| {
        let places = file.expected.iter();
        places.map(|word| (file.path.clone(), word.clone()))
    });
    in_order(places)
}

pub fn in_order(
    places: impl Iterator<Item = (String, Range<usize>)>,
) -> Vec<(String, Range<usize>)> {
    let mut places: Vec<_> = places.collect();
    places.sort_by_key(|(path, word)| (path.clone(), word.start));
    places
}
