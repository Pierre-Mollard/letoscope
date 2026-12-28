//! The index of a project: what was read, on the disk, to start quickly the next time.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{env, fs, io, process, thread};

use c_linker::{Project, SavedProject, TextHash};
use c_parser::Saved;

use super::in_parallel;

/// The start of each file.
const START: &[u8] = b"index of letoscope\n";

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
    pub(crate) fn load(&self) -> Option<SavedProject> {
        let bytes = fs::read(&self.path).ok()?;
        let mut rest = bytes.strip_prefix(START)?;
        if String::load(&mut rest)? != self.owner {
            return None;
        }
        let lengths = Vec::<(usize, TextHash)>::load(&mut rest)?;
        let mut parts = Vec::with_capacity(lengths.len());
        for (length, hash) in lengths {
            let (part, others) = rest.split_at_checked(length)?;
            parts.push((part, hash));
            rest = others;
        }
        let is_right = |&(part, hash): &(&[u8], TextHash)| Ok(hash == TextHash::new(part));
        let are_right = in_parallel(&parts, is_right).ok()?;
        let parts: Vec<&[u8]> = parts.into_iter().map(|(part, _)| part).collect();
        are_right.into_iter().all(|one| one).then(|| self.touch())?;
        SavedProject::read(&parts)
    }

    /// Writes it without making anybody wait for the disk. `then` is called at the end, once its memory is free.
    pub fn save(self, project: &Project, then: impl FnOnce() + Send + 'static) {
        let body = project.save();
        let write = move || {
            if let Err(error) = self.write(&body) {
                eprintln!("letoscope: the index {}: {error}", self.path.display());
            }
            drop(body);
            then();
        };
        // Without a thread, the next start is only slower.
        let _ = thread::Builder::new().spawn(write);
    }

    fn write(&self, body: &[Vec<u8>]) -> io::Result<()> {
        let mut head = START.to_vec();
        self.owner.save(&mut head);
        let parts = body.iter().map(|part| (part.len(), TextHash::new(part)));
        parts.collect::<Vec<_>>().save(&mut head);
        let folder = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        // Another program can read it, or write it: it is there whole, or not at all.
        let new = self.path.with_extension(format!("{}.new", process::id()));
        let written = (|| {
            use io::Write as _;
            let mut file = fs::File::create(&new)?;
            file.write_all(&head)?;
            for part in body {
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

    /// The index is useful: it stays for a long time again.
    fn touch(&self) {
        let file = fs::File::options().append(true).open(&self.path);
        let _ = file.and_then(|file| file.set_modified(SystemTime::now()));
    }
}

/// The project of an index, from its start.
fn project_of(index: &Path) -> Option<PathBuf> {
    /// A path isn't longer.
    const LONGEST: u64 = 1 << 14;
    let mut start = Vec::new();
    let file = fs::File::open(index).ok()?;
    io::Read::read_to_end(&mut io::Read::take(file, LONGEST), &mut start).ok()?;
    let mut rest = start.strip_prefix(START)?;
    let owner = String::load(&mut rest)?;
    Some(PathBuf::from(owner.lines().next()?))
}
