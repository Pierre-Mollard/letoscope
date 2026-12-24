//! Finds the definitions that a name can mean at a place, and what they do.
//!
//! What a definition does depends on the other macros in it. For the macros of the headers, it is
//! the same for all the files, except those that define one of these other macros again.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use super::definition::Definition;
use super::headers::{HeaderId, Headers};
use super::summary::Summary;
use super::text::Context;
use super::{Macros, Read};
use crate::code::Code;
use crate::declaration::DeclarationKind;
use crate::directive::{BranchId, DirectiveKind, Directives, Include};

/// Beyond this number of definitions, the name is too common to say something.
const MAX_DEFINITIONS: usize = 64;

/// The macros that a file defines, and what it declares.
#[derive(Default)]
pub(super) struct Local {
    changes: HashMap<Vec<u8>, Vec<Change>>,
    /// The offsets of all the changes, in order.
    places: Vec<usize>,
    /// The offset of each `#include`, and its number. `None` when a macro gives the name.
    includes: Vec<(usize, Option<u32>)>,
    /// The names that change, by their hash.
    names: HashMap<u64, Vec<u8>>,
    /// Those whose new definitions change what the macros of the headers do.
    has_effect: RefCell<HashMap<u64, bool>>,
    declared: HashSet<Vec<u8>>,
    functions: HashSet<Vec<u8>>,
}

struct Change {
    /// How many there are before it in the file.
    number: usize,
    /// `None` for `#undef`.
    definition: Option<Definition>,
    /// The branches of `#if` around it, without the guard of the file.
    branches: Vec<BranchId>,
}

/// The definitions of a name at one place of a file.
struct Active<'l> {
    definitions: Vec<&'l Definition>,
    /// Those of the headers can still be there.
    can_be_shared: bool,
    /// They are all under a condition: under another one, it can be a function of a header.
    are_conditional: bool,
}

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
    /// The moment is the number of changes in the file before the place where the name is used.
    found: RefCell<HashMap<(Context, usize), NamesKnown<'l>>>,
    /// The same for each definition, by its address.
    meanings: RefCell<HashMap<(usize, usize), Meaning>>,
    progress: RefCell<Progress>,
}

/// The file being read.
#[derive(Clone, Copy)]
pub(super) struct View<'l> {
    pub local: &'l Local,
    /// The headers it can see.
    pub seen: &'l Headers,
    /// When it is itself a header.
    pub id: Option<HeaderId>,
}

type NamesKnown<'l> = HashMap<Vec<u8>, Option<Rc<Known<'l>>>>;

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

impl Local {
    pub fn read(first: &Read) -> Self {
        let code = Code {
            source: first.source,
            tokens: first.tokens,
        };
        let mut local = Self::of_macros(code, first.directives, Context::File);
        for declaration in &first.declarations.list {
            use DeclarationKind::*;
            let Some(name) = declaration.name else {
                continue;
            };
            if declaration.kind == Function && declaration.can_be_macro(code) {
                continue;
            }
            let name = code.source.text(&name).into_owned();
            match declaration.kind {
                Function => {
                    local.functions.insert(name.clone());
                    local.declared.insert(name);
                }
                Variable | Typedef | EnumValue => _ = local.declared.insert(name),
                Struct | Union | Enum | MacroUse => {}
            }
        }
        local
    }

    pub fn of_macros(code: Code, directives: &Directives, context: Context) -> Self {
        let mut local = Self::default();
        for directive in &directives.list {
            let (name, definition) = match &directive.kind {
                DirectiveKind::Define(written) => {
                    let condition = directives.condition_at(directive.start);
                    if condition.needs_assembler() || condition.needs_cplusplus() {
                        continue;
                    }
                    let definition = Definition::read(code, written, &condition, context);
                    (&written.name, Some(definition))
                }
                DirectiveKind::Undef(name) => (name, None),
                DirectiveKind::Include(include) => {
                    let is_known = !matches!(include, Include::Computed(_));
                    let known = local.includes.iter().filter(|(_, number)| number.is_some());
                    let number = is_known.then(|| known.count() as u32);
                    local.includes.push((directive.start, number));
                    continue;
                }
                _ => continue,
            };
            let mut branches = Vec::new();
            let mut around = directive.branch;
            while let Some(id) = around {
                let branch = directives.branch(id);
                if branch.guard.is_none() {
                    branches.push(id);
                }
                around = branch.parent;
            }
            let name = code.source.text(name).into_owned();
            local.names.insert(hash(&name), name.clone());
            local.changes.entry(name).or_default().push(Change {
                number: local.places.len(),
                definition,
                branches,
            });
            local.places.push(directive.start);
        }
        local
    }

    pub fn moment(&self, offset: usize) -> usize {
        self.places.partition_point(|&place| place <= offset)
    }

    fn active(&self, name: &[u8], moment: usize) -> Active<'_> {
        let mut kept: Vec<&Change> = Vec::new();
        let mut is_removed = false;
        for change in self.changes.get(name).into_iter().flatten() {
            if change.number >= moment {
                break;
            }
            if change.definition.is_some() {
                kept.push(change);
                continue;
            }
            // Under a condition, `#undef` only removes what was defined under the same one.
            match change.branches.first() {
                Some(branch) => kept.retain(|kept| !kept.branches.contains(branch)),
                None => {
                    kept.clear();
                    is_removed = true;
                }
            }
        }
        let are_conditional = kept.iter().all(|change| !change.branches.is_empty());
        let definitions = kept.iter().filter_map(|change| change.definition.as_ref());
        let definitions: Vec<_> = definitions.collect();
        Active {
            can_be_shared: !is_removed && definitions.iter().all(|found| found.is_default),
            are_conditional,
            definitions,
        }
    }

    /// The names and definitions that the other files can use.
    pub fn shared(self) -> Vec<(Vec<u8>, Vec<Shared>)> {
        let names = self.changes.keys().map(|name| {
            let useful = |definition: &&Definition| definition.is_useful(name);
            let left = self.active(name, usize::MAX).definitions;
            let left = left.into_iter().filter(useful);
            let mut shared: Vec<_> = left.map(|found| (found, Scope::Everywhere)).collect();
            if self.changes[name].len() > 1 {
                for &(offset, number) in &self.includes {
                    let active = self.active(name, self.moment(offset)).definitions;
                    for definition in active.into_iter().filter(useful) {
                        let mut known = shared.iter_mut();
                        let known = known.find(|(known, _)| std::ptr::eq(*known, definition));
                        match known {
                            Some((_, scope)) => scope.add(number),
                            None => shared.push((definition, Scope::new(number))),
                        }
                    }
                }
            }
            let shared = shared.into_iter();
            let shared = shared.map(|(definition, scope)| Shared::new(definition.clone(), scope));
            (name.clone(), shared.collect())
        });
        names.collect()
    }
}

impl Scope {
    fn new(number: Option<u32>) -> Self {
        Self::Included {
            numbers: number.into_iter().collect(),
            is_computed: number.is_none(),
        }
    }

    fn add(&mut self, number: Option<u32>) {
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

impl<'l> Lookup<'l> {
    pub fn new(macros: &'l Macros, file: Option<View<'l>>) -> Self {
        Self {
            macros,
            file,
            found: RefCell::default(),
            meanings: RefCell::default(),
            progress: RefCell::default(),
        }
    }

    /// `None` when the name is not the one of a macro.
    pub fn known(&self, name: &[u8], context: Context, moment: usize) -> Option<Rc<Known<'l>>> {
        let is_shared = self.macros.definitions.contains_key(name);
        let is_local = self
            .file
            .is_some_and(|file| file.local.changes.contains_key(name));
        if self.file.is_none() {
            self.progress.borrow_mut().words.insert(hash(name));
        }
        if !is_shared && !is_local {
            return None;
        }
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
        if is_first
            && let Some(names) = self.found.borrow().get(&(context, moment))
            && let Some(known) = names.get(name)
        {
            return known.clone();
        }
        let (definitions, is_function) = self.definitions(name, context, moment);
        let known = (!definitions.is_empty()).then(|| {
            let definitions = definitions.into_iter();
            let definitions = definitions.map(|found| (found, self.summary(name, found, moment)));
            Rc::new(Known {
                definitions: definitions.collect(),
                is_function,
            })
        });
        if is_first {
            let mut found = self.found.borrow_mut();
            let names = found.entry((context, moment)).or_default();
            names.insert(name.to_vec(), known.clone());
        }
        known
    }

    /// The definitions that a name can mean, and whether it can also be a function.
    fn definitions(
        &self,
        name: &[u8],
        context: Context,
        moment: usize,
    ) -> (Vec<&'l Definition>, bool) {
        let mut definitions = Vec::new();
        if let Some(file) = self.file {
            let local = file.local;
            if local.changes.contains_key(name) {
                let active = local.active(name, moment);
                if !active.can_be_shared {
                    let functions = self.macros.functions.get(name);
                    let mut functions = functions.into_iter().flatten();
                    let is_function = local.functions.contains(name)
                        || (active.are_conditional && functions.any(|&id| file.seen.contains(id)));
                    return (distinct(active.definitions), is_function);
                }
                definitions = active.definitions;
            } else if context == Context::File && local.declared.contains(name) {
                return (Vec::new(), true);
            }
        }
        let shared = self.macros.definitions.get(name);
        // Those of the file itself are already there, at the right moment.
        let file = self.file.and_then(|file| file.id).map(Context::Header);
        let is_other = |shared: &&Shared| Some(shared.definition.context) != file;
        let shared = || shared.into_iter().flatten().filter(is_other);
        let functions = self.macros.functions.get(name).map_or(&[][..], |ids| ids);

        let own = || shared().filter(|shared| shared.definition.context == context);
        let has_own = context != Context::File && own().next().is_some();
        if has_own {
            definitions.extend(own().map(|shared| &shared.definition));
            // `#ifndef A`, `#define A`: usually, somebody else defines it.
            if own().any(|shared| !shared.definition.is_default) {
                let mut functions = functions.iter();
                let is_function = functions.any(|&id| Context::Header(id) == context);
                return (distinct(definitions), is_function);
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
        let is_function = functions.iter().any(|&id| is_seen(id));
        let before = definitions.len();
        definitions.extend(shared().filter(can_use).map(|shared| &shared.definition));
        // Some headers are included by the file that includes this one, or by the build.
        if definitions.len() == before && !is_function && !has_own {
            let everywhere = shared().filter(|shared| matches!(shared.scope, Scope::Everywhere));
            definitions.extend(everywhere.map(|shared| &shared.definition));
            return (distinct(definitions), !functions.is_empty());
        }
        (distinct(definitions), is_function)
    }

    fn summary(&self, name: &[u8], definition: &'l Definition, moment: usize) -> Arc<Summary> {
        let address = std::ptr::from_ref(definition).addr();
        let shared = (definition.context != Context::File).then(|| {
            let shared = self.macros.definitions[name].iter();
            let mut shared = shared.filter(|shared| std::ptr::eq(&shared.definition, definition));
            shared.next().expect("it comes from there")
        });
        // The same in all the files.
        if let Some(shared) = shared {
            if self.file.is_some() && shared.meaning.get().is_none() {
                Lookup::new(self.macros, None).summary(name, definition, 0);
            }
            if let Some(meaning) = shared.meaning.get()
                && !meaning.words.iter().any(|&word| self.has_effect(word))
            {
                return self.use_meaning(meaning);
            }
        }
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
        } else if let (Some(shared), None) = (shared, self.file) {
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

    /// Whether the definitions of the file change something, when a macro of a header uses this
    /// name. Often they don't: each file has its own `#define pr_fmt(fmt) "name: " fmt`.
    fn has_effect(&self, name: u64) -> bool {
        let Some(file) = self.file else {
            return false;
        };
        let local = file.local;
        let Some(text) = local.names.get(&name) else {
            return false;
        };
        if let Some(&known) = local.has_effect.borrow().get(&name) {
            return known;
        }
        // It can be asked again before the end, when a macro uses itself.
        local.has_effect.borrow_mut().insert(name, true);
        let lookup = Lookup::new(self.macros, Some(file));
        let is_plain = |definition: &'l Definition| {
            let summary = lookup.summary(text, definition, usize::MAX);
            let other = summary.other_name.as_ref();
            let other = other.and_then(|other| lookup.known(other, definition.context, usize::MAX));
            summary.is_plain() && other.is_none_or(|other| !other.has_parameters())
        };
        let own = local.changes[text].iter();
        let own = own.filter_map(|change| change.definition.as_ref());
        let shared = self.macros.definitions.get(&**text).into_iter().flatten();
        let shared = shared.map(|shared| &shared.definition);
        let mut useful = own.filter(|own| own.is_useful(text)).chain(shared);
        let has_effect = !useful.all(is_plain);
        local.has_effect.borrow_mut().insert(name, has_effect);
        has_effect
    }
}

impl Progress {
    fn met(&mut self, at: usize) {
        self.lowest = Some(self.lowest.map_or(at, |lowest| lowest.min(at)));
    }
}

fn distinct<'l>(definitions: impl IntoIterator<Item = &'l Definition>) -> Vec<&'l Definition> {
    let mut kept: Vec<&Definition> = Vec::new();
    for definition in definitions {
        if !kept.iter().any(|known| known.is_same(definition)) {
            kept.push(definition);
        }
    }
    if kept.len() > MAX_DEFINITIONS {
        kept.clear();
    }
    kept
}

fn hash(name: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}
