//! What a project made with Kbuild gives: its program, its modules, its libraries and its images.

use std::collections::BTreeMap;
use std::rc::Rc;

use super::{Found, GOAL, Goes, Reached};
use crate::conditions::{Conditions, When};
use crate::make::Product;
use crate::text::Word;
use crate::{Place, ProductKind};

/// The files of a product, by path.
#[derive(Default)]
struct Files {
    kind: Option<ProductKind>,
    place: Place,
    files: BTreeMap<Rc<str>, When>,
    libraries: BTreeMap<Rc<str>, When>,
}

/// `program` has all that is in the kernel.
pub(super) fn read(conditions: &mut Conditions, found: &Found, program: &str) -> Vec<Product> {
    let mut all: BTreeMap<Rc<str>, Files> = BTreeMap::new();
    let mut kernel = Files::default();
    for one in &found.compiled {
        let reached = found.reached.get(&one.folder).copied();
        let reached = reached.unwrap_or(Reached::NEVER);
        let folder = &found.folders[&one.folder];
        for &part in &one.parts {
            let part = &folder.files[part];
            let around = match part.object.goes {
                Goes::Kernel => reached.linked,
                _ => reached.when,
            };
            let when = conditions.and(around, part.file.when);
            if when == When::NEVER {
                continue;
            }
            let folder = one.folder.split(GOAL).next().unwrap_or_default();
            let inside = |name: &str| match folder {
                "" => format!("{}{name}", found.top),
                _ => format!("{}{folder}/{name}", found.top),
            };
            let (path, kind) = match &part.object.goes {
                Goes::Kernel => {
                    kernel.add(conditions, &one.file, when);
                    continue;
                }
                Goes::Library => {
                    let path: Rc<str> = inside("lib.a").into();
                    let linked = conditions.and(reached.linked, part.file.when);
                    let known = kernel.libraries.entry(path.clone()).or_insert(When::NEVER);
                    *known = conditions.or(*known, linked);
                    (path, ProductKind::StaticLibrary)
                }
                Goes::Module(name) => (inside(&format!("{name}.ko")).into(), ProductKind::Module),
                Goes::Goal(path) if path.ends_with(".o") => continue,
                Goes::Goal(path) => (format!("{}{path}", found.top).into(), ProductKind::Image),
                Goes::Program(name) => (inside(name).into(), ProductKind::Program),
                Goes::Elsewhere => continue,
            };
            let files = all.entry(path).or_default();
            files.kind = Some(kind);
            files.place = one.place.clone();
            files.add(conditions, &one.file, when);
        }
    }
    let mut products = Vec::new();
    products.extend(kernel.finish(conditions, program.into(), Some(When::ALWAYS)));
    for (path, files) in all {
        products.extend(files.finish(conditions, path, None));
    }
    products
}

impl Files {
    fn add(&mut self, conditions: &mut Conditions, file: &Rc<str>, when: When) {
        let known = self.files.entry(file.clone()).or_insert(When::NEVER);
        *known = conditions.or(*known, when);
    }

    /// `built` is when this one is built, if it isn't said by its files.
    fn finish(
        self,
        conditions: &mut Conditions,
        path: Rc<str>,
        built: Option<When>,
    ) -> Option<Product> {
        let mut any = When::NEVER;
        if built.is_none() {
            for when in self.files.values() {
                any = conditions.or(any, *when);
            }
        }
        let known = built.unwrap_or(any);
        let mut inside = |list: BTreeMap<Rc<str>, When>| {
            let mut found = Vec::with_capacity(list.len());
            for (text, when) in list {
                if conditions.and(when, known) != When::NEVER {
                    found.push(Word::new(conditions.simplify(when, known), text));
                }
            }
            found
        };
        let files = inside(self.files);
        let libraries = inside(self.libraries);
        (!files.is_empty()).then(|| Product {
            path,
            kind: self.kind.unwrap_or(ProductKind::Program),
            place: self.place,
            when: known,
            files,
            libraries: libraries.into_iter().map(|word| (word, true)).collect(),
            missing: Vec::new(),
        })
    }
}
