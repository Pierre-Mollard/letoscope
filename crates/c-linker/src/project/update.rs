//! Keeps a project right when one of its files changes, without reading all of it again.
//!
//! The links are found when they are asked, so only the lists of the project have to be corrected.
//! But a file is read with the macros of the headers: when one of them changes, the files that
//! contain its name are read again too.

use std::collections::{HashSet, VecDeque};
use std::sync::{OnceLock, RwLock};

use c_parser::{Candidates, Directives, IncludedPath, Includes, Macros, Source, is_template};

use super::{FileId, PerFile, Place, Project};
use crate::file::{File, FileContent};
use crate::names::NameId;

/// Beyond this number of files, making all the lists again is faster.
const MAX_CORRECTED: usize = 200;

impl Project {
    /// The macros, to read the files that [`Project::change`] gives.
    pub fn macros(&self) -> &Macros {
        &self.macros
    }

    /// Takes a change of a file into account. Gives the files to read again with
    /// [`FileContent::read`], this one included, then to give to [`Project::replace`].
    ///
    /// `None` when the whole project has to be read again: the file is new, or something that is
    /// not a `.h` file starts to be included, or stops.
    pub fn change(&mut self, path: &str, code: &Source) -> Option<Vec<FileId>> {
        let id = self.find_file(path)?;
        let includes = Includes::read(path, code, &Directives::read(code, &code.tokens()));
        if self.changes_the_headers(id, &includes) {
            return None;
        }
        let mut changes = vec![self.macros.replace_file(&includes)];
        if self.header_of(id).is_some() {
            let users = self.users(id);
            let users = users.iter().map(|&user| self.files[user.index()].path());
            changes.push(self.macros.replace(path, code, users)?);
        }
        let mut files = HashSet::from([id]);
        for change in changes {
            let headers = change.headers.iter();
            files.extend(headers.filter_map(|&header| self.file_of(header)));
            let names = change.names.iter();
            let names = names.filter_map(|name| self.names.find(name));
            files.extend(self.containing(&names.collect::<Vec<_>>()));
        }
        self.forget();
        let mut files: Vec<_> = files.into_iter().collect();
        files.sort();
        Some(files)
    }

    /// Replaces the files that were read again.
    pub fn replace(&mut self, contents: Vec<FileContent>) {
        let is_short = contents.len() <= MAX_CORRECTED;
        for content in contents {
            let Some(id) = self.find_file(content.path()) else {
                continue;
            };
            let new = content.join(&mut self.names, &mut self.conditions);
            let old = std::mem::replace(&mut self.files[id.index()], new);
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
    fn forget(&mut self) {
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
