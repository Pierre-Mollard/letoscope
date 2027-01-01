//! Which files of a project have changed on the disk since it was read, without reading them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use build_files::without_comments;
use c_linker::TextHash;
use c_parser::{Includes, Saved, is_template, saved_struct};

use super::left::{self, Leftovers};
use super::selected::is_made_by_configure;
use super::{Reader, files, has_other_names, in_parallel, is_c_file, is_other};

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
    /// Without its comments.
    code: Option<TextHash>,
}

/// All the files that were read to know how a project is built, from its folder. Those that are not there count too: a
/// build can make them later, such as `.config`.
pub type BuildFiles = HashMap<String, BuildFile>;

saved_struct!(BuildFile { stamp, text, code });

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
        let code = bytes
            .as_deref()
            .map(|bytes| match std::str::from_utf8(bytes) {
                Ok(text) => {
                    TextHash::new(without_comments(&path.to_string_lossy(), text).as_bytes())
                }
                Err(_) => TextHash::new(bytes),
            });
        (Self { stamp, text, code }, bytes)
    }
}

/// What has changed in the files that say how a project is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BuildChange {
    /// A build often writes the same text again.
    Nothing,
    /// Only comments: the build is the same, but what is written in these files can be on another line.
    Comments,
    Build,
}

/// What has changed in these files since the last time.
pub fn build_change(folder: &Path, files: &mut BuildFiles) -> BuildChange {
    let mut change = BuildChange::Nothing;
    for (path, file) in files {
        let path = folder.join(path);
        if Stamp::of(&path) != file.stamp {
            let (now, _) = BuildFile::read(&path);
            change = change.max(match () {
                _ if now.code != file.code => BuildChange::Build,
                _ if now.text != file.text => BuildChange::Comments,
                _ => BuildChange::Nothing,
            });
            *file = now;
        }
    }
    change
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
            leftovers: Leftovers::ALL,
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

/// The files of a project, each list in order.
#[derive(Clone, Debug, Default)]
pub struct Paths {
    /// All those that are read, or that a build file can look for.
    pub all: Vec<String>,
    /// Without those that only answer when nothing else does.
    pub first: Vec<String>,
    /// These ones.
    pub second: Arc<[Box<str>]>,
    /// The folders of the builds that made some files, even those that are left out.
    pub builds: BTreeSet<String>,
    pub folders: Folders,
}

/// The folders of a project, to see whether a file was added, removed or replaced without reading them again. A file that is
/// written in place doesn't count: nothing says it.
#[derive(Clone, Debug, Default)]
pub struct Folders {
    all: Vec<files::Folder>,
    dates: Dates,
}

/// The dates of all the folders of a project, as one number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dates(u64);

impl Dates {
    fn new(dates: impl Iterator<Item = Option<SystemTime>>) -> Self {
        let mut hasher = DefaultHasher::new();
        dates.for_each(|date| date.hash(&mut hasher));
        Self(hasher.finish())
    }
}

impl Folders {
    fn new(all: Vec<files::Folder>) -> Self {
        Self {
            dates: Dates::new(all.iter().map(|one| one.date)),
            all,
        }
    }

    /// When their files were listed.
    pub fn dates(&self) -> Dates {
        self.dates
    }

    /// A new folder is in one that has another date, so the same ones are enough.
    pub fn dates_now(&self) -> Dates {
        Dates::new(self.all.iter().map(|one| files::date_of(&one.path)))
    }

    /// Whether something that counts is different in the folders that have another date: an editor and a build also write files
    /// that nobody reads. `stamps` are the files that are known. The folders where nothing is different are then as new.
    pub fn have_changed(&mut self, stamps: &Stamps) -> bool {
        for folder in &mut self.all {
            let date = files::date_of(&folder.path);
            if date == folder.date {
                continue;
            }
            let Ok(entries) = fs::read_dir(&folder.path) else {
                return true;
            };
            let mut names = files::Names::default();
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                names.add(&name);
                let known = stamps.get(&format!("{}{name}", folder.inside));
                if known.is_some_and(|known| *known != Stamp::of(&entry.path())) {
                    return true;
                }
            }
            if names.end() != folder.names {
                return true;
            }
            folder.date = date;
        }
        self.dates = Dates::new(self.all.iter().map(|one| one.date));
        false
    }
}

/// The files with a whole word, among these ones of a project.
pub fn files_with_word(folder: &Path, paths: &[String], word: &str) -> Vec<String> {
    let is_letter = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let found = in_parallel(paths, |path| {
        let bytes = fs::read(folder.join(path)).unwrap_or_default();
        let (word, mut start) = (word.as_bytes(), 0);
        while let Some(at) = find(&bytes[start..], word) {
            let (first, end) = (start + at, start + at + word.len());
            let is_inside = first > 0 && is_letter(bytes[first - 1])
                || bytes.get(end).is_some_and(|byte| is_letter(*byte));
            if !is_inside {
                // As a picture, or a library.
                return Ok(!bytes.iter().take(8000).any(|byte| *byte == 0));
            }
            start = first + 1;
        }
        Ok(false)
    });
    let found = found.expect("no error is given");
    let found = paths.iter().zip(found).filter(|(_, has_word)| *has_word);
    found.map(|(path, _)| path.clone()).collect()
}

/// Where a text has another one.
fn find(text: &[u8], other: &[u8]) -> Option<usize> {
    let &first = other.first()?;
    let mut start = 0;
    loop {
        let at = start + text[start..].iter().position(|byte| *byte == first)?;
        if text[at..].starts_with(other) {
            return Some(at);
        }
        start = at + 1;
    }
}

/// Looks at all the files. `is_known` says whether a file that has changed has a content that the project already has.
pub fn difference(
    reader: &Reader,
    (old, old_second): (&Stamps, &[Box<str>]),
    build: &mut BuildFiles,
    is_known: impl Fn(&str) -> bool,
) -> io::Result<(Difference, Stamps, Folders)> {
    let Paths {
        all,
        second,
        folders,
        ..
    } = paths(reader)?;
    let folder = reader.folder;
    let stamps = in_parallel(&all, |path| Ok(Stamp::of(&folder.join(path))))?;
    let stamps: Stamps = all.into_iter().zip(stamps).collect();
    let is_same_list = *second == *old_second
        && stamps.len() == old.len()
        && stamps.keys().all(|path| old.contains_key(path));
    if !is_same_list || build_change(folder, build) == BuildChange::Build {
        return Ok((Difference::More, stamps, folders));
    }
    let changed = stamps.iter().filter(|(path, stamp)| old[*path] != **stamp);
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
    Ok((found, stamps, folders))
}

/// The files of a project on the disk. What another build made is left out, and so are the folders of headers that the user gives:
/// they are read with the headers of the system.
pub fn paths(reader: &Reader) -> io::Result<Paths> {
    let (folder, leftovers) = (reader.folder, reader.leftovers);
    let given = reader.include.iter();
    let given = given.filter_map(|path| path.strip_prefix(folder).ok()?.to_str());
    let given: Vec<&str> = given.filter(|path| !path.is_empty()).collect();
    // `lib.h` for `sdk/lib.h`, when the user gives `sdk`.
    let in_given = |path: &str| {
        let mut folders = given.iter();
        folders.find_map(|folder| Some(path.strip_prefix(folder)?.strip_prefix('/')?.to_owned()))
    };
    let files::Listed {
        mut first,
        mut second,
        made,
        folders,
    } = files::of_project(folder)?;
    let builds = left::folders_of_builds(first.iter().chain(&second));
    let mut others = BTreeSet::new();
    let headers = second.iter().filter(|path| path.ends_with(".h"));
    let of_user: HashSet<String> = headers.filter_map(|path| in_given(path)).collect();
    second.retain(|path| {
        // Another file with the same path would only be a guess.
        let mut ends = path.match_indices('/').map(|(at, _)| &path[at + 1..]);
        if !of_user.is_empty() && ends.any(|end| of_user.contains(end)) {
            return false;
        }
        // Nothing says it of a library that is only left out by a `.gitignore`.
        let build = left::around(&builds, path);
        let build = build.or(made.has(path).then_some(""));
        let is_kept = build.is_none_or(|build| leftovers.has(build));
        others.extend(build.map(str::to_owned));
        is_kept
    });
    // `config.mak` is one build, among all of them.
    first.retain(|path| !is_made_by_configure(folder, path));
    // A build file there only says what one build does.
    second.retain(|path| is_read(path) || left::can_be_generated(path));
    let mut all = first.clone();
    all.extend(second.iter().cloned());
    all.sort();
    Ok(Paths {
        all,
        first,
        second: second.into_iter().map(Into::into).collect(),
        folders: Folders::new(folders),
        builds: others,
    })
}

/// Whether something of a file is read for the links. Nobody reads the others, such as a documentation.
fn is_read(path: &str) -> bool {
    is_c_file(path) || is_template(path) || is_other(path) || has_other_names(path)
}
