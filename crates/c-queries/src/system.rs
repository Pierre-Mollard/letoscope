//! The names that come from the system, such as `printf` or `uint32_t`: from the compiler, or from the C library.

use std::collections::HashMap;

use c_linker::system::InSystem;
use c_linker::types::Spot;
use c_linker::{Project, View};

use crate::Around;
use crate::at::At;
use crate::known::Known;

/// The headers of the system that the project needs, in a project of their own.
#[derive(Clone, Copy)]
pub struct System<'p> {
    pub project: &'p Project,
    /// The path of a file that includes all of them.
    pub main: &'p str,
    /// The path of each header, from the one of its `#include`.
    pub headers: &'p HashMap<Box<str>, Box<str>>,
    /// All the headers that are installed, as an `#include` writes them.
    pub installed: &'p [Box<str>],
    /// What the project uses outside its folder, such as ESP-IDF for an application.
    pub framework: Option<&'p (dyn Framework + Sync)>,
}

impl<'p> System<'p> {
    /// As the linker knows it.
    pub fn linked(&self) -> c_linker::system::System<'p> {
        c_linker::system::System {
            project: self.project,
            main: self.main,
            headers: self.headers,
        }
    }

    /// The header of an `#include`.
    pub fn header(&self, include: &str) -> Option<&'p str> {
        self.linked().header(include)
    }
}

/// Some headers that the project can include, even if none of its files does it yet. They are known by their paths.
pub trait Framework {
    /// How to write the `#include` of a header, and how many examples do it with `"`, then with `<`.
    fn written(&self, header: &str) -> Option<(&str, [usize; 2])>;
    /// How many files there are in the examples.
    fn count_examples(&self) -> usize;
    /// How many of them use a name.
    fn count_uses(&self, name: &str) -> usize;
    /// Among those that use a name, how many include each path.
    fn paths_with(&self, name: &str) -> HashMap<&str, usize>;
    /// Whether the compiler finds a header when it reads a file of the project.
    fn is_in_reach(&self, file: &str, header: &str) -> bool;
    /// The header that must be read before another one.
    fn needed_before(&self, header: &str) -> Option<&str>;
}

impl Known<'_> {
    /// The same for the name under the cursor.
    pub fn at_in_system(&self, around: &Around, view: &View, at: &At) -> Option<InSystem> {
        let name = at.name(around.code.project);
        let file = Spot::own(around.file);
        at.uses.iter().find_map(|used| {
            if around.is_system {
                let found = self.in_system(file, name, used.kind, |_| true);
                return (!found.places.is_empty()).then_some(InSystem {
                    is_instead: true,
                    ..found
                });
            }
            self.beside(file, name, used.kind, &*view.links(used)?, |_| true)
        })
    }
}
