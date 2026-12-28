//! Reads the CMake files of a project.

mod blocks;
mod esp_idf;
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

/// See [`VARIABLES`](crate::VARIABLES).
pub(crate) const VARIABLES: [&str; 2] = [esp_idf::FRAMEWORK.variable, esp_idf::COMPILER.variable];

use std::rc::Rc;

use blocks::{Block, blocks};
use evaluator::{Evaluator, Parsed};
use names::Names;
use syntax::Command;
use useful::Useful;

use crate::conditions::{Conditions, Unknown, When};
use crate::files::Files;
use crate::framework::is_apart;
use crate::hash::{HashMap, HashSet};
use crate::make::{Found, Ways};
use crate::{NotRead, Part, Place};

pub(crate) const NAME: &str = "CMakeLists.txt";

pub(crate) use esp_idf::{
    KCONFIG, KCONFIG_LISTS, USUAL_CHIP, WHOLE_COMPONENT, WHOLE_PROJECT, is_xtensa, kconfig,
    starts_framework,
};

/// The folder of a `CMakeLists.txt`, from its path.
pub(crate) fn folder_of_list(path: &str) -> Option<&str> {
    let folder = path.strip_suffix(NAME)?;
    folder.strip_suffix('/').or(folder.is_empty().then_some(""))
}

/// With fewer files than this, one thread is enough.
const MANY_FILES: usize = 200;

/// See [`crate::Build::parts`].
pub(crate) fn parts<'p>(paths: impl IntoIterator<Item = &'p str>, most: usize) -> usize {
    let is_list = |path: &&str| path.rsplit('/').next() == Some(NAME);
    let count = paths.into_iter().filter(is_list).count();
    if count < MANY_FILES { 1 } else { most.max(1) }
}

/// Whether there is something to share: only ESP-IDF has hundreds of libraries that are read together.
pub(crate) fn has_parts(files: &Files) -> bool {
    let is_list = |path: &&str| path.rsplit('/').next() == Some(NAME);
    let mut texts = files.paths().filter(is_list).map(|path| files.text(path));
    texts.any(|text| text.is_some_and(|text| esp_idf::can_have_component(&text)))
}

pub(crate) fn read(conditions: &mut Conditions, files: &Files, part: Part) -> Found {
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
    let components = esp_idf::find(files, &parsed, &projects);
    if components.is_some() {
        let (commands, _) = syntax::commands(esp_idf::FUNCTIONS);
        parsed.insert(esp_idf::FILE.into(), blocks(commands));
    }
    // What ESP-IDF does with its variables says nothing of those of the components.
    let is_tool = |path: &str| components.as_ref().is_some_and(|all| all.is_tool(path));
    for (path, blocks) in &parsed {
        if !is_tool(path) {
            names.add(blocks);
        }
    }
    let mut useful = Useful::default();
    useful.has_written = has_written;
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
    let mut known: HashSet<Rc<str>> = HashSet::default();
    let mut ways = Ways::default();
    let names = (&names, &useful);
    let mut programs = Vec::new();
    if let Some(components) = &components {
        // The programs of ESP-IDF say what their components are read for.
        for path in lists
            .iter()
            .copied()
            .filter(|path| projects.contains(*path))
        {
            let folder = path.strip_suffix(NAME).unwrap_or(path);
            let folder = folder.trim_end_matches('/');
            if !esp_idf::starts(&parsed[path]) || components.is_idf(folder) {
                continue;
            }
            let parsed_files = std::mem::take(&mut parsed);
            let mut all = Evaluator::new(conditions, files, names, root, folder, parsed_files);
            components.prepare(&mut all);
            all.read_folder(folder, When::ALWAYS);
            known.extend(all.known.keys().cloned());
            all.finish(path, &mut found, &mut ways);
            programs.append(&mut all.programs);
            parsed = all.parsed;
        }
    }
    if let Some(components) = components
        .as_ref()
        .filter(|components| !components.is_empty())
    {
        let mut all = Evaluator::new(
            conditions,
            files,
            names,
            root,
            "",
            std::mem::take(&mut parsed),
        );
        components.prepare(&mut all);
        components.read(&mut all, programs);
        known.extend(all.known.keys().cloned());
        let start = all.start.clone();
        if part.number > 0 {
            // The first part has all the rest.
            (found, ways) = (Found::default(), Ways::default());
        }
        // It is nearly all the work, and each target is apart.
        all.finish_part(&start, &mut found, &mut ways, part);
        parsed = all.parsed;
        if part.number > 0 {
            found.compiled = ways.list;
            return found;
        }
    } else if part.number > 0 {
        return Found::default();
    }
    for path in lists {
        if known.contains(path) {
            continue;
        }
        let folder = path.strip_suffix(NAME).unwrap_or(path);
        let folder = folder.trim_end_matches('/');
        if !projects.contains(path) {
            found.not_read.push(NotRead {
                place: Place {
                    file: path.into(),
                    line: 0,
                },
                reason: "a CMakeLists.txt that no other one adds".into(),
            });
            continue;
        }
        if components
            .as_ref()
            .is_some_and(|components| components.is_idf(folder))
        {
            continue;
        }
        let parsed_files = std::mem::take(&mut parsed);
        let mut all = Evaluator::new(conditions, files, names, root, folder, parsed_files);
        if let Some(components) = &components {
            components.prepare(&mut all);
        }
        all.read_folder(folder, When::ALWAYS);
        known.extend(all.known.keys().cloned());
        all.finish(path, &mut found, &mut ways);
        parsed = all.parsed;
    }
    found.compiled = ways.list;
    let is_started = |path: &Rc<str>| esp_idf::starts(&parsed[path]);
    if components.is_some_and(|all| all.has_idf()) || projects.iter().any(is_started) {
        found.compiler = Some(&esp_idf::COMPILER);
        found.framework = is_apart(files, &esp_idf::FRAMEWORK).then_some(&esp_idf::FRAMEWORK);
    }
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

/// Whether it can be the first one that CMake reads. A component of ESP-IDF can also ask for a version of CMake.
fn is_project(blocks: &[Block]) -> bool {
    has_command(blocks, "project")
        || has_command(blocks, "cmake_minimum_required") && !esp_idf::has_component(blocks)
}

fn has_command(blocks: &[Block], name: &str) -> bool {
    blocks.iter().any(|block| match block {
        Block::Command(command) => *command.name == *name,
        Block::If(sides) => sides.iter().any(|(_, side)| has_command(side, name)),
        _ => false,
    })
}
