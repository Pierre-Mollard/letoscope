//! Which files a file really uses, and which ones use it.

use std::fmt::Write as _;
use std::io;

use c_linker::{FileUse, Targets, View, files_using};

use crate::ask::{Asked, count, kind_name};

pub fn files(asked: &Asked, path: &str) -> io::Result<String> {
    let id = match asked.file(path) {
        Ok(id) => id,
        Err(error) => return Ok(error),
    };
    let project = asked.project();
    let used = View::new(project, id).files_used();
    let targets = Targets::new(project, project.places(id));
    let mut using = files_using(project, &targets, &asked.uses_of(&targets)?);
    using.retain(|one| one.file != id);
    let mut out = String::new();
    let _ = writeln!(out, "{path} uses {}", count(used.len(), "file"));
    add(asked, &mut out, &used);
    let _ = writeln!(out, "{path} is used by {}", count(using.len(), "file"));
    add(asked, &mut out, &using);
    Ok(out)
}

fn add(asked: &Asked, out: &mut String, files: &[FileUse]) {
    for one in files {
        let mut names = Vec::new();
        if one.defined > 0 {
            names.push(format!("{} defined", one.defined));
        }
        if one.declared > 0 {
            names.push(format!("{} declared", one.declared));
        }
        let (path, kind) = (asked.path(one.file), kind_name(one.kind));
        let _ = writeln!(out, "    {path}   {}   {kind}", names.join(", "));
    }
}
