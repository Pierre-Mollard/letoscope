//! Reads the `meson.build` files of a project.
//!
//! The language has no function to define and no loop without an end, so its files are simply run, for all the
//! configurations at once: both sides of each `if` are read, each with its condition.

mod evaluator;
mod functions;
mod methods;
mod options;
mod syntax;
mod targets;
mod value;

use std::rc::Rc;

use evaluator::Evaluator;

use crate::conditions::{Conditions, Unknown, When};
use crate::files::Files;
use crate::hash::HashSet;
use crate::make::{Found, Ways};
use crate::{NotRead, Place};

pub(crate) const NAME: &str = "meson.build";

/// The longest condition that is made shorter with what the project refuses.
const MOST_SIMPLIFIED: usize = 200;

pub(crate) fn read(conditions: &mut Conditions, files: &Files) -> Found {
    let mut found = Found::default();
    // Those of `packagefiles` are for projects that Meson downloads.
    let is_ours = |path: &&str| {
        path.rsplit('/').next() == Some(NAME) && !path.contains("subprojects/packagefiles/")
    };
    let mut paths: Vec<&str> = files.paths().filter(is_ours).collect();
    if paths.is_empty() {
        return found;
    }
    // The first one is the most outside: it reads the others.
    paths.sort_by_key(|path| (path.matches('/').count(), *path));
    let root = conditions.unknown(Unknown::Text("the folder of the project".into()));
    let mut known: HashSet<Rc<str>> = HashSet::default();
    let mut ways = Ways::default();
    for path in paths {
        if known.contains(path) {
            continue;
        }
        let folder = path.strip_suffix(NAME).unwrap_or(path);
        let folder = folder.trim_end_matches('/');
        let place = Place {
            file: path.into(),
            line: 0,
        };
        let text = files.text(path).unwrap_or_default();
        let is_project = text
            .lines()
            .any(|line| line.trim_start().starts_with("project("));
        if !is_project {
            found.not_read.push(NotRead {
                place,
                reason: "a meson.build that no other one adds".into(),
            });
            continue;
        }
        let mut all = Evaluator::new(conditions, files, root, folder);
        all.read_folder(folder, When::ALWAYS);
        if all.conditions.are_many() {
            all.report("there are too many options: the rest is not read");
        }
        all.add_products();
        known.extend(all.known.drain());
        let refused = all.refused;
        let valid = all.conditions.not(refused);
        found.not_read.append(&mut all.not_read);
        let (compiled, products) = (
            std::mem::take(&mut all.compiled),
            std::mem::take(&mut all.products),
        );
        if refused != When::NEVER {
            found
                .refused
                .push((path.into(), conditions.describe(refused)));
        }
        if valid == When::NEVER {
            continue;
        }
        for mut one in compiled {
            conditions.start_line();
            // The others are too long to be written: only the names of their options are shown.
            if conditions.length(one.when) <= MOST_SIMPLIFIED {
                one.simplify(conditions, valid);
            } else {
                let when = one.when;
                one.folders
                    .retain(|folder| !conditions.are_never_both(folder.when, when));
                one.macros
                    .retain(|one| !conditions.are_never_both(one.when, when));
            }
            if one.when != When::NEVER {
                ways.add(conditions, one);
            }
        }
        for mut product in products {
            conditions.start_line();
            if conditions.length(product.when) <= MOST_SIMPLIFIED {
                product.when = conditions.simplify(product.when, valid);
            }
            if product.when != When::NEVER {
                found.products.push(product);
            }
        }
    }
    conditions.end_lines();
    found.compiled = ways.list;
    found.not_read.sort();
    found.not_read.dedup();
    found
}
