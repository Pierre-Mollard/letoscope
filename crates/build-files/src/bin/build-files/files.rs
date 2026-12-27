//! The files of a project on the disk.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The paths of the files of a project, from its folder, in order. What a build left there is not a
/// part of the project: git doesn't know these files. Without git, all of them are given. The second value
/// says whether the files are only those that git tracks.
pub fn of_project(folder: &Path, only_tracked: bool) -> io::Result<(Vec<String>, bool)> {
    let tracked = only_tracked.then(|| tracked(folder)).flatten();
    let is_tracked = tracked.is_some();
    let mut paths = match tracked {
        Some(paths) => paths,
        None => everything(folder)?,
    };
    paths.sort();
    paths.dedup();
    Ok((paths, is_tracked))
}

/// Removes the headers and the Makefiles that `./configure` made from a template of the project. They only
/// show one configuration, and the template shows them all.
pub fn remove_configured(folder: &Path, paths: &mut Vec<String>) {
    let made = paths.iter().filter_map(|template| {
        let path = template.strip_suffix(".in")?;
        let name = path.rsplit('/').next().unwrap_or(path);
        // Those whose template is read.
        let ends = [".h", ".mk", ".mak"];
        let is_read = name == "Makefile" || ends.iter().any(|end| name.ends_with(end));
        let is_there = || paths.binary_search_by(|other| other.as_str().cmp(path));
        if !is_read || is_there().is_err() {
            return None;
        }
        let text = fs::read(folder.join(path)).ok()?;
        is_configured(&format!("{name}.in"), &text).then(|| path.to_owned())
    });
    let made: HashSet<_> = made.collect();
    paths.retain(|path| !made.contains(path));
}

/// Whether `./configure` made a file from a template with this name. It says it at the start:
/// `config.h.  Generated from config.h.in by configure.`
pub fn is_configured(template: &str, text: &[u8]) -> bool {
    /// It can come after a license.
    const FIRST_LINES: usize = 50;
    let lines = text.split(|&byte| byte == b'\n').take(FIRST_LINES);
    let mut lines = lines.map(String::from_utf8_lossy);
    lines.any(|line| {
        // The way of Autoconf before 2.50.
        let is_old = line.contains("Generated automatically by configure");
        let from = line.split_once("Generated from ");
        let names = from.and_then(|(_, rest)| rest.split_once(" by configure"));
        let is_name = |other: &str| other.rsplit('/').next() == Some(template);
        // There can be several: `a.h.in, b.h.in`.
        let mut names = names
            .into_iter()
            .flat_map(|(names, _)| names.split([' ', ',']));
        // Between quotes, it is a text of the program.
        !line.contains('"') && (is_old || names.any(is_name))
    })
}

/// The files that git tracks. `None` when it doesn't know this folder.
fn tracked(folder: &Path) -> Option<Vec<String>> {
    let mut git = Command::new("git");
    git.arg("-C").arg(folder);
    git.args(["ls-files", "-z", "--cached", "--recurse-submodules"]);
    let output = git.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let paths = output.stdout.split(|&byte| byte == 0);
    let paths = paths.map(|path| String::from_utf8_lossy(path).into_owned());
    // Those that are deleted, but not yet for git, and the links.
    let is_file = |path: &String| {
        let found = fs::symlink_metadata(folder.join(path));
        !path.is_empty() && found.is_ok_and(|found| found.is_file())
    };
    let paths: Vec<_> = paths.filter(is_file).collect();
    (!paths.is_empty()).then_some(paths)
}

fn everything(folder: &Path) -> io::Result<Vec<String>> {
    let mut files = Vec::new();
    let mut left = vec![PathBuf::new()];
    while let Some(inside) = left.pop() {
        for entry in fs::read_dir(folder.join(&inside))? {
            let entry = entry?;
            let path = inside.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if entry.file_name() != ".git" {
                    left.push(path);
                }
            } else if kind.is_file() {
                files.push(path.to_string_lossy().into_owned());
            }
        }
    }
    Ok(files)
}
