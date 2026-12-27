//! Which files of a project have changed on the disk since it was read, without reading them.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use c_linker::TextHash;
use c_parser::is_template;

use super::{Modes, files, in_parallel, is_c_file, is_other};

/// Says whether a file of the disk has changed, without reading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<SystemTime>,
    size: u64,
}

impl Stamp {
    /// `None` when the file isn't there.
    pub fn of(path: &Path) -> Option<Self> {
        let found = fs::metadata(path).ok()?;
        Some(Self {
            modified: found.modified().ok(),
            size: found.len(),
        })
    }
}

/// What all the files of a project were on the disk.
pub type Stamps = HashMap<String, Option<Stamp>>;

/// A file that says how the project is built, when it was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildFile {
    stamp: Option<Stamp>,
    text: Option<TextHash>,
}

/// All the files that were read to know how a project is built, from its folder. Those that are not there count too: a
/// build can make them later, such as `sdkconfig`.
pub type BuildFiles = HashMap<String, BuildFile>;

impl BuildFile {
    /// Its text comes with it.
    fn read(path: &Path) -> (Self, Option<Vec<u8>>) {
        // Before it is read: when it changes in the meantime, it is read again.
        let stamp = Stamp::of(path);
        let bytes = fs::read(path).ok();
        let text = bytes.as_deref().map(TextHash::new);
        (Self { stamp, text }, bytes)
    }
}

/// Whether one of these files has another text since the last time. A build often writes the same one again.
pub fn is_built_otherwise(folder: &Path, files: &mut BuildFiles) -> bool {
    let mut has_changed = false;
    for (path, file) in files {
        let path = folder.join(path);
        if Stamp::of(&path) != file.stamp {
            let (now, _) = BuildFile::read(&path);
            has_changed |= now.text != file.text;
            *file = now;
        }
    }
    has_changed
}

/// The texts of the files that say how a project is built. It remembers which ones were asked.
#[derive(Clone)]
pub struct BuildTexts {
    folder: PathBuf,
    asked: Arc<Mutex<BuildFiles>>,
}

impl BuildTexts {
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: folder.to_owned(),
            asked: Arc::default(),
        }
    }

    /// The text of a file, from the folder of the project.
    pub fn read(&self, path: &str) -> Option<String> {
        let (file, bytes) = BuildFile::read(&self.folder.join(path));
        let mut asked = self.asked.lock().expect("no thread stops here");
        // A file can be read several times: a change between them must be seen.
        asked.entry(path.to_owned()).or_insert(file);
        drop(asked);
        Some(String::from_utf8_lossy(&bytes?).into_owned())
    }

    /// The files that were asked until now.
    pub fn files(&self) -> BuildFiles {
        self.asked.lock().expect("no thread stops here").clone()
    }
}

/// What is different on the disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Difference {
    /// Nothing, or only the content of these `.c` files: [`update`](super::update) is enough for them.
    Code(Vec<String>),
    /// Something that the other files can depend on: a header, a build file, or a file that is new or not there anymore.
    More,
}

/// Runs git in a folder. `None` when it fails.
fn git(folder: &Path, arguments: &[&str]) -> Option<String> {
    let mut git = Command::new("git");
    let output = git.arg("-C").arg(folder).args(arguments).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then_some(text)
}

/// The file that git writes each time that it adds, removes or replaces files. `None` when the folder isn't in git.
pub fn index_of(folder: &Path) -> Option<PathBuf> {
    let path = git(folder, &["rev-parse", "--git-path", "index"])?;
    Some(folder.join(path.trim_end_matches('\n')))
}

/// Whether git leaves a file out: what a build makes.
pub fn is_ignored(folder: &Path, path: &str) -> bool {
    git(folder, &["check-ignore", "--quiet", "--", path]).is_some()
}

/// Looks at all the files. `added` are the ones that git doesn't track. `is_known` says whether a file that has changed
/// has a content that the project already has.
pub fn difference(
    folder: &Path,
    added: &[String],
    modes: Modes,
    (old, build): (&Stamps, &mut BuildFiles),
    is_known: impl Fn(&str) -> bool,
) -> io::Result<(Difference, Stamps)> {
    let paths = paths(folder, added, modes)?;
    let stamps = in_parallel(&paths, |path| Ok(Stamp::of(&folder.join(path))))?;
    let stamps: Stamps = paths.into_iter().zip(stamps).collect();
    let is_same_list =
        stamps.len() == old.len() && stamps.keys().all(|path| old.contains_key(path));
    if !is_same_list || is_built_otherwise(folder, build) {
        return Ok((Difference::More, stamps));
    }
    let changed = stamps.iter().filter(|(path, stamp)| old[*path] != **stamp);
    // Nobody reads the others, such as a documentation.
    let is_read = |path: &str| is_c_file(path) || is_template(path) || is_other(path);
    let changed = changed.filter(|(path, _)| is_read(path) && !is_known(path));
    let mut changed: Vec<String> = changed.map(|(path, _)| path.clone()).collect();
    changed.sort();
    /// With more files, reading all of them together is faster.
    const MOST: usize = 50;
    let is_code = |path: &String| path.ends_with(".c") && stamps[path].is_some();
    let is_simple = changed.len() <= MOST && changed.iter().all(is_code);
    let found = match is_simple || changed.is_empty() {
        true => Difference::Code(changed),
        false => Difference::More,
    };
    Ok((found, stamps))
}

/// The files of a project, in order.
pub fn paths(folder: &Path, added: &[String], modes: Modes) -> io::Result<Vec<String>> {
    let (mut paths, is_tracked) = files::of_project(folder, modes.only_tracked)?;
    let added = added.iter().filter(|path| folder.join(path).is_file());
    paths.extend(added.cloned());
    paths.sort();
    paths.dedup();
    if modes.templates_first && !is_tracked {
        files::remove_configured(folder, &mut paths);
    }
    Ok(paths)
}
