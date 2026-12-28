//! What was read to follow the types.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use c_parser::UseKind;

use crate::pointers::StoredIn;
use crate::system::{Places, System};
use crate::types::{FileTypes, Spot};
use crate::{FileId, Place, Project};

/// With more files than this, a new question starts from nothing.
const MOST_FILES: usize = 200;

/// The function of a parameter, its number, and how many functions it can still be followed through.
type Parameter = (Place, usize, usize);

/// It can be kept for the next questions, as long as the project is the same.
#[derive(Default)]
pub struct Kept {
    files: Mutex<HashMap<Spot, Option<Arc<FileTypes>>>>,
    /// What each name is in the system, and what each file sees of it.
    system: Mutex<HashMap<(Box<str>, UseKind), Places>>,
    seen: Mutex<HashMap<FileId, Arc<HashSet<FileId>>>>,
    /// Whether a macro uses a parameter as a field: its file, its offset, and the number of the parameter.
    fields: Mutex<HashMap<(Spot, usize, usize), bool>>,
    /// The fields where a function stores one of its parameters, from its number and how far it was followed.
    parameters: Mutex<HashMap<Parameter, Arc<Vec<StoredIn>>>>,
}

fn lock<T>(one: &Mutex<T>) -> MutexGuard<'_, T> {
    one.lock().expect("no thread crashed with the lock")
}

impl Kept {
    /// A file that no other one includes has changed.
    pub fn forget(&self, file: FileId) {
        lock(&self.files).remove(&Spot::own(file));
        lock(&self.seen).remove(&file);
        // Few macros of a file matter for another one, and they are quickly found again.
        lock(&self.fields).clear();
        lock(&self.parameters).clear();
    }

    pub(crate) fn fields_of_parameter(
        &self,
        key: Parameter,
        find: impl FnOnce() -> Vec<StoredIn>,
    ) -> Arc<Vec<StoredIn>> {
        if let Some(found) = lock(&self.parameters).get(&key) {
            return found.clone();
        }
        let found = Arc::new(find());
        lock(&self.parameters).entry(key).or_insert(found).clone()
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
}
