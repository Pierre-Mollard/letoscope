//! Which files of a project have changed on the disk since it was read, without reading them.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use c_linker::TextHash;
use c_parser::{Includes, Saved, is_template, saved_struct};

use super::left::Leftovers;
use super::{Modes, files, has_other_names, in_parallel, is_c_file, is_other};

/// Says whether a file of the disk has changed, without reading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<SystemTime>,
    /// When the system has changed something of it for the last time: a program can't choose it. Only on Unix.
    touched: Option<(i64, i64)>,
    size: u64,
}

impl Stamp {
    /// `None` when the file isn't there.
    pub fn of(path: &Path) -> Option<Self> {
        let found = fs::metadata(path).ok()?;
        #[cfg(unix)]
        let touched = {
            use std::os::unix::fs::MetadataExt;
            Some((found.ctime(), found.ctime_nsec()))
        };
        #[cfg(not(unix))]
        let touched = None;
        Some(Self {
            modified: found.modified().ok(),
            touched,
            size: found.len(),
        })
    }

    /// Whether the file is older than a moment by some seconds. Otherwise, it can have changed again since then with the same
    /// stamp: the clock of a disk is not always precise.
    fn is_before(&self, moment: SystemTime) -> bool {
        const LONG: Duration = Duration::from_secs(3);
        let limit = moment.checked_sub(LONG).unwrap_or(UNIX_EPOCH);
        let since = |time: SystemTime| time.duration_since(UNIX_EPOCH).unwrap_or_default();
        let touched = self.touched.map_or(0, |(seconds, _)| seconds);
        self.modified.is_some_and(|modified| modified < limit)
            && touched < since(limit).as_secs() as i64
    }
}

impl Saved for Stamp {
    fn save(&self, out: &mut Vec<u8>) {
        let since = |time: SystemTime| time.duration_since(UNIX_EPOCH).ok();
        let modified = self.modified.and_then(since);
        let modified = modified.map(|time| (time.as_secs(), time.subsec_nanos()));
        let touched = self.touched;
        let touched = touched.map(|(seconds, nanos)| (seconds as u64, nanos as u32));
        modified.save(out);
        touched.save(out);
        self.size.save(out);
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        let modified = Option::<(u64, u32)>::load(from)?;
        let touched = Option::<(u64, u32)>::load(from)?;
        let modified = modified.map(|(seconds, nanos)| Duration::new(seconds, nanos));
        Some(Self {
            modified: modified.map(|time| UNIX_EPOCH + time),
            touched: touched.map(|(seconds, nanos)| (seconds as i64, nanos.into())),
            size: u64::load(from)?,
        })
    }
}

/// What the first part of the reading of a project needs from a file. It is in the index, so a file that has the same stamp isn't read.
#[derive(Clone, Debug)]
pub struct Summary {
    /// `None` when it can't say later whether the file is the same.
    stamp: Option<Stamp>,
    pub text: TextHash,
    /// The `#include` lines, as [`Includes::find`] sees them.
    pub includes: Includes,
}

saved_struct!(Summary {
    stamp,
    text,
    includes
});

impl Summary {
    /// `stamp` is from before this moment, when the file was read.
    pub fn new(path: &str, bytes: &[u8], stamp: Option<Stamp>, moment: SystemTime) -> Self {
        Self {
            stamp: stamp.filter(|stamp| stamp.is_before(moment)),
            text: TextHash::new(bytes),
            includes: Includes::find(path, bytes),
        }
    }

    pub fn is_for(&self, stamp: &Option<Stamp>) -> bool {
        self.stamp.is_some() && self.stamp == *stamp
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
/// build can make them later, such as `.config`.
pub type BuildFiles = HashMap<String, BuildFile>;

saved_struct!(BuildFile { stamp, text });

impl BuildFile {
    /// The same for an index, that is read much later than this moment.
    pub fn for_later(self, moment: SystemTime) -> Self {
        Self {
            stamp: self.stamp.filter(|stamp| stamp.is_before(moment)),
            ..self
        }
    }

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
    /// The builds whose files can be read.
    pub leftovers: Leftovers,
}

impl BuildTexts {
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: folder.to_owned(),
            asked: Arc::default(),
            leftovers: Leftovers::All,
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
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
    /// Nothing, or only the content of these files, in C or in another language: [`update`](super::update) is enough for them.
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

/// The files that git doesn't track, without those that it leaves out.
pub fn untracked_files(folder: &Path) -> Vec<String> {
    let found = git(
        folder,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    );
    let found = found.unwrap_or_default();
    let found = found.split('\0').filter(|path| !path.is_empty());
    found.map(str::to_owned).collect()
}

/// The files that git doesn't track and that match one of these patterns, even those that it leaves out.
pub fn untracked(folder: &Path, patterns: &[&str]) -> Vec<String> {
    let mut arguments = vec!["ls-files", "--others", "-z", "--"];
    arguments.extend(patterns);
    let found = git(folder, &arguments).unwrap_or_default();
    let found = found.split('\0').filter(|path| !path.is_empty());
    found.map(str::to_owned).collect()
}

/// The files with a whole word, those that git doesn't track included. `None` when the folder isn't in git.
pub fn files_with_word(folder: &Path, word: &str) -> Option<Vec<String>> {
    let mut command = Command::new("git");
    command.arg("-C").arg(folder);
    command.args(["grep", "--untracked", "-lwIzF", "-e", word]);
    let output = command.output().ok()?;
    // 1 is for no file at all.
    if !matches!(output.status.code(), Some(0 | 1)) {
        return None;
    }
    let found = String::from_utf8_lossy(&output.stdout).into_owned();
    let found = found.split('\0').filter(|path| !path.is_empty());
    Some(found.map(str::to_owned).collect())
}

/// The files that are not the same as in the last commit: those that changed, those that are gone, and those that git doesn't track
/// yet. `None` when the folder isn't in git, or when there is no commit.
pub fn changed_files(folder: &Path) -> Option<Vec<String>> {
    let changed = git(
        folder,
        &[
            "diff",
            "--name-only",
            "--relative",
            "--no-renames",
            "-z",
            "HEAD",
            "--",
        ],
    )?;
    let changed = changed.split('\0').filter(|path| !path.is_empty());
    let mut all: Vec<String> = changed.map(str::to_owned).collect();
    all.extend(untracked_files(folder));
    all.sort();
    all.dedup();
    Some(all)
}

/// The text of a file in the last commit. `None` when git doesn't have it.
pub fn committed(folder: &Path, path: &str) -> Option<Vec<u8>> {
    let mut git = Command::new("git");
    let place = format!("HEAD:./{path}");
    let output = git
        .arg("-C")
        .arg(folder)
        .args(["cat-file", "blob", &place])
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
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
    let is_read = |path: &str| {
        is_c_file(path) || is_template(path) || is_other(path) || has_other_names(path)
    };
    let changed = changed.filter(|(path, _)| is_read(path) && !is_known(path));
    let mut changed: Vec<String> = changed.map(|(path, _)| path.clone()).collect();
    changed.sort();
    /// With more files, reading all of them together is faster.
    const MOST: usize = 50;
    let is_code = |path: &String| {
        let has_no_reader = path.ends_with(".c") || has_other_names(path) && !is_c_file(path);
        has_no_reader && stamps[path].is_some()
    };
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
        // It is one build, among all of them.
        paths.retain(|path| !crate::selected::is_made_by_configure(folder, path));
    }
    Ok(paths)
}
