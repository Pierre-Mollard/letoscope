//! The files of a project on the disk.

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
