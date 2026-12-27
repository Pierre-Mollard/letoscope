//! What was read to answer the last questions.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use c_linker::{FileId, NameId, Place, Project};
use c_parser::UseKind;

use crate::names::{self, IncludedPaths, Index, Names, from_templates};
use crate::system::{Places, System, value};
use crate::types::{FileTypes, Spot};

/// The names that some files have together.
type Kept<Files> = Mutex<Vec<(Files, Arc<Names>)>>;

/// What was read to answer the last questions. It can be kept for the next ones, as long as the project is the same.
#[derive(Default)]
pub struct Cache {
    files: Mutex<HashMap<Spot, Option<Arc<FileTypes>>>>,
    /// What each name is in the system, and what each file sees of it.
    system: Mutex<HashMap<(Box<str>, UseKind), Places>>,
    seen: Mutex<HashMap<FileId, Arc<HashSet<FileId>>>>,
    /// Whether a macro uses a parameter as a field: its file, its offset, and the number of the parameter.
    fields: Mutex<HashMap<(Spot, usize, usize), bool>>,
    /// The names that some headers give together, the last ones that were asked first.
    headers: Kept<Vec<FileId>>,
    system_headers: Kept<Arc<HashSet<FileId>>>,
    index: Mutex<Option<Arc<Index>>>,
    tested: Mutex<Option<Arc<Vec<NameId>>>>,
    /// Those of the project, and those of the system.
    included: [Mutex<Option<Arc<IncludedPaths>>>; 2],
}

/// With more files than this, a new question starts from nothing.
const MOST_FILES: usize = 200;

/// The files of a folder often include the same headers. In Linux, those of one file have more than 100,000 names.
const MOST_HEADERS: usize = 8;

fn lock<T>(one: &Mutex<T>) -> MutexGuard<'_, T> {
    one.lock().expect("no thread crashed with the lock")
}

/// Another thread can find the same thing at the same time, for nothing: the lock is not kept.
fn get<T>(one: &Mutex<Option<Arc<T>>>, find: impl FnOnce() -> T) -> Arc<T> {
    if let Some(known) = &*lock(one) {
        return known.clone();
    }
    let found = Arc::new(find());
    lock(one).get_or_insert(found).clone()
}

fn get_last<K: PartialEq>(known: &Kept<K>, key: K, find: impl FnOnce(&K) -> Names) -> Arc<Names> {
    let mut list = lock(known);
    if let Some(at) = list.iter().position(|(other, _)| *other == key) {
        let one = list.remove(at);
        let found = one.1.clone();
        list.insert(0, one);
        return found;
    }
    drop(list);
    let found = Arc::new(find(&key));
    let mut list = lock(known);
    list.insert(0, (key, found.clone()));
    list.truncate(MOST_HEADERS);
    found
}

impl Cache {
    /// Finds now what takes the longest in a big project, and not at the first letter that is typed.
    pub fn prepare(&self, project: &Project) {
        self.index(project);
        self.tested(project);
    }

    /// A file that no other one includes has changed.
    pub fn forget(&self, project: &Project, path: &str) {
        if let Some(file) = project.find_file(path) {
            lock(&self.files).remove(&Spot::own(file));
            lock(&self.seen).remove(&file);
            // Few macros of a file matter for another one, and they are quickly found again.
            lock(&self.fields).clear();
        }
    }

    /// Some files were read again, with the same text.
    pub fn forget_all<'f>(&mut self, project: &Project, paths: impl Iterator<Item = &'f str>) {
        let paths: Vec<&str> = paths.collect();
        if paths.iter().any(|path| !path.ends_with(".c")) {
            return self.clear();
        }
        for path in paths {
            self.forget(project, path);
        }
    }

    /// A header has changed, or the headers of the system were read again.
    pub fn clear(&mut self) {
        // The names of a project keep their numbers.
        let index = std::mem::take(&mut self.index);
        *self = Self {
            index,
            ..Self::default()
        };
    }

    pub(crate) fn shorten(&self) {
        let mut files = lock(&self.files);
        if files.len() > MOST_FILES {
            files.clear();
        }
    }

    pub(crate) fn file(
        &self,
        file: Spot,
        read: impl FnOnce() -> Option<Arc<FileTypes>>,
    ) -> Option<Arc<FileTypes>> {
        if let Some(known) = lock(&self.files).get(&file) {
            return known.clone();
        }
        let found = read();
        lock(&self.files).entry(file).or_insert(found).clone()
    }

    pub(crate) fn can_be_field(&self, parameter: (Spot, usize, usize)) -> Option<bool> {
        lock(&self.fields).get(&parameter).copied()
    }

    pub(crate) fn set_can_be_field(&self, parameter: (Spot, usize, usize), is_field: bool) {
        lock(&self.fields).insert(parameter, is_field);
    }

    pub(crate) fn all_in_system(&self, system: &System, name: &str, kind: UseKind) -> Places {
        let key = (Box::from(name), kind);
        if let Some(found) = lock(&self.system).get(&key) {
            return found.clone();
        }
        let found = system.find(name, kind);
        lock(&self.system).entry(key).or_insert(found).clone()
    }

    pub(crate) fn seen_of_system(
        &self,
        system: &System,
        project: &Project,
        file: FileId,
    ) -> Arc<HashSet<FileId>> {
        if let Some(found) = lock(&self.seen).get(&file) {
            return found.clone();
        }
        let found = Arc::new(system.seen_from(project, file));
        lock(&self.seen).entry(file).or_insert(found).clone()
    }

    /// The names that the headers of a file give it, and those that the build gives to all the files.
    pub(crate) fn names_of_headers(&self, project: &Project, file: FileId) -> Arc<Names> {
        let headers = project.headers_of(file).filter(|&header| header != file);
        get_last(&self.headers, headers.collect(), |headers| {
            let templates = from_templates(project).filter(|file| !headers.contains(file));
            let files = headers.iter().copied().chain(templates);
            let is_header = |file: &FileId| headers.binary_search(file).is_ok();
            Names::declared_in(project, files, |place| {
                is_header(&place.file) || project.declared(place).is_from_build()
            })
        })
    }

    /// The same for the headers of the system. What is for another compiler or another processor is left out.
    pub(crate) fn names_of_system(
        &self,
        system: &System,
        seen: Arc<HashSet<FileId>>,
    ) -> Arc<Names> {
        let project = system.project;
        let is_there = |place: Place| value(&project.condition(place)) != Some(false);
        get_last(&self.system_headers, seen, |seen| {
            Names::declared_in(project, seen.iter().copied(), is_there)
        })
    }

    pub(crate) fn index(&self, project: &Project) -> Arc<Index> {
        get(&self.index, || Index::new(project))
    }

    pub(crate) fn tested(&self, project: &Project) -> Arc<Vec<NameId>> {
        get(&self.tested, || names::tested(project))
    }

    pub(crate) fn included(&self, project: &Project) -> Arc<IncludedPaths> {
        get(&self.included[0], || IncludedPaths::new(project))
    }

    /// The same in the headers of the system.
    pub(crate) fn included_in_system(&self, system: &Project) -> Arc<IncludedPaths> {
        get(&self.included[1], || IncludedPaths::new(system))
    }
}
