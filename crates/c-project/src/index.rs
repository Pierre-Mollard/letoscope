//! The index of a project: what was read, on the disk, to start quickly the next time.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use std::{env, fs, io, iter, process, thread};

use c_linker::{Project, SavedProject, TextHash};
use c_parser::{Saved, saved_struct};

use super::disk::{BuildFile, Summary};
use super::in_parallel;
use super::system::SavedFolders;

/// The start of each file.
const START: &[u8] = b"index of letoscope\n";

/// The length of what is before the first part.
const HEAD: usize = 64;

/// What is known of each file of a project, by its path.
pub type Summaries = HashMap<Box<str>, Arc<Summary>>;

/// What an index says of the build files, to start before they are read again.
#[derive(Debug)]
pub struct SavedBuild {
    /// All the files that were read, and those that were not there.
    pub files: Vec<(String, BuildFile)>,
    /// The paths of all the files of the project: the build files can look for some of them.
    pub paths: TextHash,
    /// The folders of the headers of the system.
    pub folders: SavedFolders,
    /// Those that the user gave.
    pub given: Vec<String>,
    /// The builds whose files were used: see `Leftovers`.
    pub leftovers: String,
}

saved_struct!(SavedBuild {
    files,
    paths,
    folders,
    given,
    leftovers
});

/// What an index has besides the project.
#[derive(Debug, Default)]
pub struct ForIndex {
    pub summaries: Summaries,
    /// `None` when the next start has to wait for the build files.
    pub build: Option<SavedBuild>,
}

/// How many summaries are in each part.
const PART: usize = 5000;

/// A part of an index, on the disk.
struct Part {
    start: u64,
    length: usize,
    hash: TextHash,
}

/// An index whose parts are not read yet.
pub(crate) struct OpenIndex {
    path: PathBuf,
    build: Vec<Part>,
    summaries: Vec<Part>,
    project: Vec<Part>,
}

impl OpenIndex {
    /// `None` when the bytes are not those that were written.
    fn read(&self, parts: &[Part]) -> Option<Vec<Vec<u8>>> {
        let read = |part: &Part| {
            let mut file = fs::File::open(&self.path)?;
            file.seek(SeekFrom::Start(part.start))?;
            let mut bytes = vec![0; part.length];
            file.read_exact(&mut bytes)?;
            match TextHash::new(&bytes) == part.hash {
                true => Ok(bytes),
                false => Err(io::Error::other("it is broken")),
            }
        };
        in_parallel(parts, read).ok()
    }

    /// Everything but the project.
    pub fn others(&self) -> Option<ForIndex> {
        let build = self.read(&self.build)?;
        let build = Option::<SavedBuild>::load(&mut build.first()?.as_slice())?;
        let parts = self.read(&self.summaries)?;
        let load = |part: &Vec<u8>| Ok(Vec::<Summary>::load(&mut &part[..]));
        let found = in_parallel(&parts, load).ok()?.into_iter();
        let found = found.collect::<Option<Vec<_>>>()?.into_iter().flatten();
        let summaries = found.map(|one| (one.includes.path.clone(), Arc::new(one)));
        Some(ForIndex {
            summaries: summaries.collect(),
            build,
        })
    }

    pub fn project(&self) -> Option<SavedProject> {
        let parts = self.read(&self.project)?;
        // Those that nobody opens for a long time are removed.
        if let Ok(file) = fs::File::options().append(true).open(&self.path) {
            let _ = file.set_modified(SystemTime::now());
        }
        let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        SavedProject::read(&parts)
    }
}

fn save_summaries(summaries: Summaries) -> Vec<Vec<u8>> {
    let mut all: Vec<Arc<Summary>> = summaries.into_values().collect();
    all.sort_by(|one, other| one.includes.path.cmp(&other.includes.path));
    let parts = all.chunks(PART).map(|part| {
        let mut out = Vec::new();
        part.len().save(&mut out);
        part.iter().for_each(|one| one.save(&mut out));
        out
    });
    parts.collect()
}

/// A place on the disk for each project, out of its folder.
#[derive(Clone, Debug)]
pub struct IndexFile {
    path: PathBuf,
    /// What has to be the same: the project, and the program that wrote it.
    owner: String,
}

impl IndexFile {
    /// `None` when the user has no folder for that.
    pub fn of(project: &Path) -> Option<Self> {
        let folder = env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
        let folder = folder.filter(|path| path.is_absolute());
        let home = || Some(PathBuf::from(env::var_os("HOME")?).join(".cache"));
        Self::in_folder(&folder.or_else(home)?.join("letoscope"), project)
    }

    pub fn in_folder(folder: &Path, project: &Path) -> Option<Self> {
        let project = project.canonicalize().ok()?;
        let name = project.file_name().unwrap_or_default().to_string_lossy();
        let hash = TextHash::new(project.as_os_str().as_encoded_bytes());
        // Another version can read the same code in another way.
        let program = fs::read(env::current_exe().ok()?).ok()?;
        Some(Self {
            path: folder.join(format!("{name}-{hash}.index")),
            owner: format!("{}\n{}\n", project.display(), TextHash::new(&program)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn path_of_choice(&self) -> PathBuf {
        self.path.with_extension("build")
    }

    /// The build that the user has selected the last time, by its name.
    pub fn selected_build(&self) -> Option<String> {
        let text = fs::read_to_string(self.path_of_choice()).ok()?;
        let name = text.trim_end_matches('\n');
        (!name.is_empty()).then(|| name.to_owned())
    }

    /// Remembers the build that the user selects, or that they look at all of them.
    pub fn select_build(&self, name: Option<&str>) -> io::Result<()> {
        let path = self.path_of_choice();
        let Some(name) = name else {
            return match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        };
        fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
        fs::write(path, format!("{name}\n"))
    }

    /// `None` when there is nothing, or something that can't be used: the project is then read as the first time.
    pub(crate) fn open(&self) -> Option<OpenIndex> {
        let mut file = fs::File::open(&self.path).ok()?;
        let head = read_head(&mut file)?;
        let mut rest = &head[..];
        if String::load(&mut rest)? != self.owner {
            return None;
        }
        let summaries = usize::load(&mut rest)?;
        let mut parts = Vec::new();
        let mut at = file.stream_position().ok()?;
        for (length, hash) in Vec::<(usize, TextHash)>::load(&mut rest)? {
            parts.push(Part {
                start: at,
                length,
                hash,
            });
            at += length as u64;
        }
        let build = parts.drain(..parts.len().min(1)).collect();
        let summaries = parts.drain(..summaries.min(parts.len())).collect();
        Some(OpenIndex {
            path: self.path.clone(),
            build,
            summaries,
            project: parts,
        })
    }

    /// Writes it without making anybody wait for the disk. `then` is called at the end, once its memory is free.
    pub fn save(self, project: &Project, others: ForIndex, then: impl FnOnce() + Send + 'static) {
        let project = project.save();
        let write = move || {
            let mut build = Vec::new();
            others.build.save(&mut build);
            let summaries = save_summaries(others.summaries);
            if let Err(error) = self.write(&build, &summaries, &project) {
                eprintln!("letoscope: the index {}: {error}", self.path.display());
            }
            drop((summaries, project));
            then();
        };
        // Without a thread, the next start is only slower.
        let _ = thread::Builder::new().spawn(write);
    }

    fn write(&self, build: &Vec<u8>, summaries: &[Vec<u8>], project: &[Vec<u8>]) -> io::Result<()> {
        let mut head = Vec::new();
        self.owner.save(&mut head);
        summaries.len().save(&mut head);
        let parts = || iter::once(build).chain(summaries).chain(project);
        let lengths = parts().map(|part| (part.len(), TextHash::new(part)));
        lengths.collect::<Vec<_>>().save(&mut head);
        let folder = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        // Another program can read it, or write it: it is there whole, or not at all.
        let new = self.path.with_extension(format!("{}.new", process::id()));
        let written = (|| {
            let mut file = fs::File::create(&new)?;
            let mut start = START.to_vec();
            head.len().save(&mut start);
            TextHash::new(&head).save(&mut start);
            start.resize(HEAD, 0);
            file.write_all(&start)?;
            file.write_all(&head)?;
            for part in parts() {
                file.write_all(part)?;
            }
            fs::rename(&new, &self.path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&new);
        }
        written?;
        self.clean(folder);
        Ok(())
    }

    /// Removes the indexes that nobody uses: their project isn't there any more, or it was not opened for a long time. The next
    /// start of this one is only slower.
    fn clean(&self, folder: &Path) {
        const LONGEST: Duration = Duration::from_secs(90 * 24 * 3600);
        for one in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = one.path();
            if path == self.path || path.extension().is_none_or(|end| end != "index") {
                continue;
            }
            let written = one.metadata().and_then(|one| one.modified()).ok();
            let age = written.and_then(|written| written.elapsed().ok());
            let is_old = age.is_some_and(|age| age > LONGEST);
            let is_left = project_of(&path).is_some_and(|project| !project.is_dir());
            if is_old || is_left {
                let _ = fs::remove_file(&path);
            }
            // The disk of the project can only be away: the choice of the user stays longer.
            if is_left && is_old {
                let _ = fs::remove_file(path.with_extension("build"));
            }
        }
    }
}

/// The first part of an index, that says what the others are.
fn read_head(file: &mut fs::File) -> Option<Vec<u8>> {
    let mut start = [0; HEAD];
    file.read_exact(&mut start).ok()?;
    let mut rest = start.strip_prefix(START)?;
    let (length, hash) = (usize::load(&mut rest)?, TextHash::load(&mut rest)?);
    if rest.iter().any(|byte| *byte != 0) {
        return None;
    }
    let mut head = Vec::new();
    file.take(length as u64).read_to_end(&mut head).ok()?;
    (TextHash::new(&head) == hash).then_some(head)
}

/// The project of an index.
fn project_of(index: &Path) -> Option<PathBuf> {
    let head = read_head(&mut fs::File::open(index).ok()?)?;
    let owner = String::load(&mut &head[..])?;
    Some(PathBuf::from(owner.lines().next()?))
}
