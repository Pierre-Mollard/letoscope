//! Which variables the user can give. CMake makes no difference: `-DNAME=1` gives any variable. But a project that
//! only writes `list(APPEND FILES a.c)` starts from an empty list, and doesn't wait for `-DFILES=...`.

use std::rc::Rc;

use super::blocks::Block;
use super::syntax::Command;
use crate::hash::HashSet;

/// What CMake says of the system and of the compiler. A project can set them too, in a file for another system.
const OF_CMAKE: [&str; 13] = [
    "ANDROID", "APPLE", "BSD", "CYGWIN", "IOS", "LINUX", "MINGW", "MSVC", "MSYS", "UNIX", "WIN32",
    "WINCE", "XCODE",
];

/// The names of the variables of a project.
#[derive(Debug, Default)]
pub(super) struct Names {
    /// Those that a command sets.
    set: HashSet<Rc<str>>,
    /// Those that the user can give: `option(NAME)`, `set(NAME a CACHE STRING "")`, or
    /// `if(NOT DEFINED NAME) set(NAME a)`.
    given: HashSet<Rc<str>>,
}

impl Names {
    /// Whether the project only uses this variable for itself.
    pub fn is_own(&self, name: &str) -> bool {
        let is_of_cmake = name.starts_with("CMAKE_") || OF_CMAKE.contains(&name);
        self.set.contains(name) && !self.given.contains(name) && !is_of_cmake
    }

    pub fn add(&mut self, blocks: &[Block]) {
        self.read(blocks, &mut Vec::new());
    }

    /// `tested` has the texts of the `if` around.
    fn read(&mut self, blocks: &[Block], tested: &mut Vec<Rc<str>>) {
        for block in blocks {
            match block {
                Block::Command(command) => self.command(command, tested),
                Block::If(sides) => {
                    let count = tested.len();
                    for (test, side) in sides {
                        let texts = test.iter().flat_map(|test| &test.arguments);
                        tested.extend(texts.map(|one| one.text.clone()));
                        self.read(side, tested);
                    }
                    tested.truncate(count);
                }
                Block::ForEach(_, body) | Block::While(_, body) | Block::Scope(_, body) => {
                    self.read(body, tested);
                }
                Block::Function(function) => self.read(&function.body, &mut Vec::new()),
            }
        }
    }

    fn command(&mut self, command: &Command, tested: &[Rc<str>]) {
        let arguments = &command.arguments;
        let name = |at: usize| arguments.get(at).map(|one| one.text.clone());
        match &*command.name {
            "set" => {
                let Some(name) = name(0) else { return };
                let is_tested = |text: &Rc<str>| {
                    let inside = text
                        .strip_prefix("${")
                        .and_then(|text| text.strip_suffix('}'));
                    inside.unwrap_or(text) == &*name
                };
                let is_given =
                    arguments.iter().any(|one| one.is("CACHE")) || tested.iter().any(is_tested);
                match is_given {
                    true => self.given.insert(name),
                    false => self.set.insert(name),
                };
            }
            "option" | "cmake_dependent_option" => self.given.extend(name(0)),
            "list" | "string" => {
                let is_added = ["APPEND", "PREPEND", "INSERT"]
                    .iter()
                    .any(|what| arguments.first().is_some_and(|first| first.is(what)));
                self.set.extend(name(1).filter(|_| is_added));
            }
            _ => {}
        }
    }
}
