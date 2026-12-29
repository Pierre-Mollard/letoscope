//! What is written on the disk to read a project quickly the next time.

use std::thread;

use c_parser::{Macros, Saved};

use crate::condition::Conditions;
use crate::file::{File, TextHash};
use crate::names::Names;
use crate::project::{Kept, NO_CRASH, Project};

/// How many files are in each part. Several threads read them.
const PART: usize = 500;

/// What [`Project::save`] has written.
#[derive(Debug)]
pub struct SavedProject {
    macros: Macros,
    names: Names,
    conditions: Conditions,
    files: Vec<File>,
}

impl Project {
    /// What [`SavedProject::read`] needs, in several parts.
    pub fn save(&self) -> Vec<Vec<u8>> {
        let files: Vec<&[File]> = self.contents().chunks(PART).collect();
        let mut parts = vec![Vec::new(); 3 + files.len()];
        let [macros, names, conditions, others @ ..] = &mut parts[..] else {
            unreachable!("there are at least three of them");
        };
        thread::scope(|scope| {
            scope.spawn(|| self.macros().save(macros));
            scope.spawn(|| self.names.save(names));
            scope.spawn(|| self.conditions().save(conditions));
            let share = share_of(files.len());
            for (others, files) in others.chunks_mut(share).zip(files.chunks(share)) {
                scope.spawn(move || {
                    for (out, files) in others.iter_mut().zip(files) {
                        files.len().save(out);
                        files.iter().for_each(|file| file.save(out));
                    }
                });
            }
        });
        parts
    }
}

/// How many parts each thread takes.
fn share_of(count: usize) -> usize {
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    count.div_ceil(threads).max(1)
}

/// All that is in a part.
fn whole<T: Saved>(mut part: &[u8]) -> Option<T> {
    T::load(&mut part).filter(|_| part.is_empty())
}

impl SavedProject {
    /// `None` when the bytes can't be right. They have to come from the same version of the program: nothing in them tells
    /// another one.
    pub fn read(parts: &[&[u8]]) -> Option<Self> {
        let [macros, names, conditions, others @ ..] = parts else {
            return None;
        };
        thread::scope(|scope| {
            let macros = scope.spawn(|| whole(macros));
            let names = scope.spawn(|| whole(names));
            let conditions = scope.spawn(|| whole(conditions));
            let files = others.chunks(share_of(others.len())).map(|parts| {
                scope.spawn(|| {
                    let files = parts.iter().map(|part| whole(part));
                    files.collect::<Option<Vec<Vec<File>>>>()
                })
            });
            let files: Vec<_> = files.collect();
            let files = files.into_iter().map(|part| part.join().expect(NO_CRASH));
            let files: Vec<_> = files.collect::<Option<_>>()?;
            let found = Self {
                macros: macros.join().expect(NO_CRASH)?,
                names: names.join().expect(NO_CRASH)?,
                conditions: conditions.join().expect(NO_CRASH)?,
                files: files.into_iter().flatten().flatten().collect(),
            };
            found.is_right().then_some(found)
        })
    }

    /// Whether no number leads outside the lists.
    fn is_right(&self) -> bool {
        let (names, conditions) = (self.names.len(), self.conditions.len());
        self.macros.is_right()
            && self.conditions.is_right()
            && self
                .files
                .iter()
                .all(|file| file.is_right(names, conditions, self.macros.headers().len() as usize))
    }

    /// The macros of its headers.
    pub fn macros(&self) -> &Macros {
        &self.macros
    }

    /// Its files, in order, with their texts.
    pub fn files(&self) -> impl ExactSizeIterator<Item = (&str, TextHash)> {
        self.files.iter().map(|file| (file.path(), file.text))
    }

    /// The project that was saved, as it was. What has changed in some files since then is for [`Project::change`].
    pub fn into_project(self) -> Project {
        Project::of_files(self.macros, self.names, self.conditions, self.files)
    }

    /// See [`Project::keep`].
    pub fn keep<'f>(
        self,
        macros: &Macros,
        files: impl IntoIterator<Item = (&'f str, TextHash)>,
    ) -> Kept {
        let Self {
            macros: old,
            names,
            conditions,
            files: known,
        } = self;
        let kept = Kept::new(&old, (known, names, conditions), |_| false, macros, files);
        // It is long for a huge project, and nobody has to wait for it.
        let _ = thread::Builder::new().spawn(move || drop(old));
        kept
    }
}
