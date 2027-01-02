//! What a C file uses in the other files.

use std::collections::HashMap;
use std::rc::Rc;

use c_linker::{FileId, LinkKind, Links, Used, View};
use c_parser::{Condition, UseKind};
use model::{FileLinks, FileNumber, NewUse, Sureness, Target};

use crate::{Points, shown, sureness};

/// Some links under a condition, from the addresses of both. The links are kept with what they give, so that their address isn't
/// the one of something else later.
type Known = HashMap<(*const Links, *const Condition), (Rc<Links>, Vec<Found>)>;

/// Something that a name refers to, in another file.
struct Found {
    to: FileNumber,
    sureness: Sureness,
    target: Target,
    when: Option<String>,
}

/// One of the places that a name refers to.
struct Side {
    to: FileNumber,
    sureness: Sureness,
    target: Target,
    when: Condition,
}

pub fn add(points: &Points, file: FileId, out: &mut FileLinks) {
    let project = points.project;
    let view = View::new(project, file);
    // The same name means the same thing in most of a file.
    let mut known = Known::new();
    for used in view.file().uses() {
        let around = project.condition_at(file, used.start());
        if let Some(links) = view
            .links(used)
            .filter(|links| links.kind != LinkKind::Possible)
        {
            let key = (Rc::as_ptr(&links), std::ptr::from_ref(around));
            let (_, found) = known.entry(key).or_insert_with(|| {
                let found = resolve(points, file, around, &links);
                (links, found)
            });
            add_uses(out, project.name(used.name()), used, found);
        }
        add_possible(points, file, used, around, out);
    }
    for include in view.file().includes() {
        let Some((kind, headers)) = view.include_at(include.start) else {
            continue;
        };
        let around = project.condition_at(file, include.start);
        for (header, when) in headers {
            if let Some(sureness) = sureness(kind) {
                let when = shown(&Condition::all([around.clone(), when]));
                let start = include.start as u32;
                out.add_include(points.of(header), start, sureness, when.as_deref());
            }
        }
    }
}

fn add_uses(out: &mut FileLinks, name: &str, used: &Used, found: &[Found]) {
    for one in found {
        out.add_use(NewUse {
            to: one.to,
            name,
            start: used.start() as u32,
            sureness: one.sureness,
            target: one.target,
            when: one.when.as_deref(),
        });
    }
}

/// The calls through a field, or through a variable.
fn add_possible(
    points: &Points,
    file: FileId,
    used: &Used,
    around: &Condition,
    out: &mut FileLinks,
) {
    let project = points.project;
    if !matches!(
        used.kind,
        UseKind::FieldCall | UseKind::PointerCall | UseKind::Call
    ) {
        return;
    }
    let called = project.pointers();
    let Some(called) = called.and_then(|all| all.called(project, file, used)) else {
        return;
    };
    let sides = called.functions.iter().filter(|place| place.file != file);
    let sides = sides.map(|&place| Side {
        to: points.of(place.file),
        sureness: Sureness::Possible,
        target: Target::Definition,
        when: project.condition(place).into_owned(),
    });
    add_uses(out, &called.name, used, &together(sides.collect(), around));
}

/// What is in the same file is left out.
fn resolve(points: &Points, file: FileId, around: &Condition, links: &Links) -> Vec<Found> {
    let project = points.project;
    let mut sides = Vec::new();
    if let Some(sureness) = sureness(links.kind) {
        let others = links.list.iter().filter(|link| link.place.file != file);
        sides.extend(others.map(|link| Side {
            to: points.of(link.place.file),
            sureness,
            target: Target::Definition,
            when: link.condition.clone(),
        }));
        sides.extend(links.elsewhere.iter().map(|&place| Side {
            to: points.of_path(project.other_name(place).0),
            sureness,
            target: Target::Definition,
            when: Condition::Always,
        }));
    }
    for place in links.declared.iter().filter(|place| place.file != file) {
        // The only declaration of the headers of the file is the right one, even when nobody knows which definition is.
        let is_sure = links.declared.len() == 1 && project.sees(file, place.file);
        sides.push(Side {
            to: points.of(place.file),
            sureness: match is_sure {
                true => Sureness::Certain,
                false => sureness(links.kind).unwrap_or(Sureness::CantTell),
            },
            target: Target::Declaration,
            when: project.condition(*place).into_owned(),
        });
    }
    together(sides, around)
}

/// A file can have several definitions of a name, one for each side of an `#if`: this is one use, in all their builds. What a
/// file also declares says nothing more.
fn together(mut sides: Vec<Side>, around: &Condition) -> Vec<Found> {
    sides.sort_by_key(|side| (side.to, side.target));
    let files = sides.chunk_by(|one, other| one.to == other.to);
    let found = files.map(|same| {
        let first = &same[0];
        let own = same.iter().take_while(|side| side.target == first.target);
        let when = Condition::any(own.map(|side| side.when.clone()));
        Found {
            to: first.to,
            sureness: first.sureness,
            target: first.target,
            when: shown(&Condition::all([around.clone(), when])),
        }
    });
    found.collect()
}
