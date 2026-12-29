//! Which `#include`s are useful.

use std::fmt::Write as _;
use std::io;

use c_linker::{FileId, IncludeUse, Usefulness, View};

use crate::ask::{Asked, count};
use crate::load::in_parallel;

/// How many names are printed for one `#include`.
const SHOWN: usize = 5;

const ALL: [Usefulness; 7] = [
    Usefulness::Used,
    Usefulness::CantTell,
    Usefulness::ForItsIncludes,
    Usefulness::ForOthers,
    Usefulness::Useless,
    Usefulness::Kept,
    Usefulness::Outside,
];

fn usefulness_name(usefulness: Usefulness) -> &'static str {
    match usefulness {
        Usefulness::Used => "used",
        Usefulness::CantTell => "can't tell",
        Usefulness::ForItsIncludes => "only for what it includes",
        Usefulness::ForOthers => "only for the files that include this one",
        Usefulness::Useless => "useless",
        Usefulness::Kept => "useless, but a comment says to keep it",
        Usefulness::Outside => "outside the project",
    }
}

/// All the `#include`s of a file, or for a folder those that the files don't use themselves.
pub fn includes(asked: &Asked, path: &str) -> io::Result<String> {
    let project = asked.project();
    let mut out = String::new();
    if let Ok(file) = asked.file(path) {
        for one in View::new(project, file).include_uses() {
            let _ = write!(out, "    ");
            add_line(asked, &mut out, file, &one)?;
        }
        return Ok(out);
    }
    let folder = path.trim_start_matches("./").trim_end_matches('/');
    let is_inside = |file: &FileId| {
        let rest = asked.path(*file).strip_prefix(folder);
        folder.is_empty() || folder == "." || rest.is_some_and(|rest| rest.starts_with('/'))
    };
    let files: Vec<_> = project.files().filter(is_inside).collect();
    if files.is_empty() {
        return Ok(format!(
            "{path} is not a C file or a folder of the project\n"
        ));
    }
    let found = in_parallel(&files, |&file| Ok(View::new(project, file).include_uses()))?;
    let mut counts = [0; ALL.len()];
    for (&file, uses) in files.iter().zip(&found) {
        for one in uses {
            let number = ALL.iter().position(|kind| *kind == one.usefulness);
            counts[number.unwrap_or_default()] += 1;
            let is_shown = matches!(
                one.usefulness,
                Usefulness::ForItsIncludes | Usefulness::ForOthers | Usefulness::Useless
            );
            if is_shown {
                let _ = write!(out, "{}:", asked.path(file));
                add_line(asked, &mut out, file, one)?;
            }
        }
    }
    let _ = writeln!(out, "{}", count(files.len(), "file"));
    for (kind, count) in ALL.iter().zip(counts) {
        let _ = writeln!(out, "{count:>8}  {}", usefulness_name(*kind));
    }
    Ok(out)
}

/// `12  #include "ae.h"   used: aeMain, aeStop and 3 others`
fn add_line(asked: &Asked, out: &mut String, file: FileId, one: &IncludeUse) -> io::Result<()> {
    let (project, text) = (asked.project(), asked.text(file)?);
    let line = text.position(one.start).0;
    let _ = write!(
        out,
        "{line}  {}   {}",
        text.line(line),
        usefulness_name(one.usefulness)
    );
    let lines = one.if_stays.iter();
    let lines: Vec<_> = lines
        .map(|&start| text.position(start).0.to_string())
        .collect();
    match &lines[..] {
        [] => {}
        [line] => _ = write!(out, ", if line {line} stays"),
        [first @ .., last] => {
            let _ = write!(out, ", if lines {} and {last} stay", first.join(", "));
        }
    }
    let shown = one.names.iter().take(SHOWN);
    let shown: Vec<_> = shown.map(|&name| project.name(name)).collect();
    if !shown.is_empty() {
        let _ = write!(out, ": {}", shown.join(", "));
    }
    if one.names.len() > SHOWN {
        let _ = write!(out, " and {}", count(one.names.len() - SHOWN, "other"));
    }
    if let [first, others @ ..] = one.from.as_slice() {
        let link = match one.usefulness {
            Usefulness::ForOthers => "in",
            _ => "from",
        };
        let _ = write!(out, "   {link} {}", asked.path(*first));
        if !others.is_empty() {
            let _ = write!(out, " and {}", count(others.len(), "other"));
        }
    }
    out.push('\n');
    Ok(())
}
