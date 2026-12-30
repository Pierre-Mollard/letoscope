//! The `#include` to add for a name that a file doesn't see yet.
//!
//! A wrong one is worse than none. So the path is one that other files already write, it leads from this file to a header
//! that gives the name, and no other header gives it. In doubt, nothing is added.

use std::cell::OnceCell;
use std::ops::Range;
use std::path::Path;

use c_linker::{FileId, Kind, Place, Project};
use c_parser::{
    BranchId, Condition, DirectiveKind, Directives, Include, IncludedPath, Includes, Source, Token,
    TokenKind, is_header,
};

use crate::known::Known;
use crate::names::{Included, IncludedPaths};
use crate::system::Framework;
use crate::system::System;
use c_linker::system::value;

/// A header is a part of another one when this one has so many times more users.
const RARE: usize = 20;

/// A line to add above the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedInclude {
    /// As it is written, without its quotes.
    pub path: String,
    /// The offset where the text goes: always the start of a line.
    pub at: usize,
    /// The line, with the empty ones around it.
    pub text: String,
    /// The compiler doesn't look for it there yet: the build files must change too.
    pub is_out_of_reach: bool,
}

/// What finds it for the names of one list.
pub struct Includer<'c, 'p, 't> {
    known: &'c Known<'p>,
    file: FileId,
    text: &'t [u8],
    /// Where the word that is being typed starts.
    word: usize,
    top: OnceCell<Top>,
}

/// A path that can be written, and how many files do it.
struct Choice<'i> {
    path: &'i str,
    is_local: bool,
    count: usize,
    /// The headers that it is, from this file.
    leads_to: Vec<FileId>,
    is_out_of_reach: bool,
}

impl<'c, 'p, 't> Includer<'c, 'p, 't> {
    pub fn new(known: &'c Known<'p>, file: FileId, text: &'t [u8], word: usize) -> Self {
        Self {
            known,
            file,
            text,
            word,
            top: OnceCell::new(),
        }
    }

    fn top(&self) -> &Top {
        self.top.get_or_init(|| Top::read(self.text, self.word))
    }

    /// For a name of the project, from one of the places that declare it.
    pub fn for_project(&self, place: Place) -> Option<AddedInclude> {
        let project = self.known.code.project;
        // `#define strcasecmp _stricmp` is only for Windows.
        let mut headers = headers_with(project, place, |place| is_for_here(project, place));
        if headers.is_empty() {
            headers = headers_with(project, place, |_| true);
        }
        let included = self.known.cache().included(project);
        let gives = |file: FileId| headers.iter().any(|&header| project.sees(file, header));
        // This file can be one of them, from before a change.
        let is_code = !is_header(project.file(self.file).path());
        let count = |one: &Included| {
            let is_own = is_code && one.files.binary_search(&self.file).is_ok();
            one.in_code - usize::from(is_own)
        };
        let users = |header: FileId| {
            let paths = included.to_header(project, header);
            paths.map(count).sum::<usize>()
        };
        let is_used = |header| {
            let paths = included.to_header(project, header);
            let mut parents = paths.flat_map(|one| &one.files);
            match users(header) {
                _ if self.is_own(header) => true,
                // Nobody includes a new header yet.
                0 => parents.next().is_none() && self.is_beside(header),
                // One file includes it, but a hundred others include the bigger one that has it.
                count => parents.all(|&parent| {
                    let is_header = is_header(project.file(parent).path());
                    !is_header || users(parent) < count * RARE
                }),
            }
        };
        let is_right = |found: &[FileId]| {
            let mut all = found.iter();
            !found.is_empty() && all.all(|&one| gives(one) && !project.sees(one, self.file))
        };
        let public = public_ones(project, &included, &headers, is_used);
        let mut choices: Vec<Choice> = Vec::new();
        for &header in &public {
            let paths = included.to_header(project, header);
            let paths = paths.filter(|one| count(one) > 0);
            let mut paths: Vec<_> = paths
                .map(|one| (&*one.path, one.counts[0] >= one.counts[1], count(one)))
                .collect();
            if paths.is_empty() {
                // Nobody includes the one of a new file.
                let path = project.file(header).path();
                paths.push((path.rsplit('/').next().unwrap_or(path), true, 0));
            }
            for (path, is_local, count) in paths {
                if choices.iter().any(|choice| choice.path == path) {
                    continue;
                }
                let found = self.leads_to(self.file, path, is_local);
                if is_right(&found) && self.is_found(path, is_local, header) {
                    choices.push(Choice {
                        path,
                        is_local,
                        count,
                        leads_to: found,
                        is_out_of_reach: false,
                    });
                }
            }
        }
        if choices.is_empty() {
            // In ESP-IDF, a component only finds the headers of those that its `CMakeLists.txt` names.
            for &header in &public {
                for one in included.to_header(project, header) {
                    let is_local = one.counts[0] >= one.counts[1];
                    let Some(user) = user_outside(project, one, header) else {
                        continue;
                    };
                    let found = self.leads_to(user, &one.path, is_local);
                    let is_free = self.leads_to(self.file, &one.path, is_local).is_empty();
                    if is_free && is_right(&found) {
                        choices.push(Choice {
                            path: &one.path,
                            is_local,
                            count: one.in_code,
                            leads_to: found,
                            is_out_of_reach: true,
                        });
                    }
                }
            }
        }
        self.add(project, choices)
    }

    /// For a name that the C library gives in a known header, whatever other headers also declare it.
    pub fn for_standard(&self, name: &str) -> Option<AddedInclude> {
        let path = header_of_standard(name)?;
        let system = self.known.code.system?;
        // The project can have its own, for the systems that don't.
        let is_there = system.header(path).is_some();
        let is_free = self.leads_to(self.file, path, false).is_empty();
        (is_there && is_free).then(|| self.top().add(self.text, path, false))?
    }

    /// For a header that no file of the project needs yet.
    pub fn for_installed(&self, path: &str) -> Option<AddedInclude> {
        let system = self.known.code.system?;
        let mut installed = system.installed.iter();
        let is_there = system.header(path).is_some() || installed.any(|one| **one == *path);
        let is_free = self.leads_to(self.file, path, false).is_empty();
        (is_there && is_free).then(|| self.top().add(self.text, path, false))?
    }

    /// Whether a header is the one of the file: `include/queue.h` for `queue.c`.
    fn is_own(&self, header: FileId) -> bool {
        let project = self.known.code.project;
        let stem = |file| Path::new(project.file(file).path()).file_stem();
        stem(self.file) == stem(header)
    }

    /// Whether a header is in the same folder.
    fn is_beside(&self, header: FileId) -> bool {
        let project = self.known.code.project;
        folder_of(project.file(self.file).path()) == folder_of(project.file(header).path())
    }

    /// For a name of the system. Any file of the project that includes one of its headers shows how to do it.
    pub fn for_system(&self, system: &System, place: Place) -> Option<AddedInclude> {
        let project = self.known.code.project;
        let is_there = |place| is_for_here(system.project, place);
        let mut headers = headers_with(system.project, place, is_there);
        let included = self.known.cache().included(project);
        let paths_to = |header: FileId| {
            let path = system.project.file(header).path();
            let same_name = included.with_name(path);
            same_name.filter(move |one| system.header(&one.path) == Some(path))
        };
        let count = |one: &Included| {
            let own = one.files.binary_search(&self.file).is_ok();
            one.files.len() - usize::from(own)
        };
        if let Some(framework) = system.framework {
            let name = system.project.name_of(place);
            return self.for_framework(system, framework, (name, headers), |header| {
                paths_to(header).map(count).sum()
            });
        }
        let inside = self.known.cache().included_in_system(system.project);
        let kind = system.project.declared(place).kind;
        if !matches!(kind, Kind::Macro | Kind::Struct | Kind::Union) {
            // They all say the same thing. The header that is the most included is the usual one, such as `stddef.h` for
            // `size_t`.
            let count = |&header: &FileId| {
                let paths = inside.to_header(system.project, header);
                paths.map(|one| one.files.len()).sum::<usize>()
            };
            let most = headers.iter().map(count).max();
            headers.retain(|header| Some(count(header)) == most);
        }
        let is_used = |header| paths_to(header).any(|one| count(one) > 0);
        let mut choices: Vec<Choice> = Vec::new();
        for header in public_ones(system.project, &inside, &headers, is_used) {
            for one in paths_to(header).filter(|one| count(one) > 0) {
                let is_local = one.counts[0] > one.counts[1];
                // The project can have a header with the same path.
                if self.leads_to(self.file, &one.path, is_local).is_empty() {
                    choices.push(Choice {
                        path: &one.path,
                        is_local,
                        count: count(one),
                        leads_to: vec![header],
                        is_out_of_reach: false,
                    });
                }
            }
        }
        self.add(system.project, choices)
    }

    /// For a name of a framework. Its examples show the usual header: one that declares the name, or else the one that
    /// they include to have it. Without any, the closest one that includes them. `users` counts the files of the project.
    fn for_framework(
        &self,
        system: &System,
        framework: &dyn Framework,
        (name, mut headers): (&str, Vec<FileId>),
        users: impl Fn(FileId) -> usize,
    ) -> Option<AddedInclude> {
        let inside = self.known.cache().included_in_system(system.project);
        let path_of = |header: FileId| system.project.file(header).path();
        let own = self.known.code.project.file(self.file).path();
        let count = |header: FileId| {
            let counts = framework.written(path_of(header)).map(|(_, counts)| counts);
            counts.map_or(0, |counts| counts.iter().sum()) + users(header)
        };
        // `stdint.h` of the compiler is in front of the one of the C library: this one is its part.
        let is_front = |parent: FileId, header: FileId| {
            let last = |file| path_of(file).rsplit('/').next();
            parent != header && last(parent) == last(header)
        };
        let parents = |header: FileId| {
            let paths = inside.to_header(system.project, header);
            let users = paths.flat_map(|one| one.files.iter().copied());
            let users = users
                .filter(|&user| system.project.sees(user, header) && path_of(user) != system.main);
            let mut users: Vec<FileId> = users.collect();
            if users.iter().any(|&user| is_front(user, header)) {
                users.retain(|&user| is_front(user, header));
            }
            users
        };
        // `freertos/idf_additions.h` is a part of `freertos/task.h`.
        let is_part = |header: FileId| {
            let folder = |file| {
                let path = framework
                    .written(path_of(file))
                    .map(|(path, _)| folder_of(path));
                path.filter(|path| !path.is_empty())
                    .unwrap_or(folder_of(path_of(file)))
            };
            let mut near = parents(header).into_iter();
            near.any(|parent| {
                folder(parent) == folder(header) && count(parent) >= RARE * count(header)
            })
        };
        let is_usual = |header: &FileId| count(*header) > 0 && !is_part(*header);
        if !headers.iter().any(is_usual)
            && let Some(usual) = usual_header(system, framework, name, &headers)
        {
            headers = vec![usual];
        }
        let mut known = headers.clone();
        while !headers.is_empty() {
            let ways = headers.iter().filter_map(|&header| {
                let (path, counts) = framework.written(path_of(header))?;
                let is_free = self.leads_to(self.file, path, true).is_empty();
                let is_reached = framework.is_in_reach(own, path_of(header));
                (is_usual(&header) && is_free).then_some((
                    is_reached,
                    count(header),
                    header,
                    path,
                    counts,
                ))
            });
            let best = ways.max_by_key(|&(is_reached, count, header, ..)| {
                (is_reached, count, std::cmp::Reverse(header))
            });
            if let Some((is_reached, _, header, path, [local, others])) = best {
                let mut added = self.top().add(self.text, path, local >= others)?;
                added.is_out_of_reach = !is_reached;
                self.add_needed(system, framework, header, &mut added);
                return Some(added);
            }
            let mut next: Vec<FileId> = headers.iter().flat_map(|&one| parents(one)).collect();
            next.sort();
            next.dedup();
            next.retain(|parent| !known.contains(parent));
            known.extend(&next);
            headers = next;
        }
        None
    }

    /// `freertos/task.h` must be after `freertos/FreeRTOS.h`.
    fn add_needed(
        &self,
        system: &System,
        framework: &dyn Framework,
        header: FileId,
        added: &mut AddedInclude,
    ) {
        let path = system.project.file(header).path();
        let Some(first) = framework.needed_before(path) else {
            return;
        };
        let seen = self.known.seen_of_system(&system.linked(), self.file);
        let is_there = system.project.find_file(first);
        let is_there = is_there.is_some_and(|first| seen.contains(&first));
        if let Some((path, [local, others])) = framework.written(first)
            && !is_there
            && !self.top().written.iter().any(|one| one == path)
        {
            let end = self.top().end_of_line;
            let line = line_of(path, local >= others, end);
            let at = added.text.find("#include").unwrap_or_default();
            added.text.insert_str(at, &line);
        }
    }

    /// Whether the compiler finds a header from this file. When the build files don't say it, a file that isn't beside the
    /// header must already write the same path: `"stack.h"` only works in its folder.
    fn is_found(&self, path: &str, is_local: bool, header: FileId) -> bool {
        let project = self.known.code.project;
        let headers = project.headers();
        let include = IncludedPath {
            start: 0,
            path: path.into(),
            is_local,
            is_kept: false,
            is_given: false,
        };
        let from = |file: FileId| Includes {
            path: project.file(file).path().into(),
            ..Includes::default()
        };
        let own = Includes {
            list: vec![include.clone()],
            ..from(self.file)
        };
        if headers.has_search_path(&own) || headers.possible(&own)[0].is_in_folders {
            return true;
        }
        let included = self.known.cache().included(project);
        let mut same = included.to_header(project, header);
        let Some(one) = same.find(|one| *one.path == *path) else {
            return false;
        };
        // The drivers of one family often share a folder that the others don't have.
        if is_outside(project, self.file, one, header) {
            return user_outside(project, one, header).is_some();
        }
        let mut users = one.files.iter();
        users.any(|&user| {
            user != self.file
                && !headers.is_next_to(&from(user), &include)
                && project.sees(user, header)
        })
    }

    /// What an `#include` would be in a file. Nothing when it isn't in the project, or can be something else.
    pub fn leads_to(&self, from: FileId, path: &str, is_local: bool) -> Vec<FileId> {
        let project = self.known.code.project;
        let include = IncludedPath {
            start: 0,
            path: path.into(),
            is_local,
            is_kept: false,
            is_given: false,
        };
        let file = Includes {
            path: project.file(from).path().into(),
            list: vec![include],
            ..Includes::default()
        };
        let headers = project.headers();
        let found = headers.possible(&file).remove(0);
        if found.can_be_missing {
            return Vec::new();
        }
        let files = found.headers.iter();
        let files = files.filter_map(|&header| project.find_file(headers.path(header)));
        files.collect()
    }

    /// `project` is the one of the headers.
    fn add(&self, project: &Project, mut choices: Vec<Choice>) -> Option<AddedInclude> {
        choices.sort_by_key(|one| (std::cmp::Reverse(one.count), one.path.len()));
        let best = choices.first()?;
        // Another way to write the same one is not a doubt, or another one that is used with it.
        let is_with = |one: &Choice| {
            let mut pairs = (best.leads_to.iter())
                .flat_map(|&header| one.leads_to.iter().map(move |&other| (header, other)));
            pairs.all(|(header, other)| project.sees(header, other) || project.sees(other, header))
        };
        if !choices
            .iter()
            .all(|one| one.leads_to == best.leads_to || is_with(one))
        {
            return None;
        }
        let mut added = self.top().add(self.text, best.path, best.is_local)?;
        added.is_out_of_reach = best.is_out_of_reach;
        Some(added)
    }

    /// An `#include` that is already chosen, such as the one of another file.
    pub fn for_path(&self, path: &str, is_local: bool) -> Option<AddedInclude> {
        self.top().add(self.text, path, is_local)
    }

    /// Whether the text already has it: the project can have an older one.
    pub fn has(&self, added: &AddedInclude) -> bool {
        self.top().written.contains(&added.path)
    }
}

/// The header that the examples include to have a name: most of the files with this name have it, and few of the others.
fn usual_header(
    system: &System,
    framework: &dyn Framework,
    name: &str,
    headers: &[FileId],
) -> Option<FileId> {
    /// One or two files say nothing.
    const FEWEST: f32 = 3.0;
    let all = framework.count_examples() as f32;
    let uses = framework.count_uses(name) as f32;
    let paths = framework.paths_with(name).into_iter();
    let shares = paths.filter_map(|(path, count)| {
        let file = system.project.find_file(system.header(path)?)?;
        let gives = headers
            .iter()
            .any(|&header| system.project.sees(file, header));
        let (_, counts) = framework.written(system.project.file(file).path())?;
        let everywhere = counts.iter().sum::<usize>() as f32 / all;
        let with_name = count as f32 / uses;
        gives.then_some((with_name - everywhere, file))
    });
    let best = shares.max_by(|one, other| one.0.total_cmp(&other.0).then(other.1.cmp(&one.1)));
    let best = best.filter(|(share, _)| *share > 0.2 && uses >= FEWEST);
    best.map(|(_, file)| file)
}

/// The usual header of the types that many headers declare again, each one for itself: any of them would work, but nobody
/// writes `#include <glob.h>` for `size_t`.
fn header_of_standard(name: &str) -> Option<&'static str> {
    let is_integer = || {
        let name = name.strip_prefix('u').unwrap_or(name);
        let size = name
            .strip_prefix("int")
            .and_then(|name| name.strip_suffix("_t"));
        let size = size.map(|size| {
            size.trim_start_matches("_least")
                .trim_start_matches("_fast")
        });
        size.is_some_and(|size| ["8", "16", "32", "64", "ptr", "max"].contains(&size))
    };
    // `UINT8_MAX`, `SIZE_MAX`
    let is_limit = || {
        let ends = ["_MAX", "_MIN", "_C"];
        let start = ends.iter().find_map(|end| name.strip_suffix(end));
        let start = start.map(|start| start.strip_prefix('U').unwrap_or(start));
        let size = start.and_then(|start| start.strip_prefix("INT"));
        size.is_some_and(|size| ["8", "16", "32", "64", "PTR", "MAX"].contains(&size))
    };
    Some(match name {
        "size_t" | "ptrdiff_t" | "NULL" | "offsetof" => "stddef.h",
        "bool" | "true" | "false" => "stdbool.h",
        "va_list" | "va_start" | "va_end" | "va_arg" | "va_copy" => "stdarg.h",
        "FILE" => "stdio.h",
        "time_t" | "clock_t" => "time.h",
        "timeval" => "sys/time.h",
        "ssize_t" | "off_t" | "pid_t" | "uid_t" | "gid_t" | "mode_t" => "sys/types.h",
        "SIZE_MAX" => "stdint.h",
        _ if is_integer() || is_limit() => "stdint.h",
        _ => return None,
    })
}

/// Whether a file is in another part of the project than a header, such as another component. For `driver/gpio.h` in
/// `gpio/include/`, this part is `gpio/`.
fn is_outside(project: &Project, file: FileId, one: &Included, header: FileId) -> bool {
    let header = project.file(header).path();
    let Some(root) = header.strip_suffix(&*one.path) else {
        // `../a.h` is never made for the others.
        return true;
    };
    let part = folder_of(root.trim_end_matches('/'));
    let inside = project.file(file).path().strip_prefix(part);
    !inside.is_some_and(|inside| part.is_empty() || inside.starts_with('/'))
}

/// A file that includes a header from another part of the project: it is then made for everyone, and not only for the
/// files around it.
fn user_outside(project: &Project, one: &Included, header: FileId) -> Option<FileId> {
    one.files.iter().copied().find(|&user| {
        let is_code = !is_header(project.file(user).path());
        is_code
            && one.path.starts_with(|first| first != '.')
            && is_outside(project, user, one, header)
            && project.sees(user, header)
    })
}

/// Whether a declaration can be there with GCC, on this computer.
pub fn is_for_here(project: &Project, place: Place) -> bool {
    value(&project.condition(place)) != Some(false)
}

/// The headers that declare the same name, for the same use: `struct stat` is not `stat`.
fn headers_with(project: &Project, place: Place, is_there: impl Fn(Place) -> bool) -> Vec<FileId> {
    let is_type = |kind: Kind| matches!(kind, Kind::Struct | Kind::Union | Kind::Enum);
    let own = project.declared(place);
    let places = project.declared_as(own.name()).iter().copied();
    let places = places.filter(|&other| {
        is_type(project.declared(other).kind) == is_type(own.kind)
            && is_header(project.file(other.file).path())
            && is_there(other)
    });
    let mut places: Vec<Place> = places.collect();
    // `struct stat;` says nothing of what is inside.
    let is_whole = |&place: &Place| project.declared(place).is_defined();
    if is_type(own.kind) && places.iter().any(is_whole) {
        places.retain(is_whole);
    }
    let places = places.into_iter();
    let mut files: Vec<FileId> = places.map(|place| place.file).collect();
    files.sort();
    files.dedup();
    files
}

/// `bits/stat.h` is only there for `sys/stat.h`: the headers that nobody uses directly are replaced by the ones that
/// include them.
fn public_ones(
    project: &Project,
    included: &IncludedPaths,
    headers: &[FileId],
    is_used: impl Fn(FileId) -> bool,
) -> Vec<FileId> {
    let mut found = Vec::new();
    let mut known = headers.to_vec();
    let mut left = headers.to_vec();
    while let Some(header) = left.pop() {
        if is_used(header) {
            found.push(header);
            continue;
        }
        let users = included.to_header(project, header);
        for &user in users.flat_map(|one| &one.files) {
            let is_one = is_header(project.file(user).path()) && project.sees(user, header);
            if is_one && !known.contains(&user) {
                known.push(user);
                left.push(user);
            }
        }
    }
    found
}

/// The start of a text, where its `#include`s are.
struct Top {
    /// Those that are there each time the code at the cursor is, before any code.
    includes: Vec<Written>,
    /// All the paths of the text.
    written: Vec<String>,
    /// Where to write the first one, and whether something is just before it.
    first: Option<(usize, bool)>,
    end_of_line: &'static str,
}

struct Written {
    path: String,
    is_local: bool,
    /// The offset of the next line.
    end: usize,
}

fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

impl Top {
    fn read(text: &[u8], word: usize) -> Self {
        let source = Source::new(text);
        let tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let line = text[..word].iter().rposition(|&byte| byte == b'\n');
        let line = line.map_or(0, |at| at + 1);
        let around = parents(&directives, directives.branch_at(word));
        // What is there each time the cursor is.
        let is_around = |branch: Option<BranchId>| branch.is_none() || around.contains(&branch);
        let code = first_code(&tokens, &directives).unwrap_or(text.len());
        let mut top = Self {
            includes: Vec::new(),
            written: Vec::new(),
            first: None,
            end_of_line: if text.windows(2).any(|two| two == b"\r\n") {
                "\r\n"
            } else {
                "\n"
            },
        };
        for one in &directives.list {
            let end = next_line(text, &tokens, one.end);
            let is_before = one.end <= code && end.is_some_and(|end| end <= line);
            let end = end.filter(|_| is_before);
            let around = end.map(|end| directives.branch_at(end));
            if let DirectiveKind::Include(include) = &one.kind {
                let (token, is_local) = match include {
                    Include::Local(token) => (token, true),
                    Include::System(token) => (token, false),
                    Include::Computed(_) => continue,
                };
                let path = source.text(token);
                let path = path.get(1..path.len() - 1).unwrap_or_default();
                let path = String::from_utf8_lossy(path).into_owned();
                top.written.push(path.clone());
                let is_right = around.is_some_and(is_around) && is_around(one.branch);
                if let Some(end) = end.filter(|_| is_right && is_header(&path)) {
                    top.includes.push(Written {
                        path,
                        is_local,
                        end,
                    });
                }
            }
            // The macro of an `#if` can be the one of this header: the first one is only inside the guard.
            let is_outside = |branch| directives.full_condition(branch) == Condition::Always;
            if let Some(end) = end.filter(|_| around.is_some_and(is_outside)) {
                top.first = Some((end, true));
            }
        }
        if top.first.is_none() {
            let comment = after_comment(text, &tokens).filter(|&at| at <= line);
            // The word being typed can't start at the same place.
            let start = (word > 0).then_some((0, false));
            top.first = comment.map(|at| (at, true)).or(start);
        }
        top
    }

    /// After the ones of the same folder, or else after those that are written in the same way.
    fn add(&self, text: &[u8], path: &str, is_local: bool) -> Option<AddedInclude> {
        let end = self.end_of_line;
        let line = line_of(path, is_local, end);
        let same = self.includes.iter().rev();
        let same = same.filter(|one| one.is_local == is_local);
        let near = same
            .clone()
            .find(|one| folder_of(&one.path) == folder_of(path));
        let near = near.or(same.clone().next()).or(self.includes.last());
        let (at, text) = match (near, self.first?) {
            (Some(near), _) => (near.end, line),
            (None, (at, true)) if text[at..].starts_with(end.as_bytes()) => {
                (at, format!("{end}{line}"))
            }
            (None, (at, true)) => (at, format!("{end}{line}{end}")),
            (None, (at, false)) => (at, format!("{line}{end}")),
        };
        Some(AddedInclude {
            path: path.to_owned(),
            at,
            text,
            is_out_of_reach: false,
        })
    }
}

fn is_comment(token: &Token) -> bool {
    matches!(token.kind, TokenKind::LineComment | TokenKind::BlockComment)
}

fn line_of(path: &str, is_local: bool, end: &str) -> String {
    match is_local {
        true => format!("#include \"{path}\"{end}"),
        false => format!("#include <{path}>{end}"),
    }
}

/// A branch, and those around it.
fn parents(directives: &Directives, branch: Option<BranchId>) -> Vec<Option<BranchId>> {
    let next = |branch: &Option<BranchId>| Some(directives.branch((*branch)?).parent);
    std::iter::successors(Some(branch), next).collect()
}

/// The first token that is neither in a comment nor in a directive.
fn first_code(tokens: &[Token], directives: &Directives) -> Option<usize> {
    let mut lines = directives.list.iter().peekable();
    let mut code = tokens.iter().filter(|token| token.kind.is_significant());
    let found = code.find(|token| {
        while lines.next_if(|line| line.end <= token.start()).is_some() {}
        lines.peek().is_none_or(|line| token.start() < line.start)
    });
    found.map(Token::start)
}

/// The start of the line after an offset, and after the comment that can be there.
fn next_line(text: &[u8], tokens: &[Token], offset: usize) -> Option<usize> {
    let mut at = offset;
    loop {
        at += text[at..].iter().position(|&byte| byte == b'\n')? + 1;
        let first = tokens.partition_point(|token| token.end() <= at);
        match tokens.get(first) {
            Some(token) if token.start() < at && is_comment(token) => {
                at = token.end();
            }
            _ => return Some(at),
        }
    }
}

/// After the comment that starts the file, such as its licence. The one of a function is not followed by an empty line.
fn after_comment(text: &[u8], tokens: &[Token]) -> Option<usize> {
    let mut end = 0;
    let is_near = |between: Range<usize>| {
        let lines = text[between].iter().filter(|&&byte| byte == b'\n');
        lines.count() < 2
    };
    let mut others = tokens.iter().filter(|token| token.kind.is_significant());
    let code = others.next().map_or(text.len(), Token::start);
    for comment in tokens {
        if !is_comment(comment) || comment.start() >= code {
            continue;
        }
        if end > 0 && !is_near(end..comment.start()) {
            break;
        }
        end = comment.end();
    }
    let next = text[end..]
        .iter()
        .position(|byte| !byte.is_ascii_whitespace());
    let next = next.map_or(text.len(), |next| end + next);
    (end > 0 && !is_near(end..next)).then(|| next_line(text, tokens, end))?
}
