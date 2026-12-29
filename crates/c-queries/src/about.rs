//! What a list of places says of each one.

use c_linker::View;

use crate::Code;
use crate::definition::shown_condition;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceKind {
    Definition,
    Declaration,
    Use,
}

/// A place of a file, for somebody who doesn't see the code around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AboutPlace {
    pub kind: PlaceKind,
    /// When it is compiled, if it isn't always.
    pub when: Option<String>,
    /// The function, the macro or the variable around it.
    pub inside: Option<String>,
}

/// `None` for a file that isn't in the project.
pub fn about_place(code: &Code, path: &str, offset: usize) -> Option<AboutPlace> {
    let project = code.project;
    let file = project.find_file(path)?;
    let mut places = project.places(file).map(|place| project.declared(place));
    let declared = places.find(|one| one.word().start == offset);
    let view = View::new(project, file);
    let uses = view.file().uses();
    let used = uses.iter().find(|used| used.start() == offset);
    let inside = used.and_then(|used| view.around_use(used));
    Some(AboutPlace {
        kind: match declared {
            Some(one) if one.is_defined() => PlaceKind::Definition,
            Some(_) => PlaceKind::Declaration,
            None => PlaceKind::Use,
        },
        when: shown_condition(project.condition_at(file, offset)),
        inside: inside.map(|place| project.name_of(place).to_owned()),
    })
}
