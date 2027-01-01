//! Keeps a project right when one of its files changes, without reading all of it again.
//!
//! The links are found when they are asked, so only the lists of the project have to be corrected.
//! But a file is read with the macros of the headers: when one of them changes, the files that
//! contain its name are read again too.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{OnceLock, RwLock};
use std::thread;

use c_parser::{Candidates, Directives, IncludedPath, Includes, Macros, Source, is_template};

use super::{FileId, NO_CRASH, PerFile, Place, Project};
use crate::condition::Conditions;
use crate::file::{File, FileContent, TextHash};
use crate::names::{NameId, Names};

/// Beyond this number of files, or this part of the project, making all the lists again is faster.
const MAX_CORRECTED: usize = 200;
const CORRECTED_PART: usize = 50;

/// The files of an older reading of a project that would be read in the same way. See [`Project::keep`].
#[derive(Debug, Default)]
pub struct Kept {
    pub(super) files: HashMap<Box<str>, File>,
    pub(super) names: Names,
    pub(super) conditions: Conditions,
}

/// The files of a project, with the same numbers for all their names: see [`Kept::join`].
#[derive(Debug)]
pub struct AllFiles {
    pub(super) files: Vec<File>,
    pub(super) names: Names,
    pub(super) conditions: Conditions,
}

impl Kept {
    /// Puts together the files that are kept and the other ones. `paths` are all of them, in order, and so are `contents`: they are
    /// asked one by one, so they can still be read in the meantime.
    pub fn join<'p>(
        self,
        paths: impl IntoIterator<Item = &'p str>,
        contents: impl IntoIterator<Item = FileContent>,
    ) -> AllFiles {
        let Self {
            files: mut kept,
            mut names,
            mut conditions,
        } = self;
        let mut contents = contents.into_iter().peekable();
        let files = paths
            .into_iter()
            .filter_map(|path| match kept.remove(path) {
                Some(file) => Some(file),
                None => {
                    let content = contents.next_if(|content| content.path() == path)?;
                    Some(content.join(&mut names, &mut conditions))
                }
            });
        let files = files.collect();
        names.shrink();
        AllFiles {
            files,
            names,
            conditions,
        }
    }

    pub fn has(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    /// `old` is the macros of the older reading, and `known` its files, that use these names and conditions. `is_old` says
    /// which ones are already known to be wrong, by their number.
    pub(crate) fn new<'f>(
        old: &Macros,
        known: (Vec<File>, Names, Conditions),
        is_old: impl Fn(usize) -> bool + Sync,
        macros: &Macros,
        files: impl IntoIterator<Item = (&'f str, TextHash)>,
    ) -> Self {
        // Any file can include something else.
        if old.headers().given() != macros.headers().given() {
            return Self::default();
        }
        let (known, names, conditions) = known;
        let by_path = known.iter().map(|file| (file.path(), file.text));
        let old_texts: HashMap<&str, TextHash> = by_path.collect();
        let texts: HashMap<&str, TextHash> = files.into_iter().collect();
        let old_headers = old.headers();
        let is_same = |path: &str| {
            let old = old_texts.get(path);
            let is_second = [old_headers, macros.headers()].map(|one| one.is_second(path));
            old.is_some() && old == texts.get(path) && is_second[0] == is_second[1]
        };
        let comparison = macros.compare(old, is_same);
        let mut is_changed = vec![false; names.len()];
        let changed = comparison.names();
        let changed = changed.filter_map(|name| names.find(&String::from_utf8_lossy(name)));
        changed.for_each(|name| is_changed[name.index()] = true);
        // The headers have other numbers in the new version.
        let possible_if_kept = |(number, file): (usize, &File)| {
            let is_kept = !is_old(number)
                && is_same(file.path())
                && !file.names().any(|name| is_changed[name.index()])
                && comparison.leads_to_the_same(&file.includes, &file.includes);
            is_kept.then(|| macros.headers().possible(&file.includes))
        };
        let count = thread::available_parallelism().map_or(1, |count| count.get());
        let share = known.len().div_ceil(count).max(1);
        let found: Vec<Option<Vec<Candidates>>> = thread::scope(|scope| {
            let parts = known.chunks(share).enumerate().map(|(part, files)| {
                let numbers = part * share..;
                scope.spawn(move || Vec::from_iter(numbers.zip(files).map(possible_if_kept)))
            });
            let parts: Vec<_> = parts.collect();
            let parts = parts.into_iter();
            let parts = parts.map(|part| part.join().expect(NO_CRASH));
            parts.flatten().collect()
        });
        drop(old_texts);
        let files = known
            .into_iter()
            .zip(found)
            .filter_map(|(mut file, possible)| {
                file.set_possible(possible?);
                Some((file.path().into(), file))
            });
        Self {
            files: files.collect(),
            names,
            conditions,
        }
    }
}

impl Project {
    /// The macros, to read the files that [`Project::change`] gives.
    pub fn macros(&self) -> &Macros {
        &self.macros
    }

    /// Takes a change of a file into account. Gives the files to read again with [`FileContent::read`], this one
    /// included, then to give to [`Project::replace`] before anything else is asked. There are only a few of them.
    ///
    /// Those that contain a macro that has changed are then in [`Project::old_files`]: they can wait.
    ///
    /// `None` when the whole project has to be read again: the file is new, or something that is
    /// not a `.h` file starts to be included, or stops.
    pub fn change(&mut self, path: &str, code: &Source) -> Option<Vec<FileId>> {
        let id = self.find_file(path)?;
        let mut includes = Includes::read(path, code, &Directives::read(code, &code.tokens()));
        includes.complete(self.macros.headers().given());
        let has_same_names = self.file(id).includes.has_same_names(&includes);
        if !has_same_names || self.changes_the_headers(id, &includes) {
            return None;
        }
        let mut changes = vec![self.macros.replace_file(&includes)];
        if self.header_of(id).is_some() {
            let users = self.users(id);
            let users = users.iter().map(|&user| self.files[user.index()].path());
            changes.push(self.macros.replace(path, code, users)?);
        }
        // Those that include something else now: the others look for their names through them.
        let mut files = BTreeSet::from([id]);
        for change in changes {
            let headers = change.headers.iter();
            files.extend(headers.filter_map(|&header| self.file_of(header)));
            let names = change.names.iter();
            let names = names.filter_map(|name| self.names.find(name));
            let containing = self.containing(&names.collect::<Vec<_>>());
            self.old.extend(containing);
        }
        self.forget();
        Some(files.into_iter().collect())
    }

    /// The files to read again because they contain a macro that has changed since they were read. Until then, what they
    /// declare and use is what it was before the change. [`Project::replace`] takes them, in as many times as needed.
    pub fn old_files(&self) -> impl ExactSizeIterator<Item = FileId> {
        self.old.iter().copied()
    }

    /// Those that contain a word. Once they are read again, nothing old is left about this name.
    pub fn old_files_with(&self, word: &str) -> Vec<FileId> {
        let Some(name) = self.names.find(word).filter(|_| !self.old.is_empty()) else {
            return Vec::new();
        };
        let declared = self.declared_as(name).iter().map(|place| place.file);
        let known: HashSet<FileId> = declared.chain(self.used_in(name).iter().copied()).collect();
        let files = self.old_files().filter(|id| {
            let file = self.file(*id);
            let words = [&file.other_words, &file.own_fields, &file.fields];
            known.contains(id) || words.into_iter().flatten().any(|word| *word == name)
        });
        files.collect()
    }

    /// Keeps what is still right for a new reading of the project, after files were added, removed or changed. `macros`
    /// are the ones of the new reading, and `files` are its files with their texts.
    ///
    /// The files that are not in it have to be read with [`FileContent::read`]. [`Project::with_kept`] then puts all of
    /// them together, and the result is the same as a complete reading.
    pub fn keep<'f>(
        mut self,
        macros: &Macros,
        files: impl IntoIterator<Item = (&'f str, TextHash)>,
    ) -> Kept {
        let known = (
            std::mem::take(&mut self.files),
            std::mem::take(&mut self.names),
            std::mem::take(&mut self.conditions),
        );
        let is_old = |number: usize| self.old.contains(&FileId(number as u32));
        let kept = Kept::new(&self.macros, known, is_old, macros, files);
        // It is long for a huge project, and nobody has to wait for it.
        let _ = thread::Builder::new().spawn(move || drop(self));
        kept
    }

    /// Replaces the files that were read again.
    pub fn replace(&mut self, contents: Vec<FileContent>) {
        let is_short = contents.len() <= MAX_CORRECTED.max(self.files.len() / CORRECTED_PART);
        for content in contents {
            let Some(id) = self.find_file(content.path()) else {
                continue;
            };
            let new = content.join(&mut self.names, &mut self.conditions);
            let old = std::mem::replace(&mut self.files[id.index()], new);
            self.old.remove(&id);
            if is_short {
                self.correct(id, &old);
            }
        }
        if !is_short {
            self.index();
        }
        self.forget();
    }

    /// Whether another list of `#include`s in a file changes which files are headers.
    fn changes_the_headers(&self, id: FileId, new: &Includes) -> bool {
        let is_in = |includes: &Includes, one: &IncludedPath| {
            let mut list = includes.list.iter();
            list.any(|other| other.path == one.path && other.is_local == one.is_local)
        };
        let is_special = |one: &IncludedPath| !one.path.ends_with(".h");
        // `config.h.in` is only read when something includes `config.h`.
        let needs_template = |one: &IncludedPath| {
            let name = one.path.rsplit('/').next();
            name.is_some_and(|name| self.unused_templates.contains(name))
        };
        let is_last_use = |possible: &Candidates| {
            let headers = possible.headers.iter();
            let mut files = headers.filter_map(|&header| self.file_of(header));
            files.any(|file| {
                let mut users = self.included_by(file).iter();
                is_template(self.file(file).path()) && users.all(|&(from, _)| from == id)
            })
        };
        let old = self.file(id);
        let mut added = new.list.iter().filter(|one| !is_in(&old.includes, one));
        if added.any(|one| is_special(one) || needs_template(one)) {
            return true;
        }
        let removed = old.includes.list.iter().zip(&old.included);
        let mut removed = removed.filter(|(one, _)| !is_in(new, one));
        removed.any(|(one, included)| is_special(one) || is_last_use(&included.possible))
    }

    /// The files that include this one, directly or not.
    pub(super) fn users(&self, id: FileId) -> Vec<FileId> {
        let mut known = HashSet::from([id]);
        let mut left = VecDeque::from([id]);
        let mut found = Vec::new();
        while let Some(file) = left.pop_front() {
            for &(from, _) in self.included_by(file) {
                if known.insert(from) {
                    left.push_back(from);
                    found.push(from);
                }
            }
        }
        found
    }

    /// The files where one of these names is written.
    fn containing(&self, names: &[NameId]) -> Vec<FileId> {
        let mut found = Vec::new();
        let mut is_asked = vec![false; self.names.len()];
        for &name in names {
            is_asked[name.index()] = true;
            found.extend(self.used_in(name));
            found.extend(self.declared_as(name).iter().map(|place| place.file));
        }
        if !names.is_empty() {
            let is_asked = |name: &NameId| is_asked[name.index()];
            let others = self.files().filter(|&id| {
                let file = self.file(id);
                let words = [&file.other_words, &file.own_fields, &file.fields];
                words.into_iter().flatten().any(is_asked)
            });
            found.extend(others);
        }
        found
    }

    /// Corrects the lists after a change of a file.
    fn correct(&mut self, id: FileId, old: &File) {
        let new = &mut self.files[id.index()];
        let used_names = std::mem::take(&mut new.used_names);
        let new = &self.files[id.index()];
        let index = |name: &NameId| name.index();

        let old_names = old.declared.iter().map(|one| one.name.index());
        let places = new.declared.iter().zip(0..);
        let places = places.map(|(one, number)| (one.name.index(), Place { file: id, number }));
        self.declared
            .replace(distinct(old_names), |place| place.file == id, places);

        let old_names = distinct(old.uses.iter().map(|used| used.name.index()));
        let files = used_names.iter().map(|name| (name.index(), id));
        self.used_in.replace(old_names, |file| *file == id, files);

        let files = new.own_fields.iter().map(|name| (name.index(), id));
        self.with_field
            .replace(old.own_fields.iter().map(index), |file| *file == id, files);

        let old_names = distinct(old.stored.iter().map(|(field, _)| field.index()));
        let numbers = new.stored.iter();
        let numbers = numbers.map(|&(field, number)| (field.index(), (id, number)));
        self.stored
            .replace(old_names, |(file, _)| *file == id, numbers);

        let included = |file: &File| -> Vec<(usize, u32)> {
            let list = file.included.iter().zip(0..);
            let list = list.flat_map(|(one, number)| {
                let files = one
                    .possible
                    .headers
                    .iter()
                    .filter_map(|&id| self.file_of(id));
                files.map(move |file| (file.index(), number))
            });
            list.collect()
        };
        let (old_list, new_list) = (included(old), included(new));
        if old_list != new_list {
            let old_files = distinct(old_list.iter().map(|&(file, _)| file));
            let lines = new_list.iter();
            let lines = lines.map(|&(file, number)| (file, (id, number)));
            self.included_by
                .replace(old_files, |(file, _)| *file == id, lines);
        }

        match (self.doubtful.binary_search(&id), new.has_doubt()) {
            (Ok(at), false) => drop(self.doubtful.remove(at)),
            (Err(at), true) => self.doubtful.insert(at, id),
            _ => {}
        }

        let new = &self.files[id.index()];
        if self.header_of[id.index()].is_none() {
            self.changes.resize(self.names.len(), 0);
            for name in old.changed_macros() {
                self.changes[name.index()] -= 1;
            }
            for name in new.changed_macros() {
                self.changes[name.index()] += 1;
            }
        }
    }

    /// Forgets what was found when it was needed.
    pub(crate) fn forget(&mut self) {
        self.have_changes = OnceLock::new();
        self.includers = PerFile::new(self.files.len());
        self.always_includers = PerFile::new(self.files.len());
        self.sure_includes = OnceLock::new();
        self.undefined_in = OnceLock::new();
        self.seen = PerFile::new(self.files.len());
        self.compiled = PerFile::new(self.files.len());
        self.around_headers = PerFile::new(self.files.len());
        self.are_outside = RwLock::default();
        self.stored_functions = RwLock::default();
        self.needs = RwLock::default();
        self.missing = OnceLock::new();
        self.system_headers = OnceLock::new();
        self.replaced_headers = OnceLock::new();
        self.seen_by_others = OnceLock::new();
    }
}

fn distinct(lists: impl Iterator<Item = usize>) -> impl Iterator<Item = usize> {
    let mut lists: Vec<_> = lists.collect();
    lists.sort();
    lists.dedup();
    lists.into_iter()
}
