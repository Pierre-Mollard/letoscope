//! The code of a question, with what was already read of it.

use std::ops::Deref;

use c_linker::types::{FieldPlace, Typed};

use crate::Code;
use crate::cache::Cache;
use crate::definition::shown_condition;

/// The files that were read, for all the threads.
pub struct Known<'p> {
    pub code: Code<'p>,
    typed: Typed<'p>,
    /// Only when the caller keeps nothing.
    own: Cache,
}

impl<'p> Deref for Known<'p> {
    type Target = Typed<'p>;

    fn deref(&self) -> &Typed<'p> {
        &self.typed
    }
}

impl<'p> Known<'p> {
    pub fn new(code: Code<'p>) -> Self {
        Self {
            code,
            typed: code.typed(),
            own: Cache::default(),
        }
    }

    pub fn cache(&self) -> &Cache {
        self.code.cache.unwrap_or(&self.own)
    }

    /// When a field is there, if it isn't always. The conditions of the system are about the compiler, and say nothing.
    pub fn condition_at(&self, place: &FieldPlace) -> Option<String> {
        let own = Some(place.file).filter(|file| !file.is_system)?;
        shown_condition(self.project_of(own).condition_at(own.file, place.at))
    }
}
