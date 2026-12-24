//! Finds the definitions that a name can mean at a place, and what they do.
//!
//! What a definition does depends on the other macros in it. For the macros of the headers, it is
//! the same for all the files, except those that define one of these other macros again.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use super::Macros;
use super::definition::Definition;
use super::headers::{HeaderId, Headers};
use super::local::{Local, hash};
use super::summary::Summary;
use super::text::Context;
use crate::hash::{HashMap, HashSet};

/// Beyond this number of definitions, the name is too common to say something.
const MAX_DEFINITIONS: usize = 64;

/// A definition of a header.
#[derive(Debug)]
pub(super) struct Shared {
    pub definition: Definition,
    pub scope: Scope,
    /// What it does, once somebody needed to know it.
    meaning: OnceLock<Meaning>,
}

/// Which files can use a definition of a header.
#[derive(Clone, Debug)]
pub(super) enum Scope {
    /// Those that include the header.
    Everywhere,
    /// Those that the header includes before it removes the definition:
    ///
    /// ```c
    /// #define COLOR(name) name,
    /// #include "colors.h"
    /// #undef COLOR
    /// ```
    Included {
        /// The numbers of the `#include`s.
        numbers: Vec<u32>,
        /// Also through an `#include` that a macro gives: it can be any file.
        is_computed: bool,
    },
}

/// What a definition does.
#[derive(Clone, Debug)]
struct Meaning {
    summary: Arc<Summary>,
    /// The hashes of all the names in it, and in the macros it uses.
    words: Arc<HashSet<u64>>,
}

/// A definition that a name can mean.
#[derive(Clone, Copy)]
struct Candidate<'l> {
    definition: &'l Definition,
    /// `None` when it is in the file.
    shared: Option<&'l Shared>,
}

/// The definitions of a name.
pub(super) struct Known<'l> {
    pub definitions: Vec<(&'l Definition, Arc<Summary>)>,
    /// It is also a function: under other conditions, or because the macro has the same name.
    pub is_function: bool,
}

pub(super) struct Lookup<'l> {
    macros: &'l Macros,
    /// `None` to know only the headers.
    file: Option<View<'l>>,
    /// The names already looked at. `None` for those that are not a macro.
    names: RefCell<HashMap<Box<[u8]>, MaybeName<'l>>>,
    /// What each definition does, by its address and the moment.
    meanings: RefCell<HashMap<(usize, usize), Meaning>>,
    progress: RefCell<Progress>,
}

/// The name of a macro.
struct Name<'l> {
    shared: &'l [Shared],
    /// The headers that declare a function with this name.
    functions: &'l [HeaderId],
    /// The file defines it.
    is_local: bool,
    /// What it means at each moment.
    found: RefCell<HashMap<(Context, usize), MaybeKnown<'l>>>,
    /// The same when the moment doesn't matter.
    always: RefCell<Vec<(Context, MaybeKnown<'l>)>>,
}

type MaybeName<'l> = Option<Rc<Name<'l>>>;
type MaybeKnown<'l> = Option<Rc<Known<'l>>>;

/// The file being read. The moment is the number of changes in it before the place where a name
/// is used.
#[derive(Clone, Copy)]
pub(super) struct View<'l> {
    pub local: &'l Local<'l>,
    /// The headers it can see.
    pub seen: &'l Headers,
    /// When it is itself a header.
    pub id: Option<HeaderId>,
}

/// The names being looked at: each one is in a definition of the one before it.
#[derive(Default)]
struct Progress {
    stack: Vec<Vec<u8>>,
    /// The first name of the stack that was met again. In C, a macro isn't replaced inside
    /// itself. So what was found is only true inside this name.
    lowest: Option<usize>,
    /// What is only true inside a name of the stack, by the address of the definition.
    unfinished: HashMap<usize, (Meaning, usize)>,
    /// All the names looked at.
    words: HashSet<u64>,
}

impl Shared {
    pub fn new(definition: Definition, scope: Scope) -> Self {
        Self {
            definition,
            scope,
            meaning: OnceLock::new(),
        }
    }
}

impl Scope {
    pub fn new(number: Option<u32>) -> Self {
        Self::Included {
            numbers: number.into_iter().collect(),
            is_computed: number.is_none(),
        }
    }

    pub fn add(&mut self, number: Option<u32>) {
        if let Self::Included {
            numbers,
            is_computed,
        } = self
        {
            numbers.extend(number);
            *is_computed |= number.is_none();
        }
    }
}

impl Known<'_> {
    /// Whether it is used like `NAME(a)`.
    pub fn has_parameters(&self) -> bool {
        let mut definitions = self.definitions.iter();
        definitions.any(|(definition, _)| definition.parameters.is_some())
    }
}

impl<'l> From<&'l Shared> for Candidate<'l> {
    fn from(shared: &'l Shared) -> Self {
        Self {
            definition: &shared.definition,
            shared: Some(shared),
        }
    }
}

impl<'l> From<&'l Definition> for Candidate<'l> {
    fn from(definition: &'l Definition) -> Self {
        Self {
            definition,
            shared: None,
        }
    }
}

impl<'l> Lookup<'l> {
    pub fn new(macros: &'l Macros, file: Option<View<'l>>) -> Self {
        Self {
            macros,
            file,
            names: RefCell::default(),
            meanings: RefCell::default(),
            progress: RefCell::default(),
        }
    }

    /// `None` when the name is not the one of a macro.
    fn name(&self, name: &[u8]) -> MaybeName<'l> {
        if let Some(known) = self.names.borrow().get(name) {
            return known.clone();
        }
        let shared = self.macros.definitions.get(name);
        let is_local = self.file.is_some_and(|file| file.local.defines(name));
        let found = (shared.is_some() || is_local).then(|| {
            Rc::new(Name {
                shared: shared.map_or(&[], |shared| shared),
                functions: self.macros.functions.get(name).map_or(&[], |ids| ids),
                is_local,
                found: RefCell::default(),
                always: RefCell::default(),
            })
        });
        let mut names = self.names.borrow_mut();
        names.insert(name.into(), found.clone());
        found
    }

    /// `None` when the name is not the one of a macro.
    pub fn known(&self, name: &[u8], context: Context, moment: usize) -> MaybeKnown<'l> {
        if self.file.is_none() {
            self.progress.borrow_mut().words.insert(hash(name));
        }
        let info = self.name(name)?;
        let stack_place = {
            let progress = self.progress.borrow();
            progress.stack.iter().position(|known| known == name)
        };
        if let Some(at) = stack_place {
            self.progress.borrow_mut().met(at);
            return None;
        }
        // What was found inside another name can depend on it.
        let is_first = self.progress.borrow().stack.is_empty();
        if is_first {
            let always = info.always.borrow();
            if let Some((_, known)) = always.iter().find(|(known, _)| *known == context) {
                return known.clone();
            }
            if let Some(known) = info.found.borrow().get(&(context, moment)) {
                return known.clone();
            }
        }
        let (candidates, is_function) = self.candidates(name, &info, context, moment);
        let mut is_always = !info.is_local;
        let known = (!candidates.is_empty()).then(|| {
            let definitions = candidates.into_iter().map(|candidate| {
                let summary = match self.shared_meaning(name, candidate) {
                    Some(meaning) => self.use_meaning(meaning),
                    None => {
                        is_always = false;
                        self.summary(name, candidate, moment)
                    }
                };
                (candidate.definition, summary)
            });
            Rc::new(Known {
                definitions: definitions.collect(),
                is_function,
            })
        });
        if is_first {
            if is_always {
                info.always.borrow_mut().push((context, known.clone()));
            } else {
                let mut found = info.found.borrow_mut();
                found.insert((context, moment), known.clone());
            }
        }
        known
    }

    /// The definitions that a name can mean, and whether it can also be a function.
    fn candidates(
        &self,
        name: &[u8],
        info: &Name<'l>,
        context: Context,
        moment: usize,
    ) -> (Vec<Candidate<'l>>, bool) {
        let mut candidates: Vec<Candidate> = Vec::new();
        if let Some(file) = self.file {
            let local = file.local;
            if info.is_local {
                let active = local.active(name, moment);
                let definitions = active.definitions.into_iter().map(Candidate::from);
                if !active.can_be_shared {
                    let mut functions = info.functions.iter();
                    let is_function = local.functions.contains(name)
                        || (active.are_conditional && functions.any(|&id| file.seen.contains(id)));
                    return (distinct(definitions), is_function);
                }
                candidates.extend(definitions);
            } else if context == Context::File && local.declared.contains(name) {
                return (Vec::new(), true);
            }
        }
        // Those of the file itself are already there, at the right moment.
        let file = self.file.and_then(|file| file.id).map(Context::Header);
        let is_other = |shared: &&Shared| Some(shared.definition.context) != file;
        let shared = || info.shared.iter().filter(is_other);

        let own = || shared().filter(|shared| shared.definition.context == context);
        let has_own = context != Context::File && own().next().is_some();
        if has_own {
            candidates.extend(own().map(Candidate::from));
            // `#ifndef A`, `#define A`: usually, somebody else defines it.
            if own().any(|shared| !shared.definition.is_default) {
                let mut functions = info.functions.iter();
                let is_function = functions.any(|&id| Context::Header(id) == context);
                return (distinct(candidates), is_function);
            }
        }
        let headers = &self.macros.headers;
        let from_header;
        let (seen, user) = match (context, self.file) {
            (Context::Header(id), _) => {
                from_header = headers.seen_from_header(id);
                (Some(&*from_header), Some(id))
            }
            (Context::File, Some(file)) => (Some(file.seen), file.id),
            (Context::File, None) => (None, None),
        };
        let is_seen = |id: HeaderId| seen.is_some_and(|seen| seen.contains(id));
        let can_use = |shared: &&Shared| match (&shared.scope, shared.definition.context) {
            (_, Context::File) => true,
            (Scope::Everywhere, Context::Header(id)) => is_seen(id),
            (
                Scope::Included {
                    numbers,
                    is_computed,
                },
                Context::Header(id),
            ) => {
                let is_included = |user| headers.includes(id, numbers, user);
                (*is_computed && is_seen(id)) || user.is_some_and(is_included)
            }
        };
        let is_function = info.functions.iter().any(|&id| is_seen(id));
        let before = candidates.len();
        candidates.extend(shared().filter(can_use).map(Candidate::from));
        // Some headers are included by the file that includes this one, or by the build.
        if candidates.len() == before && !is_function && !has_own {
            let everywhere = shared().filter(|shared| matches!(shared.scope, Scope::Everywhere));
            candidates.extend(everywhere.map(Candidate::from));
            return (distinct(candidates), !info.functions.is_empty());
        }
        (distinct(candidates), is_function)
    }

    /// What a definition of a header does, when it is the same as in all the other files.
    fn shared_meaning(&self, name: &[u8], candidate: Candidate<'l>) -> Option<&'l Meaning> {
        let shared = candidate.shared?;
        if self.file.is_some() && shared.meaning.get().is_none() {
            Lookup::new(self.macros, None).summary(name, candidate, 0);
        }
        let meaning = shared.meaning.get()?;
        (!self.changes_something(&meaning.words)).then_some(meaning)
    }

    /// What a definition does at a moment.
    fn summary(&self, name: &[u8], candidate: Candidate<'l>, moment: usize) -> Arc<Summary> {
        let definition = candidate.definition;
        let address = std::ptr::from_ref(definition).addr();
        if let Some(meaning) = self.meanings.borrow().get(&(address, moment)) {
            return self.use_meaning(meaning);
        }
        let unfinished = self.progress.borrow().unfinished.get(&address).cloned();
        if let Some((meaning, lowest)) = unfinished {
            self.progress.borrow_mut().met(lowest);
            return self.use_meaning(&meaning);
        }

        let (level, around) = {
            let mut progress = self.progress.borrow_mut();
            progress.stack.push(name.to_vec());
            let around = (progress.lowest.take(), std::mem::take(&mut progress.words));
            (progress.stack.len() - 1, around)
        };
        let summary = Arc::new(Summary::of(definition, self, moment));
        let mut progress = self.progress.borrow_mut();
        progress.stack.pop();
        progress.unfinished.retain(|_, (_, lowest)| *lowest < level);
        let lowest = std::mem::replace(&mut progress.lowest, around.0);
        let words = std::mem::replace(&mut progress.words, around.1);
        let meaning = Meaning {
            summary: summary.clone(),
            words: Arc::new(words),
        };
        progress.words.extend(meaning.words.iter());
        if let Some(lowest) = lowest.filter(|&lowest| lowest < level) {
            progress.met(lowest);
            progress.unfinished.insert(address, (meaning, lowest));
        } else if let (Some(shared), None) = (candidate.shared, self.file) {
            // Another thread can have found it too.
            let _ = shared.meaning.set(meaning);
        } else {
            let mut meanings = self.meanings.borrow_mut();
            meanings.insert((address, moment), meaning);
        }
        summary
    }

    fn use_meaning(&self, meaning: &Meaning) -> Arc<Summary> {
        if self.file.is_none() {
            let mut progress = self.progress.borrow_mut();
            progress.words.extend(meaning.words.iter());
        }
        meaning.summary.clone()
    }

    /// Whether the definitions of the file change what a macro of a header does, from all the
    /// names that this macro uses.
    fn changes_something(&self, words: &HashSet<u64>) -> bool {
        let Some(file) = self.file else {
            return false;
        };
        let names = &file.local.names;
        if names.len() < words.len() {
            let mut names = names.keys().filter(|name| words.contains(name));
            names.any(|&name| self.has_effect(file, name))
        } else {
            let mut words = words.iter().filter(|word| names.contains_key(word));
            words.any(|&name| self.has_effect(file, name))
        }
    }

    /// Whether a name that the file defines says more than a value. Often it doesn't: each file
    /// has its own `#define pr_fmt(fmt) "name: " fmt`.
    fn has_effect(&self, file: View<'l>, name: u64) -> bool {
        let local = file.local;
        if let Some(&known) = local.has_effect.borrow().get(&name) {
            return known;
        }
        // It can be asked again before the end, when a macro uses itself.
        local.has_effect.borrow_mut().insert(name, true);
        let lookup = Lookup::new(self.macros, Some(file));
        let text = &local.names[&name];
        let is_plain = |candidate: Candidate<'l>| {
            let summary = match lookup.shared_meaning(text, candidate) {
                Some(meaning) => meaning.summary.clone(),
                None => lookup.summary(text, candidate, usize::MAX),
            };
            let definition = candidate.definition;
            let other = definition.other_name();
            let other = other.and_then(|other| lookup.known(other, definition.context, usize::MAX));
            summary.is_plain() && other.is_none_or(|other| !other.has_parameters())
        };
        let own = local.definitions(text).filter(|own| own.is_useful);
        let shared = self.macros.definitions.get(&**text).into_iter().flatten();
        let mut all = own.map(Candidate::from).chain(shared.map(Candidate::from));
        let has_effect = !all.all(is_plain);
        local.has_effect.borrow_mut().insert(name, has_effect);
        has_effect
    }
}

impl Progress {
    fn met(&mut self, at: usize) {
        self.lowest = Some(self.lowest.map_or(at, |lowest| lowest.min(at)));
    }
}

fn distinct<'l>(candidates: impl IntoIterator<Item = Candidate<'l>>) -> Vec<Candidate<'l>> {
    let mut kept: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        let mut known = kept.iter();
        if !known.any(|known| known.definition.is_same(candidate.definition)) {
            kept.push(candidate);
        }
    }
    if kept.len() > MAX_DEFINITIONS {
        kept.clear();
    }
    kept
}
