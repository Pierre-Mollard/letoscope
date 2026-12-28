//! Finds the definitions that a name can mean at a place, and what they do.
//!
//! What a definition does depends on the other macros in it. For the macros of the headers, it is
//! the same for all the files, except those that define one of these other macros again.

use crate::{Saved, saved_struct};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use super::Macros;
use super::definition::Definition;
use super::local::{Local, hash};
use super::summary::Summary;
use super::text::Context;
use crate::hash::{HashMap, HashSet};
use crate::headers::{HeaderId, Seen};
use crate::template::is_header;

/// Beyond this number of definitions, the name is too common to say something.
const MAX_DEFINITIONS: usize = 64;

/// A definition of a header.
#[derive(Debug)]
pub(super) struct Shared {
    pub definition: Definition,
    pub scope: Scope,
    /// The header removes the definition of another one before it.
    pub is_replacement: bool,
    /// What it does, once somebody needed to know it.
    meaning: OnceLock<Meaning>,
}

/// Which files can use a definition of a header.
///
/// ```c
/// #define COLOR(name) name,
/// #include "colors.h"
/// #undef COLOR
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Scope {
    /// Those that include the header: the definition is still there at its end.
    pub is_everywhere: bool,
    /// The numbers of the `#include`s of the header where the definition is there, when the
    /// name has several definitions.
    pub numbers: Vec<u32>,
    /// There is also an `#include` that a macro gives: it can be any file.
    pub is_computed: bool,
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
    /// The definitions come from headers that nothing includes here: in a folder with several
    /// programs, they can be those of another program.
    pub is_guess: bool,
    /// Where the name is written.
    context: Context,
}

/// The definitions that a name can mean.
#[derive(Default)]
struct Candidates<'l> {
    list: Vec<Candidate<'l>>,
    is_function: bool,
    is_guess: bool,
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
    /// Whether to give the definitions that are only a guess.
    can_guess: Cell<bool>,
    /// Whether some were given.
    has_guessed: Cell<bool>,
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
    pub seen: &'l Seen,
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
    pub fn new(definition: Definition, scope: Scope, is_replacement: bool) -> Self {
        Self {
            definition,
            scope,
            is_replacement,
            meaning: OnceLock::new(),
        }
    }

    /// Whether nothing changes for the files that use one instead of the other.
    pub fn is_same(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.is_replacement == other.is_replacement
            && self.definition == other.definition
    }

    /// The same for a header that has another number.
    pub fn is_same_text(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.is_replacement == other.is_replacement
            && self.definition.is_same_text(&other.definition)
    }

    /// What it does is only known with its arguments, so its names were not looked at.
    pub fn is_read_later(&self) -> bool {
        self.definition.pastes_parameter()
    }

    /// Forgets what it does when it depends on one of these names. `false` when nothing was
    /// forgotten.
    pub fn forget(&mut self, words: &HashSet<u64>) -> bool {
        let meaning = self.meaning.get();
        let is_changed = meaning.is_some_and(|meaning| {
            !meaning.words.is_disjoint(words)
                || self.is_read_later() && self.definition.words().any(|word| words.contains(&word))
        });
        if is_changed {
            self.meaning = OnceLock::new();
        }
        is_changed
    }
}

impl Scope {
    /// Adds an `#include`. `None` when a macro gives its name.
    pub fn add(&mut self, number: Option<u32>) {
        self.numbers.extend(number);
        self.is_computed |= number.is_none();
    }
}

impl Known<'_> {
    /// Whether it is used like `NAME(a)`.
    pub fn has_parameters(&self) -> bool {
        let mut definitions = self.definitions.iter();
        definitions.any(|(definition, _)| definition.parameters.is_some())
    }

    /// A guess can't say that an argument written in the file is not used: it could be another
    /// macro.
    pub fn can_miss_uses(&self) -> bool {
        self.is_guess && self.context == Context::File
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
            can_guess: Cell::new(true),
            has_guessed: Cell::new(false),
        }
    }

    /// Whether some headers are templates, such as `config.h.in`.
    pub fn has_templates(&self) -> bool {
        self.macros.has_templates
    }

    /// Before each macro of the file: whether the definitions that are only a guess can be used.
    pub fn start(&self, can_guess: bool) {
        self.can_guess.set(can_guess);
        self.has_guessed.set(false);
    }

    /// Whether what was found since the start depends on a guess.
    pub fn has_guessed(&self) -> bool {
        self.has_guessed.get()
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
        let known = self.known_or_guess(name, context, moment)?;
        if known.is_guess {
            if !self.can_guess.get() {
                return None;
            }
            self.has_guessed.set(true);
        }
        Some(known)
    }

    fn known_or_guess(&self, name: &[u8], context: Context, moment: usize) -> MaybeKnown<'l> {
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
        let Candidates {
            list: candidates,
            is_function,
            is_guess,
        } = self.candidates(name, &info, context, moment);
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
                is_guess,
                context,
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

    fn candidates(
        &self,
        name: &[u8],
        info: &Name<'l>,
        context: Context,
        moment: usize,
    ) -> Candidates<'l> {
        let sure = |list: Vec<Candidate<'l>>, is_function| Candidates {
            list: distinct(list),
            is_function,
            is_guess: false,
        };
        let mut candidates: Vec<Candidate> = Vec::new();
        if let Some(file) = self.file {
            let local = file.local;
            if info.is_local {
                let active = local.active(name, moment);
                let definitions = active.definitions.into_iter().map(Candidate::from);
                if !active.can_be_shared {
                    let mut functions = info.functions.iter();
                    let is_function = (!active.are_sure && local.functions.contains(name))
                        || (active.are_conditional && functions.any(|&id| file.seen.contains(id)));
                    return sure(definitions.collect(), is_function);
                }
                candidates.extend(definitions);
            } else if context == Context::File && local.declared.contains(name) {
                return sure(Vec::new(), true);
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
                // `#undef A`, `#define A`: the same code does something else each time, and the
                // other headers of the file can change it again in the same way.
                if let Some(file) = self.file
                    && own().any(|shared| shared.is_replacement)
                {
                    let is_seen = |shared: &&Shared| match shared.definition.context {
                        Context::Header(id) => file.seen.contains(id),
                        Context::File => false,
                    };
                    let others = shared().filter(|shared| {
                        shared.is_replacement && shared.definition.context != context
                    });
                    candidates.extend(others.filter(is_seen).map(Candidate::from));
                }
                let mut functions = info.functions.iter();
                let is_function = functions.any(|&id| Context::Header(id) == context);
                return sure(candidates, is_function);
            }
        }
        let headers = self.macros.headers();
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
        let can_use = |shared: &&Shared| {
            let Context::Header(id) = shared.definition.context else {
                return true;
            };
            let scope = &shared.scope;
            ((scope.is_everywhere || scope.is_computed) && is_seen(id))
                || user.is_some_and(|user| headers.includes(id, &scope.numbers, user))
        };
        let is_function = info.functions.iter().any(|&id| is_seen(id));
        let before = candidates.len();
        // A `.c` file that another one includes usually defines its macros for itself.
        let clearest = |mut found: Vec<&'l Shared>| {
            let is_from_header = |shared: &&Shared| match shared.definition.context {
                Context::Header(id) => is_header(headers.path(id)),
                Context::File => true,
            };
            if found.len() > 1 && found.iter().any(is_from_header) {
                found.retain(is_from_header);
            }
            found.into_iter().map(Candidate::from)
        };
        candidates.extend(clearest(shared().filter(can_use).collect()));
        // Some headers are included by the file that includes this one, or by the build.
        if candidates.len() == before && !is_function && !has_own {
            let everywhere = shared().filter(|shared| shared.scope.is_everywhere);
            candidates.extend(clearest(everywhere.collect()));
            return Candidates {
                list: distinct(candidates),
                is_function: !info.functions.is_empty(),
                is_guess: true,
            };
        }
        sure(candidates, is_function)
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
            // `#define copy const`: a word of C is not replaced, but it can be a macro too.
            progress.words.extend(definition.other_name().map(hash));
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

saved_struct!(Scope {
    is_everywhere,
    numbers,
    is_computed
});

/// What it does is found again when somebody needs it.
impl Saved for Shared {
    fn save(&self, out: &mut Vec<u8>) {
        self.definition.save(out);
        self.scope.save(out);
        self.is_replacement.save(out);
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        let definition = Definition::load(from)?;
        Some(Self::new(definition, Scope::load(from)?, bool::load(from)?))
    }
}
