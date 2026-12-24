//! The macros that one file defines, and where.

use std::borrow::Cow;
use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::Read;
use super::definition::Definition;
use super::lookup::{Scope, Shared};
use super::text::Context;
use crate::code::Code;
use crate::condition::Condition;
use crate::declaration::DeclarationKind;
use crate::directive::{BranchId, DirectiveKind, Directives, Include, Macro};
use crate::hash::{HashMap, HashSet, NameHasher};

type Name<'a> = Cow<'a, [u8]>;

/// The macros that a file defines, and what it declares.
#[derive(Default)]
pub(super) struct Local<'a> {
    changes: HashMap<Name<'a>, Vec<Change>>,
    /// The offsets of all the changes, in order.
    places: Vec<usize>,
    /// The offset of each `#include`, and its number. `None` when a macro gives the name.
    includes: Vec<(usize, Option<u32>)>,
    /// The names that change, by their hash.
    pub names: HashMap<u64, Name<'a>>,
    /// Those whose new definitions change what the macros of the headers do.
    pub has_effect: RefCell<HashMap<u64, bool>>,
    pub declared: HashSet<Name<'a>>,
    pub functions: HashSet<Name<'a>>,
}

struct Change {
    /// How many there are before it in the file.
    number: usize,
    /// `None` for `#undef`.
    definition: Option<Definition>,
    /// The branches of `#if` around it, without the guard of the file.
    branches: Rc<[BranchId]>,
}

/// The definitions of a name at one place of a file.
pub(super) struct Active<'l> {
    pub definitions: Vec<&'l Definition>,
    /// Those of the headers can still be there.
    pub can_be_shared: bool,
    /// They are all under a condition: under another one, it can be a function of a header.
    pub are_conditional: bool,
}

/// The branches around a directive. Usually, they are the same for the next one.
struct Around<'d> {
    branch: Option<BranchId>,
    branches: Rc<[BranchId]>,
    /// All of them must be true. `None` when they can't be.
    conditions: Option<Vec<&'d Condition>>,
    /// Only for C++ or assembly.
    is_other_language: bool,
}

impl<'d> Around<'d> {
    fn new(directives: &'d Directives, branch: Option<BranchId>) -> Self {
        let mut branches = Vec::new();
        let mut around = branch;
        while let Some(id) = around {
            let branch = directives.branch(id);
            if branch.guard.is_none() {
                branches.push(id);
            }
            around = branch.parent;
        }
        let conditions = directives.conditions_of(branch);
        let mut all = conditions.iter().flatten();
        let is_other_language =
            all.any(|condition| condition.needs_assembler() || condition.needs_cplusplus());
        Self {
            branch,
            branches: branches.into(),
            conditions,
            is_other_language,
        }
    }

    /// `#ifndef NAME` is one of the conditions.
    fn is_missing(&self, name: &[u8]) -> bool {
        let mut conditions = self.conditions.iter().flatten();
        conditions.any(|condition| match condition {
            Condition::Not(inner) => {
                matches!(&**inner, Condition::Defined(tested) if tested.as_bytes() == name)
            }
            _ => false,
        })
    }
}

impl<'a> Local<'a> {
    pub fn read(first: &Read<'_, 'a>) -> Self {
        let code = Code {
            source: first.source,
            tokens: first.tokens,
        };
        let mut local = Self::of_macros(code, first.directives, Context::File, |_| true);
        let names = local.changes.keys();
        local.names = names.map(|name| (hash(name), name.clone())).collect();
        for declaration in &first.declarations.list {
            use DeclarationKind::*;
            let Some(name) = declaration.name else {
                continue;
            };
            if declaration.kind == Function && declaration.can_be_macro(code) {
                continue;
            }
            let name = code.source.text(&name);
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

    /// The names of a header, with the definitions that the other files can use.
    ///
    /// Most macros are only names for a value. They are left out before anything else is done
    /// with them, because they are most of what the headers of a big project contain.
    pub fn shared(
        code: Code<'_, 'a>,
        directives: &Directives,
        context: Context,
    ) -> impl Iterator<Item = (Name<'a>, Vec<Shared>)> {
        let is_useful = |written: &Macro| Definition::is_useful(code, written);
        let local = Self::of_macros(code, directives, context, is_useful);
        let Self {
            changes,
            places,
            includes,
            ..
        } = local;
        changes.into_iter().map(move |(name, changes)| {
            let mut scopes: Vec<_> = kept(&changes, usize::MAX)
                .0
                .into_iter()
                .map(|at| (at, Scope::Everywhere))
                .collect();
            if changes.len() > 1 {
                for &(offset, number) in &includes {
                    for at in kept(&changes, moment(&places, offset)).0 {
                        match scopes.iter_mut().find(|(known, _)| *known == at) {
                            Some((_, scope)) => scope.add(number),
                            None => scopes.push((at, Scope::new(number))),
                        }
                    }
                }
            }
            let mut changes = changes;
            let shared = scopes.into_iter().filter_map(|(at, scope)| {
                let definition = changes[at].definition.take()?;
                Some(Shared::new(definition, scope))
            });
            let shared = shared.collect();
            (name, shared)
        })
    }

    /// Reads the macros for which `is_kept` is true.
    fn of_macros(
        code: Code<'_, 'a>,
        directives: &Directives,
        context: Context,
        is_kept: impl Fn(&Macro) -> bool,
    ) -> Self {
        let mut local = Self::default();
        let mut around = Around::new(directives, None);
        let mut include = 0;
        for directive in &directives.list {
            let (name, written) = match &directive.kind {
                DirectiveKind::Define(written) if is_kept(written) => {
                    (&written.name, Some(written))
                }
                DirectiveKind::Undef(name) => (name, None),
                DirectiveKind::Include(Include::Computed(_)) => {
                    local.includes.push((directive.start, None));
                    continue;
                }
                DirectiveKind::Include(_) => {
                    local.includes.push((directive.start, Some(include)));
                    include += 1;
                    continue;
                }
                _ => continue,
            };
            if around.branch != directive.branch {
                around = Around::new(directives, directive.branch);
            }
            if written.is_some() && around.is_other_language {
                continue;
            }
            let name = code.source.text(name);
            let definition = written.map(|written| {
                let is_default = around.is_missing(&name);
                Definition::read(code, written, is_default, context)
            });
            local.changes.entry(name).or_default().push(Change {
                number: local.places.len(),
                definition,
                branches: around.branches.clone(),
            });
            local.places.push(directive.start);
        }
        local
    }

    /// The number of changes before a place.
    pub fn moment(&self, offset: usize) -> usize {
        moment(&self.places, offset)
    }

    pub fn defines(&self, name: &[u8]) -> bool {
        self.changes.contains_key(name)
    }

    /// All the definitions of a name.
    pub fn definitions(&self, name: &[u8]) -> impl Iterator<Item = &Definition> {
        let changes = self.changes.get(name).into_iter().flatten();
        changes.filter_map(|change| change.definition.as_ref())
    }

    pub fn active(&self, name: &[u8], moment: usize) -> Active<'_> {
        let changes = self.changes.get(name).map_or(&[][..], |changes| changes);
        let (kept, is_removed) = kept(changes, moment);
        let kept = || kept.iter().map(|&at| &changes[at]);
        let definitions = kept().filter_map(|change| change.definition.as_ref());
        let definitions: Vec<_> = definitions.collect();
        Active {
            can_be_shared: !is_removed && definitions.iter().all(|found| found.is_default),
            are_conditional: kept().all(|change| !change.branches.is_empty()),
            definitions,
        }
    }
}

fn moment(places: &[usize], offset: usize) -> usize {
    places.partition_point(|&place| place <= offset)
}

/// The definitions that are still there at a moment, among the changes of a name. Also whether
/// all those before were removed.
fn kept(changes: &[Change], moment: usize) -> (Vec<usize>, bool) {
    let mut kept: Vec<usize> = Vec::new();
    let mut is_removed = false;
    for (at, change) in changes.iter().enumerate() {
        if change.number >= moment {
            break;
        }
        if change.definition.is_some() {
            kept.push(at);
            continue;
        }
        // Under a condition, `#undef` only removes what was defined under the same one.
        match change.branches.first() {
            Some(branch) => kept.retain(|&at| !changes[at].branches.contains(branch)),
            None => {
                kept.clear();
                is_removed = true;
            }
        }
    }
    (kept, is_removed)
}

pub(super) fn hash(name: &[u8]) -> u64 {
    let mut hasher = NameHasher::default();
    name.hash(&mut hasher);
    hasher.finish()
}
