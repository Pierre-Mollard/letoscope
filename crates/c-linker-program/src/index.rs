//! The index of a project: what was read, on the disk, to start quickly the next time.

use std::path::{Path, PathBuf};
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
        are_right
            .into_iter()
            .all(|one| one)
            .then(|| SavedProject::read(&parts))?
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
        written
    }
}
