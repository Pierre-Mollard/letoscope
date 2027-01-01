//! The files of a project on the disk. All of them are read: nothing says that a file is not a part of it. But what a build
//! made, or what the people don't keep with the project, only answers when nothing else does.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use build_files::Made;

#[path = "ignored.rs"]
mod ignored;

use ignored::Rules;

/// All the files of a project, from its folder, in order.
#[derive(Debug, Default)]
pub struct Listed {
    /// Those that come first. In doubt, a file is here.
    pub first: Vec<String>,
    /// Those that a build made, and those that a `.gitignore` names, such as a downloaded library.
    pub second: Vec<String>,
    /// The ones of `second` that a build tool says that it made.
    pub made: Made,
    pub folders: Vec<Folder>,
}

/// A folder of a project, as it was when its files were listed.
#[derive(Clone, Debug)]
pub struct Folder {
    /// On the disk, then from the one of the project, with its `/`.
    pub path: PathBuf,
    pub inside: String,
    /// Before it was read: see [`date_of`].
    pub date: Option<SystemTime>,
    /// What [`Names`] gives.
    pub names: u64,
}

/// The names of what is in a folder, in any order, as a number. Those that a build or an editor makes again all the time don't
/// count.
#[derive(Default)]
pub struct Names(u64);

impl Names {
    pub fn add(&mut self, name: &str) {
        if !is_passing(name) {
            let mut hasher = DefaultHasher::new();
            name.hash(&mut hasher);
            self.0 = self.0.wrapping_add(hasher.finish());
        }
    }

    pub fn end(self) -> u64 {
        self.0
    }
}

/// Whether nobody asks for a file: an object, or what an editor writes beside a file while it is open.
fn is_passing(path: &str) -> bool {
    const ENDS: [&str; 10] = [
        "o", "obj", "lo", "ko", "d", "cmd", "gcno", "gcda", "swp", "swx",
    ];
    let end = path.rsplit_once('.').map(|(_, end)| end);
    path.ends_with('~') || end.is_some_and(|end| ENDS.contains(&end))
}

/// When a file was added to a folder or removed from it for the last time. A file that is written in the usual way, next to the
/// old one and then in its place, counts too.
pub fn date_of(folder: &Path) -> Option<SystemTime> {
    fs::metadata(folder).and_then(|found| found.modified()).ok()
}

/// What is found while the folders are read.
struct Walk {
    listed: Listed,
    /// The files that are left out, and all the other ones.
    ignored: Vec<String>,
    all: Vec<String>,
    /// What is in the folder of the project.
    top: HashSet<OsString>,
    /// The folders that have most of it: they can be a copy of the project.
    copies: Vec<String>,
}

/// A copy is not deeper than this.
const DEEPEST_COPY: usize = 4;

/// All the files that are on the disk.
pub fn of_project(folder: &Path) -> io::Result<Listed> {
    let top = fs::read_dir(folder)?.flatten();
    let mut walk = Walk {
        listed: Listed::default(),
        ignored: Vec::new(),
        all: Vec::new(),
        top: top.map(|entry| entry.file_name()).collect(),
        copies: Vec::new(),
    };
    walk.read(folder, "", None, false);
    walk.end(folder)
}

impl Walk {
    /// A folder that can't be read has nothing. `inside` is its path in the project, with its `/`.
    fn read(&mut self, root: &Path, inside: &str, rules: Option<Rc<Rules>>, is_ignored: bool) {
        let folder = root.join(inside);
        // Before it is read: a file that is added in the meantime gives it another date.
        let date = date_of(&folder);
        let Ok(entries) = fs::read_dir(&folder) else {
            return;
        };
        let (mut files, mut folders, mut common) = (Vec::new(), Vec::new(), 0);
        let mut names = Names::default();
        let (mut has_rules, mut is_apart) = (false, false);
        for entry in entries.flatten() {
            let (own, Ok(kind)) = (entry.file_name(), entry.file_type()) else {
                continue;
            };
            common += usize::from(self.top.contains(&own));
            let name = own.to_string_lossy();
            names.add(&name);
            if name == ".git" {
                is_apart = true;
            } else if kind.is_dir() {
                folders.push(format!("{inside}{name}"));
            } else if kind.is_file() {
                has_rules |= name == ".gitignore";
                files.push(format!("{inside}{name}"));
            }
        }
        self.listed.folders.push(Folder {
            path: folder.clone(),
            inside: inside.to_owned(),
            date,
            names: names.end(),
        });
        let depth = inside.matches('/').count();
        if (1..=DEEPEST_COPY).contains(&depth) && common >= 2 && common * 2 >= self.top.len() {
            self.copies.push(inside.to_owned());
        }
        // Another project: what is around it says nothing of its files.
        let around = rules.filter(|_| !is_apart);
        let rules = match has_rules && !is_ignored {
            true => {
                let text = fs::read(folder.join(".gitignore")).unwrap_or_default();
                let text = String::from_utf8_lossy(&text);
                Some(Rc::new(Rules::read(inside, &text, around)))
            }
            false => around,
        };
        let is_left_out = |path: &str, is_folder: bool| {
            let rules = rules.as_ref();
            is_ignored || rules.is_some_and(|rules| rules.leave_out(path, is_folder))
        };
        for path in files {
            if is_left_out(&path, false) {
                self.ignored.push(path.clone());
            }
            self.all.push(path);
        }
        for path in folders {
            let is_ignored = is_left_out(&path, true);
            self.read(root, &format!("{path}/"), rules.clone(), is_ignored);
        }
    }

    fn end(mut self, folder: &Path) -> io::Result<Listed> {
        self.all.sort();
        let copies = self.copies.iter();
        let copies: Vec<&String> = copies
            .filter(|copy| is_copy(folder, &self.all, copy))
            .collect();
        if !copies.is_empty() {
            let is_kept = |path: &str| !copies.iter().any(|copy| path.starts_with(&**copy));
            self.all.retain(|path| is_kept(path));
            self.listed.folders.retain(|one| is_kept(&one.inside));
        }
        let read = |path: &str| {
            let bytes = fs::read(folder.join(path)).ok()?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        };
        let made = Made::find(&self.all, &read);
        let ignored: HashSet<&str> = self.ignored.iter().map(String::as_str).collect();
        let (second, mut first): (Vec<_>, Vec<_>) = self
            .all
            .into_iter()
            .partition(|path| made.has(path) || ignored.contains(&**path));
        let repeated = repeated(folder, &first, &second, &made);
        let is_kept = |path: &String| !repeated.contains(path) && !is_passing(path);
        first.retain(is_kept);
        let second = second.into_iter().filter(is_kept).collect();
        Ok(Listed {
            first,
            second,
            made,
            folders: self.listed.folders,
        })
    }
}

/// Whether a folder is a copy of the project, such as another version that somebody works on: most of its C files are also at
/// the same place from the folder of the project, with the same size.
fn is_copy(root: &Path, paths: &[String], copy: &str) -> bool {
    const LEAST: usize = 5;
    let start = paths.partition_point(|path| &**path < copy);
    let inside = paths[start..].iter();
    let inside = inside.take_while(|path| path.starts_with(copy));
    let inside = inside.filter(|path| path.ends_with(".c") || path.ends_with(".h"));
    let (mut count, mut same) = (0, 0);
    let size = |path: &str| fs::metadata(root.join(path)).map(|found| found.len()).ok();
    for path in inside {
        count += 1;
        let first = &path[copy.len()..];
        let is_there = paths.binary_search_by(|one| (**one).cmp(first)).is_ok();
        same += usize::from(is_there && size(path) == size(first));
    }
    count >= LEAST && same * 2 > count
}

/// The ends of the templates whose file is read instead of what the build makes from them.
const TEMPLATES: [&str; 4] = [".in", ".cmake.in", ".cmake", ".cmakein"];

/// The headers and the Makefiles that a build made from a template of the project. They only show one configuration, and the
/// template shows them all.
fn repeated(folder: &Path, first: &[String], second: &[String], made: &Made) -> HashSet<String> {
    let has = |path: &str| first.binary_search_by(|one| (**one).cmp(path)).is_ok();
    let name_of = |path: &str| path.rsplit('/').next().unwrap_or_default().to_owned();
    // Those whose template is read.
    let is_read = |path: &str| {
        let ends = [".h", ".mk", ".mak"];
        ends.iter().any(|end| path.ends_with(end)) || name_of(path) == "Makefile"
    };
    let has_template = |path: &str| TEMPLATES.iter().any(|end| has(&format!("{path}{end}")));
    // In the folder of a build, the template can come from anywhere.
    let templates = first.iter().filter_map(|path| {
        let mut ends = TEMPLATES.iter();
        ends.find_map(|end| path.strip_suffix(end).filter(|path| path.ends_with(".h")))
    });
    let templates: HashSet<String> = templates.map(name_of).collect();
    let of_second = second.iter().filter(|path| {
        made.repeats_config(path)
            || is_read(path)
                && (has_template(path)
                    || made.folder_of(path).is_some_and(|build| {
                        has_template(&path[build.len()..]) || templates.contains(&name_of(path))
                    }))
    });
    let mut found: HashSet<String> = of_second.cloned().collect();
    // Nothing else says it when the project has no `.gitignore`.
    for template in first {
        let Some(path) = template.strip_suffix(".in").filter(|path| is_read(path)) else {
            continue;
        };
        if !has(path) {
            continue;
        }
        let text = fs::read(folder.join(path)).unwrap_or_default();
        if is_configured(&name_of(template), &text) {
            found.insert(path.to_owned());
        }
    }
    found
}

/// Whether `./configure` made a file from a template with this name. It says it at the start:
/// `config.h.  Generated from config.h.in by configure.`
pub fn is_configured(template: &str, text: &[u8]) -> bool {
    /// It can come after a license.
    const FIRST_LINES: usize = 50;
    let lines = text.split(|&byte| byte == b'\n').take(FIRST_LINES);
    let mut lines = lines.map(String::from_utf8_lossy);
    lines.any(|line| {
        // The way of Autoconf before 2.50.
        let is_old = line.contains("Generated automatically by configure");
        let from = line.split_once("Generated from ");
        let names = from.and_then(|(_, rest)| rest.split_once(" by configure"));
        let is_name = |other: &str| other.rsplit('/').next() == Some(template);
        // There can be several: `a.h.in, b.h.in`.
        let mut names = names
            .into_iter()
            .flat_map(|(names, _)| names.split([' ', ',']));
        // Between quotes, it is a text of the program.
        !line.contains('"') && (is_old || names.any(is_name))
    })
}
