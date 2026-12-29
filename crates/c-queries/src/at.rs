//! What is written at a place of a file.

use std::ops::Range;

use c_linker::{NameId, Place, Project, Used, View};
use c_parser::UseKind;

/// The names under the cursor. The same word can be there in several ways, such as an argument of a macro.
#[derive(Debug, Default)]
pub struct At<'p> {
    pub uses: Vec<&'p Used>,
    pub declared: Vec<Place>,
}

impl<'p> At<'p> {
    /// `None` when there is no name that the linker follows.
    pub fn find(project: &'p Project, view: &View<'p>, offset: usize) -> Option<Self> {
        // The cursor of some editors is between two letters: it can be just after the name.
        let before = || Self::on(project, view, offset.checked_sub(1)?);
        Self::on(project, view, offset).or_else(before)
    }

    fn on(project: &'p Project, view: &View<'p>, offset: usize) -> Option<Self> {
        let is_there = |word: Range<usize>| word.contains(&offset);
        let uses = view.file().uses().iter();
        let declared = project.places(view.id());
        let found = Self {
            uses: uses
                .filter(|used| is_there(used.word()) && !used.is_local())
                .collect(),
            declared: declared
                .filter(|&place| is_there(project.declared(place).word()))
                .collect(),
        };
        (!found.uses.is_empty() || !found.declared.is_empty()).then_some(found)
    }

    /// Whether it is only the name of a field that is called: `a->run(b)`.
    pub fn is_field(&self) -> bool {
        let mut uses = self.uses.iter();
        self.declared.is_empty() && uses.all(|used| used.kind == UseKind::FieldCall)
    }

    /// The offsets of the word.
    pub fn word(&self, project: &Project) -> Range<usize> {
        let used = self.uses.iter().map(|used| used.word());
        let declared = self.declared.iter();
        let mut words = used.chain(declared.map(|&place| project.declared(place).word()));
        words.next().expect("there is at least one")
    }

    pub fn name(&self, project: &'p Project) -> &'p str {
        let used = self.uses.iter().map(|used| used.name());
        let declared = self.declared.iter();
        let mut names = used.chain(declared.map(|&place| project.declared(place).name()));
        let first: NameId = names.next().expect("there is at least one");
        project.name(first)
    }
}
