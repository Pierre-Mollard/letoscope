//! What the files in other languages use: assembly, linker scripts and device trees.

use std::collections::HashMap;

use c_linker::{FileId, NameId, OtherFile, OtherKind, OtherName, Project};
use model::{FileLinks, FileNumber, NewUse, Sureness, Target};

use crate::{Points, shown, sureness};

/// Where the C code gives a text to a field or to a macro. It is how a device tree finds its drivers.
pub struct Devices<'p> {
    texts: HashMap<&'p str, Vec<Given>>,
}

struct Given {
    file: FileId,
    /// `None` when a macro gets it.
    field: Option<NameId>,
    start: u32,
}

impl<'p> Devices<'p> {
    pub fn new(project: &'p Project) -> Self {
        let mut texts: HashMap<&str, Vec<Given>> = HashMap::new();
        // Only the texts that another language has: there are a lot of them.
        for file in project.files() {
            for (text, field, start) in project.texts_given_by(file) {
                if !project.elsewhere(text).is_empty() {
                    let given = Given { file, field, start };
                    texts.entry(text).or_default().push(given);
                }
            }
        }
        Self { texts }
    }
}

pub fn add(points: &Points, devices: &Devices, file: &OtherFile, out: &mut FileLinks) {
    for one in &file.names {
        match one.kind {
            OtherKind::Symbol if one.is_definition => {}
            OtherKind::Symbol => add_symbol(points, &file.path, one, out),
            OtherKind::Text(field) => {
                let field = points.project.find_name(field);
                add_device(points, devices, one, field, out);
            }
        }
    }
}

fn add_symbol(points: &Points, path: &str, one: &OtherName, out: &mut FileLinks) {
    let project = points.project;
    let links = project.links_from(path, one);
    let Some(sureness) = sureness(links.kind) else {
        return;
    };
    for link in &links.list {
        let to = points.of(link.place.file);
        add_one(out, one, to, sureness, shown(&link.condition));
    }
    for &place in &links.elsewhere {
        let to = points.of_path(project.other_name(place).0);
        add_one(out, one, to, sureness, None);
    }
}

fn add_device(
    points: &Points,
    devices: &Devices,
    one: &OtherName,
    field: Option<NameId>,
    out: &mut FileLinks,
) {
    let all = devices.texts.get(&*one.name).into_iter().flatten();
    let drivers = all.filter(|given| given.field.is_none() || given.field == field);
    let drivers: Vec<_> = drivers.collect();
    let sureness = match drivers.len() {
        1 => Sureness::Certain,
        _ => Sureness::DependsOnBuild,
    };
    for given in drivers {
        let when = points
            .project
            .condition_at(given.file, given.start as usize);
        add_one(out, one, points.of(given.file), sureness, shown(when));
    }
}

fn add_one(
    out: &mut FileLinks,
    one: &OtherName,
    to: FileNumber,
    sureness: Sureness,
    when: Option<String>,
) {
    out.add_use(NewUse {
        to,
        name: &one.name,
        start: one.start,
        sureness,
        target: Target::Definition,
        when: when.as_deref(),
    });
}
