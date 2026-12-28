//! Counts the links of a whole project.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;

use c_linker::{LinkKind, Project, Used, View};
use c_parser::UseKind;

use crate::ask::kind_name;
use crate::load::in_parallel;

const GROUPS: [&str; 7] = [
    "calls",
    "calls through a field",
    "types",
    "macros",
    "values",
    "tests in #if",
    "includes",
];
const KINDS: [LinkKind; 5] = [
    LinkKind::Certain,
    LinkKind::DependsOnBuild,
    LinkKind::Possible,
    LinkKind::CantTell,
    LinkKind::Outside,
];

/// How many missing headers are printed.
const SHOWN: usize = 20;

#[derive(Default)]
struct Counts {
    /// For each group, then each kind of link.
    links: [[usize; KINDS.len()]; GROUPS.len()],
    /// The headers that are not in the project, and how many files include them.
    missing: BTreeMap<String, usize>,
}

fn group(used: &Used) -> usize {
    match used.kind {
        _ if used.is_test() => 5,
        UseKind::Call | UseKind::PointerCall => 0,
        UseKind::FieldCall => 1,
        UseKind::Type | UseKind::Struct | UseKind::Union | UseKind::Enum => 2,
        UseKind::Macro => 3,
        UseKind::Value | UseKind::ValueOrType => 4,
    }
}

fn number(kind: LinkKind) -> usize {
    KINDS
        .iter()
        .position(|one| *one == kind)
        .unwrap_or_default()
}

pub fn check(project: &Project) -> io::Result<String> {
    let files: Vec<_> = project.files().collect();
    let found = in_parallel(&files, |&id| {
        let file = project.file(id);
        let view = View::new(project, id);
        let mut counts = Counts::default();
        for used in file.uses() {
            if used.is_local() {
                continue;
            }
            let kind = match used.kind {
                UseKind::FieldCall if project.pointers().is_none() => LinkKind::CantTell,
                _ => view
                    .links(used)
                    .map_or(LinkKind::Outside, |links| links.kind),
            };
            counts.links[group(used)][number(kind)] += 1;
        }
        for (_, text) in file.computed_includes() {
            counts.links[GROUPS.len() - 1][number(LinkKind::Outside)] += 1;
            *counts.missing.entry(text.to_owned()).or_default() += 1;
        }
        for include in file.includes() {
            let Some((kind, _)) = view.include_at(include.start) else {
                continue;
            };
            counts.links[GROUPS.len() - 1][number(kind)] += 1;
            if kind == LinkKind::Outside {
                let name = match include.is_local {
                    true => format!("\"{}\"", include.path),
                    false => format!("<{}>", include.path),
                };
                *counts.missing.entry(name).or_default() += 1;
            }
        }
        Ok(counts)
    })?;
    let mut total = Counts::default();
    for counts in found {
        for (all, one) in total.links.iter_mut().zip(counts.links) {
            for (all, one) in all.iter_mut().zip(one) {
                *all += one;
            }
        }
        for (name, count) in counts.missing {
            *total.missing.entry(name).or_default() += count;
        }
    }
    Ok(describe(files.len(), &total))
}

fn describe(files: usize, total: &Counts) -> String {
    let mut out = format!("{files} files\n\n{:<24}{:>12}", "", "total");
    for kind in KINDS {
        let _ = write!(out, "{:>22}", kind_name(kind));
    }
    out.push('\n');
    for (group, counts) in GROUPS.iter().zip(&total.links) {
        let all: usize = counts.iter().sum();
        let _ = write!(out, "{group:<24}{all:>12}");
        for count in counts {
            let share = 100.0 * *count as f64 / all.max(1) as f64;
            let _ = write!(out, "{:>21.1}%", share);
        }
        out.push('\n');
    }
    let mut missing: Vec<_> = total.missing.iter().collect();
    missing.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
    let _ = writeln!(
        out,
        "\n{} headers are not in the project. The most included ones, with the number of files:",
        missing.len()
    );
    for (name, count) in missing.iter().take(SHOWN) {
        let _ = writeln!(out, "{count:>8}  {name}");
    }
    out
}
