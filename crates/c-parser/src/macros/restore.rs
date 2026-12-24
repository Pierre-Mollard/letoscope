//! Puts what was found in the text without macros back at its place in the original file.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::Read;
use super::replace::Replaced;
use super::text::{CHOICE, Origin, Part};
use crate::code::Code;
use crate::declaration::{Declaration, DeclarationKind, Declarations};
use crate::problem::Problem;
use crate::token::Token;
use crate::uses::{Use, UseKind, Uses};

/// A name, once it is back in the file.
struct Name {
    token: Token,
    /// When it is not written like this in the file.
    full: Option<Box<str>>,
}

struct Restorer<'r, 's, 'a> {
    replaced: &'r Replaced,
    /// Those of the text without macros.
    tokens: &'r [Token],
    file: Code<'s, 'a>,
}

pub(super) fn restore(
    replaced: &Replaced,
    tokens: &[Token],
    declarations: Declarations,
    uses: Uses,
    first: &mut Read,
) {
    let restorer = Restorer {
        replaced,
        tokens,
        file: Code {
            source: first.source,
            tokens: first.tokens,
        },
    };
    let declarations = restorer.declarations(declarations, &first.declarations);
    let uses = restorer.uses(uses, &declarations);
    first.declarations = declarations;
    first.uses = uses;
}

impl Restorer<'_, '_, '_> {
    /// `None` when it comes from the definition of a macro.
    fn name(&self, token: &Token) -> Option<Name> {
        let (start, source) = self.replaced.text.part_at(token.start);
        let at = |index: usize| self.file.tokens[index];
        match source {
            Part::Same(original) => {
                let index = self.file.index_at(original + token.start - start);
                Some(Name {
                    token: at(index),
                    full: None,
                })
            }
            Part::Replaced { origin, .. } => match origin {
                Origin::Original(index) => Some(Name {
                    token: at(index),
                    full: None,
                }),
                Origin::Pasted(index) => {
                    let text = &self.replaced.text.bytes[token.start..token.end];
                    Some(Name {
                        token: at(index),
                        full: Some(String::from_utf8_lossy(text).into()),
                    })
                }
                Origin::Definition => None,
            },
        }
    }

    /// The offset of a place, when it is written in the file.
    fn written(&self, offset: usize) -> Option<usize> {
        match self.replaced.text.part_at(offset) {
            (start, Part::Same(original)) => Some(original + offset - start),
            (
                start,
                Part::Replaced {
                    origin: Origin::Original(index),
                    ..
                },
            ) => Some(self.file.tokens[index].start + offset - start),
            _ => None,
        }
    }

    /// A part of the file: a macro that is only partly in it is taken completely.
    fn range(&self, range: &Range<usize>) -> Range<usize> {
        let text = &self.replaced.text;
        let last = range.end.max(range.start + 1) - 1;
        let call = |offset: usize| match text.part_at(offset).1 {
            Part::Replaced { call, .. } => Some(&self.replaced.calls[call]),
            Part::Same(_) => None,
        };
        if let (Some(first), Some(call)) = (call(range.start), call(last))
            && first == call
        {
            return self.inside_call(range.start, last).unwrap_or(call.clone());
        }
        let written = |offset: usize| self.written(offset).unwrap_or_default();
        let start = call(range.start).map_or_else(|| written(range.start), |call| call.start);
        let end = call(last).map_or_else(|| written(last) + 1, |call| call.end);
        start..end.max(start)
    }

    /// The place of `struct a { int b; }` in `NAME(struct a { int b; })`. `None` when something
    /// between two offsets isn't written in this order in the file.
    fn inside_call(&self, first: usize, last: usize) -> Option<Range<usize>> {
        let mut previous = None;
        for part in self.replaced.text.between(first, last) {
            match part {
                Part::Replaced {
                    origin: Origin::Original(index),
                    ..
                } if previous.is_none_or(|previous| previous < index) => previous = Some(index),
                _ => return None,
            }
        }
        Some(self.written(first)?..self.written(last)? + 1)
    }

    fn declarations(&self, found: Declarations, first: &Declarations) -> Declarations {
        let mut list: Vec<Declaration> = Vec::new();
        // The macros that declare something.
        let mut useful = HashSet::new();
        for declaration in found.list {
            let name = declaration.name.as_ref();
            let source = self.replaced.text.part_at(declaration.offset()).1;
            let restored = name.and_then(|name| self.name(name));
            let is_from_definition = matches!(
                source,
                Part::Replaced {
                    origin: Origin::Definition,
                    ..
                }
            );
            if is_from_definition {
                continue;
            }
            if let Part::Replaced { call, .. } = source {
                // A macro inside a macro: it says nothing more.
                if declaration.kind == DeclarationKind::MacroUse {
                    continue;
                }
                useful.insert(self.replaced.calls[call].start);
            }
            let range = self.range(&declaration.range);
            let body = declaration.body.as_ref().and_then(|body| {
                let start = self.written(body.start)?;
                let end = self.written(body.end - 1)? + 1;
                (start < end).then_some(start..end)
            });
            let (name, full_name) = match restored {
                Some(name) => (Some(name.token), name.full),
                None => (None, None),
            };
            list.push(Declaration {
                text: self.text(&declaration, &source),
                name,
                full_name,
                range,
                body,
                condition: declaration.condition.without(CHOICE),
                ..declaration
            });
        }
        // The macros that declare nothing are still there.
        let calls = self.replaced.calls.iter();
        let replaced: HashSet<_> = calls.map(|call| call.start).collect();
        let is_left = |declaration: &&Declaration| {
            declaration.kind == DeclarationKind::MacroUse
                && declaration.name.is_some_and(|name| {
                    replaced.contains(&name.start) && !useful.contains(&name.start)
                })
        };
        list.extend(first.list.iter().filter(is_left).cloned());
        list.sort_by_key(|declaration| {
            let Range { start, end } = declaration.range;
            (start, Reverse(end), declaration.offset())
        });
        Declarations {
            list: distinct(list),
            problems: self.problems(found.problems),
        }
    }

    /// The tokens of the file that describe a declaration.
    fn text(&self, declaration: &Declaration, source: &Part) -> Vec<usize> {
        let of_call = |call: usize| {
            let range = &self.replaced.calls[call];
            let indexes = self.file.index_at(range.start)..self.file.index_at(range.end);
            self.file.significant(indexes)
        };
        if let Part::Replaced { call, .. } = source {
            return of_call(*call).collect();
        }
        let mut text = Vec::new();
        for &index in &declaration.text {
            let offset = self.tokens[index].start;
            match self.replaced.text.part_at(offset) {
                (start, Part::Same(original)) => {
                    text.push(self.file.index_at(original + offset - start));
                }
                (_, Part::Replaced { call, .. }) => text.extend(of_call(call)),
            }
        }
        // Several tokens can come from the same macro. The order can be the one of a second
        // name, as in `int a, *b`, so only the neighbours are compared.
        let mut seen = HashSet::new();
        text.retain(|index| seen.insert(*index));
        text
    }

    fn problems(&self, problems: Vec<Problem>) -> Vec<Problem> {
        let mut list: Vec<_> = problems
            .into_iter()
            .map(|problem| Problem {
                offset: self.range(&(problem.offset..problem.offset + 1)).start,
                skipped: problem.skipped.map(|skipped| self.range(&skipped)),
                ..problem
            })
            .collect();
        list.dedup();
        list
    }

    fn uses(&self, found: Uses, declarations: &Declarations) -> Uses {
        let declared = declarations.list.iter().filter_map(|declaration| {
            let name = declaration.name?;
            let is_macro = declaration.kind == DeclarationKind::MacroUse;
            (!is_macro).then(|| (name.start, declaration.full_name.clone()))
        });
        let declared: HashSet<_> = declared.collect();
        let mut kept: HashMap<(usize, Option<Box<str>>), Use> = HashMap::new();
        for used in found.list {
            let Some(name) = self.name(&used.name) else {
                continue;
            };
            let key = (name.token.start, name.full.clone());
            if declared.contains(&key) {
                continue;
            }
            let field = used.field.and_then(|field| self.name(&field));
            let restored = Use {
                name: name.token,
                full_name: name.full,
                field: field.map(|field| field.token),
                ..used
            };
            // The same argument can be there several times: the clearest use is kept.
            let known = kept.entry(key).or_insert_with(|| restored.clone());
            if clarity(&restored) > clarity(known) {
                *known = restored;
            }
        }
        for &(start, kind) in &self.replaced.names {
            let name = self.file.tokens[self.file.index_at(start)];
            let key = (start, None);
            kept.entry(key).or_insert(Use {
                name,
                full_name: None,
                kind,
                field: None,
                is_local: false,
            });
        }
        let mut list: Vec<_> = kept.into_values().collect();
        list.sort_by(|one, other| {
            let key = |used: &Use| (used.name.start, used.full_name.clone());
            key(one).cmp(&key(other))
        });
        Uses {
            list,
            in_macros: Vec::new(),
            problems: self.problems(found.problems),
        }
    }
}

fn clarity(used: &Use) -> u8 {
    let kind = match used.kind {
        UseKind::ValueOrType => 0,
        UseKind::Macro => 1,
        UseKind::Value => 2,
        UseKind::Type => 3,
        UseKind::Struct | UseKind::Union | UseKind::Enum => 4,
        UseKind::PointerCall | UseKind::FieldCall => 5,
        UseKind::Call => 6,
    };
    2 * kind + u8::from(used.field.is_some())
}

/// Several definitions of a macro often declare the same thing.
fn distinct(list: Vec<Declaration>) -> Vec<Declaration> {
    let mut kept: Vec<Declaration> = Vec::with_capacity(list.len());
    // The first one that starts at the same place.
    let mut first = 0;
    for declaration in list {
        if kept
            .get(first)
            .is_none_or(|known| known.range.start != declaration.range.start)
        {
            first = kept.len();
        }
        let is_same = |known: &Declaration| {
            known.kind == declaration.kind
                && known.name == declaration.name
                && known.full_name == declaration.full_name
                && known.is_static == declaration.is_static
                && known.condition == declaration.condition
                && known.body == declaration.body
                && known.name.is_some()
                && (known.defined || !declaration.defined)
        };
        if !kept[first..].iter().any(is_same) {
            kept.push(declaration);
        }
    }
    kept
}
