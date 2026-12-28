//! The versions of something, to see them side by side: the ones of the sides of an `#if`, of each processor, or a function and
//! the macro that replaces it.

use std::ops::Range;

use c_linker::{Declared, Kind, Place, Project, View};

use crate::Code;
use crate::at::At;
use crate::definition::{Found, Links, shown_condition, what_is_at};
use crate::known::Known;
use crate::text::Text;

/// All the definitions that a name can lead to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Versions {
    pub name: String,
    pub all: Vec<OneVersion>,
    /// The one under the cursor. Nothing from a call.
    pub own: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OneVersion {
    /// From the folder of the project.
    pub path: String,
    pub word: Range<usize>,
    /// All its lines, with the ones of its comment.
    pub range: Range<usize>,
    pub when: Option<String>,
}

/// `struct queue` and the function `queue` are not two versions of the same thing.
fn is_type(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Struct | Kind::Union | Kind::Enum | Kind::Typedef
    )
}

/// Only its own file can use it.
fn is_private(project: &Project, place: Place) -> bool {
    let path = project.file(place.file).path();
    let one = project.declared(place);
    !path.ends_with(".h") && (one.is_static() || is_type(one.kind) || one.kind == Kind::Macro)
}

/// Those that a definition can be replaced by: in its own file, and in the others when it isn't only for its file.
fn beside(project: &Project, own: Place) -> Links {
    let one = project.declared(own);
    // `main` is the start of another program, not another version.
    let is_private_too = is_private(project, own) || project.name(one.name()) == "main";
    let all = project.declared_as(one.name()).iter().copied();
    let is_version = |&place: &Place| {
        let other = project.declared(place);
        let is_seen = place.file == own.file || !is_private_too && !is_private(project, place);
        other.is_defined() && is_type(other.kind) == is_type(one.kind) && is_seen
    };
    let all = all.filter(is_version);
    let mut found: Links = all
        .map(|place| (place, project.condition(place).into_owned()))
        .collect();
    // `ae.c` of Redis includes `ae_epoll.c` or `ae_select.c`, that have the same functions.
    if is_private(project, own)
        && let Some(from) = project.included_from(own.file).next()
    {
        let links = View::new(project, from).links_of(one);
        for link in links.list {
            match found.iter_mut().find(|(place, _)| *place == link.place) {
                Some((_, when)) => *when = link.condition,
                None => found.push((link.place, link.condition)),
            }
        }
    }
    found
}

/// The versions of the function, the macro, the type or the variable at this offset of a file. `None` when there is no such name
/// there. `text` is the text of the file, as the project knows it.
pub fn versions(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Versions> {
    let around = code.around(path)?;
    let (inside, project) = (around.code, around.code.project);
    let view = View::new(project, around.file);
    let Found::Name(at) = what_is_at(&view, text, offset, &Known::new(inside))? else {
        return None;
    };
    let is_defined = |place: &Place| project.declared(*place).is_defined();
    let own = at.declared.iter().copied().find(is_defined);
    let places = match own {
        Some(own) => beside(project, own),
        None => linked(project, &view, &at),
    };
    let mut all: Vec<(Place, OneVersion)> = Vec::new();
    for (place, when) in places {
        let one = project.declared(place);
        let path = project.file(place.file).path();
        let is_known = |(_, known): &(Place, OneVersion)| {
            known.path == path && known.word.start == one.word().start
        };
        // The same one on several sides of an `#if` inside it.
        if all.iter().any(is_known) {
            continue;
        }
        let Some(text) = (inside.read)(path) else {
            continue;
        };
        let version = OneVersion {
            path: path.to_owned(),
            word: one.word(),
            range: lines_of(path, &text, one),
            when: shown_condition(&when),
        };
        all.push((place, version));
    }
    let word = own.map(|own| project.declared(own).word());
    let own = all.iter().position(|(place, one)| {
        own.is_some_and(|own| own.file == place.file) && Some(&one.word) == word.as_ref()
    });
    Some(Versions {
        name: at.name(project).to_owned(),
        all: all.into_iter().map(|(_, one)| one).collect(),
        own,
    })
}

/// The definitions that a call or a declaration leads to.
fn linked(project: &Project, view: &View, at: &At) -> Links {
    let mut found = Links::new();
    let mut add = |links: &c_linker::Links| {
        let list = links.list.iter();
        found.extend(list.map(|link| (link.place, link.condition.clone())));
    };
    for links in at.uses.iter().filter_map(|used| view.links(used)) {
        add(&links);
    }
    for &place in &at.declared {
        add(&view.links_of(project.declared(place)));
    }
    found
}

/// All the lines of something, with the ones of its comment, without the last line break.
pub fn lines_of(path: &str, code: &[u8], one: &Declared) -> Range<usize> {
    let range = one.range().start.min(one.word().start)..one.range().end.max(one.word().end);
    let start = Text::new(path, code)
        .comment_before(&range)
        .map_or(range.start, |comment| comment.start);
    let start = code[..start]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    let end = code[range.end..].iter().position(|byte| *byte == b'\n');
    start..end.map_or(code.len(), |end| range.end + end)
}
