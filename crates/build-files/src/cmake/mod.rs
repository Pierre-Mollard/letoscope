//! Reads the CMake files of a project.

mod blocks;
mod evaluator;
mod expressions;
mod lists;
mod made;
mod names;
mod regex;
mod syntax;
mod targets;
mod test;
mod useful;
mod value;
mod variable;

use std::rc::Rc;

use blocks::{Block, Function, blocks};
use evaluator::{Evaluator, Parsed};
use names::Names;
use syntax::Command;
use useful::Useful;

use crate::conditions::{Conditions, Unknown, When};
use crate::files::Files;
use crate::hash::{HashMap, HashSet};
use crate::make::{Found, Ways};
use crate::{NotRead, Place};

pub(crate) const NAME: &str = "CMakeLists.txt";

pub(crate) fn read(conditions: &mut Conditions, files: &Files) -> Found {
    let mut found = Found::default();
    let is_list = |path: &&str| path.rsplit('/').next() == Some(NAME);
    let mut lists: Vec<_> = files.paths().filter(is_list).collect();
    if lists.is_empty() {
        return found;
    }
    // The first one is the one that is the most outside: it adds the others.
    lists.sort_by_key(|path| (path.matches('/').count(), *path));
    let mut names = Names::default();
    let (mut parsed, mut lost) = (Parsed::default(), HashMap::default());
    let is_usual = |path: &&str| path.ends_with(".cmake") || is_list(path);
    let mut next: Vec<&str> = files.paths().filter(is_usual).collect();
    // `include(options.txt)`: the other files are only known by who includes them.
    let mut known: HashSet<&str> = next.iter().copied().collect();
    let all_names: HashSet<&str> = files
        .paths()
        .filter_map(|path| path.rsplit('/').next())
        .collect();
    let mut has_written = false;
    while !next.is_empty() {
        let mut included = HashSet::default();
        for path in next {
            let Some(text) = files.text(path) else {
                continue;
            };
            let (commands, lines) = syntax::commands(&text);
            lost.insert(path, lines);
            included.extend(commands.iter().filter_map(included_name));
            let blocks = blocks(commands);
            parsed.insert(path.into(), blocks);
        }
        let is_new = |path: &&str| {
            let name = path.rsplit('/').next().unwrap_or(path);
            included.contains(name) && !known.contains(path)
        };
        has_written |= !included.iter().all(|name| all_names.contains(&**name));
        next = files.paths().filter(is_new).collect();
        known.extend(&next);
    }
    let projects = parsed.iter().filter(|(_, blocks)| is_project(blocks));
    let projects: HashSet<_> = projects.map(|(path, _)| path.clone()).collect();
    let projects = Rc::new(projects);
    for blocks in parsed.values() {
        names.add(blocks);
    }
    let mut useful = Useful::default();
    useful.has_written = has_written;
    let packages = all_names.iter().filter_map(|name| {
        let ends = ["Config.cmake", "-config.cmake"];
        ends.iter().find_map(|end| name.strip_suffix(end))
    });
    useful.packages = packages
        .map(|name| name.to_ascii_lowercase().into())
        .collect();
    // The order is only the same one each time.
    let mut paths: Vec<_> = parsed.keys().cloned().collect();
    paths.sort();
    for path in &paths {
        useful.add_functions(&parsed[path]);
    }
    for path in &paths {
        useful.add(&parsed[path]);
    }
    useful.find();
    for path in &paths {
        let blocks = useful.only_useful(&parsed[path]);
        parsed.insert(path.clone(), blocks);
    }
    let root = conditions.unknown(Unknown::Text("the folder of the project".into()));
    conditions.filled = Some(root);
    let mut known: HashSet<Rc<str>> = HashSet::default();
    let mut ways = Ways::default();
    let library = library(&paths, &parsed);
    let names = (&names, &useful);
    let mut environment = HashMap::default();
    // Those that are projects, then those that none of them adds.
    let (first, last): (Vec<&str>, Vec<&str>) =
        lists.into_iter().partition(|path| projects.contains(*path));
    for path in first.into_iter().chain(last) {
        if known.contains(path) {
            continue;
        }
        let folder = path.strip_suffix(NAME).unwrap_or(path);
        let folder = folder.trim_end_matches('/');
        let is_project = projects.contains(path);
        let parsed_files = std::mem::take(&mut parsed);
        let mut all = Evaluator::new(conditions, files, names, root, folder, parsed_files);
        all.projects = projects.clone();
        all.library = library.clone();
        if !is_project {
            all.start_alone(&environment);
        }
        all.read_folder(folder, When::ALWAYS);
        known.extend(all.known.keys().cloned());
        environment.extend(all.environment.drain());
        let count = ways.list.len();
        all.finish(path, &mut found, &mut ways);
        if !is_project && ways.list.len() == count {
            found.not_read.push(NotRead {
                place: Place {
                    file: path.into(),
                    line: 0,
                },
                reason: "a CMakeLists.txt that no other one adds".into(),
            });
        }
        parsed = all.parsed;
    }
    found.compiled = ways.list;
    // A header with `#cmakedefine` can also have a name in `.cmake`: only the files that are read count.
    for (path, lines) in lost {
        if known.contains(path) {
            let reports = lines.into_iter().map(|line| NotRead {
                place: Place {
                    file: path.into(),
                    line,
                },
                reason: "a line that is not understood".into(),
            });
            found.not_read.extend(reports);
        }
    }
    found.not_read.sort();
    found.not_read.dedup();
    found
}

/// The name of the file that a command includes.
fn included_name(command: &Command) -> Option<Rc<str>> {
    let text = &command
        .arguments
        .first()
        .filter(|_| &*command.name == "include")?
        .text;
    let name = text.rsplit('/').next().unwrap_or(text);
    (name.contains('.') && !name.contains('$')).then(|| name.into())
}

/// Whether it can be the first one that CMake reads.
fn is_project(blocks: &[Block]) -> bool {
    has_command(blocks, "project") || has_command(blocks, "cmake_minimum_required")
}

fn has_command(blocks: &[Block], name: &str) -> bool {
    blocks.iter().any(|block| match block {
        Block::Command(command) => *command.name == *name,
        Block::If(sides) => sides.iter().any(|(_, side)| has_command(side, name)),
        _ => false,
    })
}

/// The functions of the `.cmake` files, each with its file. A name with several ones is left out: nothing says which one it is.
fn library(paths: &[Rc<str>], parsed: &Parsed) -> Rc<[(Rc<Function>, Box<str>)]> {
    let mut all: Vec<(Rc<Function>, Box<str>)> = Vec::new();
    for path in paths.iter().filter(|path| path.ends_with(".cmake")) {
        let mut own = Vec::new();
        blocks::functions(&parsed[path], &mut own);
        all.extend(own.into_iter().map(|one| (one, (**path).into())));
    }
    let mut counts: HashMap<Rc<str>, usize> = HashMap::default();
    for (one, _) in &all {
        *counts.entry(one.name.clone()).or_default() += 1;
    }
    all.retain(|(one, _)| counts[&one.name] == 1);
    all.into()
}
