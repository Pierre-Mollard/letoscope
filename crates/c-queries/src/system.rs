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
