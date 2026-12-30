//! Puts what was found in the text without macros back at its place in the original file.

use std::cmp::Reverse;
use std::ops::Range;

use super::Read;
use super::replace::Replaced;
use super::text::{CHOICE, Origin, Part};
use crate::code::Code;
use crate::declaration::{Declaration, DeclarationKind, Declarations};
use crate::file::Asked;
use crate::hash::HashSet;
use crate::mistake::{Mistake, MistakeKind};
use crate::problem::Problem;
use crate::token::Token;
use crate::uses::{LocalNames, SetId, Use, UseKind, Uses};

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
    if let Some(definitions) = &mut first.definitions {
        let place = |start: usize| restorer.origin(start).0;
        let call = |start: usize| restorer.origin(start).1.unwrap_or(start);
        let name = |token: &Token| {
            let name = restorer.name(token)?;
            Some((name.token, name.full))
        };
        definitions.restore(&place, &call, &name);
    }
    let locals =
        (first.asked >= Asked::Locals).then(|| restorer.locals(&uses.locals, &first.uses.locals));
    let mut uses = uses;
    let mistakes = std::mem::take(&mut uses.mistakes).into_iter();
    let mistakes = mistakes.filter_map(|one| restorer.mistake(one)).collect();
    let mut uses = restorer.uses(uses, &declarations, &first.uses);
    uses.locals = locals.unwrap_or_default();
    uses.mistakes = mistakes;
    first.declarations = declarations;
    first.uses = uses;
}

impl Restorer<'_, '_, '_> {
    /// `None` when it comes from the definition of a macro.
    fn name(&self, token: &Token) -> Option<Name> {
        let (start, source) = self.replaced.text.part_at(token.start());
        let at = |index: u32| self.file.tokens[index as usize];
        match source {
            Part::Same(original) => {
                let index = self.file.index_at(original + token.start() - start);
                Some(Name {
                    token: self.file.tokens[index],
                    full: None,
                })
            }
            Part::Replaced { origin, .. } => match origin {
                Origin::Original(index) => Some(Name {
                    token: at(index),
                    full: None,
                }),
                Origin::Pasted(index) => {
                    let text = &self.replaced.text.bytes[token.start()..token.end()];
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
            ) => Some(self.file.tokens[index as usize].start() + offset - start),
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
        let mut useful = HashSet::default();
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
                    replaced.contains(&name.start()) && !useful.contains(&name.start())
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
            fragments: first.fragments.clone(),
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
            let offset = self.tokens[index].start();
            match self.replaced.text.part_at(offset) {
                (start, Part::Same(original)) => {
                    text.push(self.file.index_at(original + offset - start));
                }
                (_, Part::Replaced { call, .. }) => text.extend(of_call(call)),
            }
        }
        // Several tokens can come from the same macro. The order can be the one of a second
        // name, as in `int a, *b`, so only the neighbours are compared.
        let mut seen = HashSet::default();
        text.retain(|index| seen.insert(*index));
        text
    }

    /// `None` when all of it comes from a macro.
    fn mistake(&self, found: Mistake) -> Option<Mistake> {
        let names = found.names.into_iter();
        let names = names.map(|name| self.written(name).or(self.origin(name).1));
        // The name comes from the definition of a macro: nobody can say what is wrong.
        let names: Option<Vec<usize>> = names.collect();
        // A macro that gives nothing is there.
        let mut between = self.replaced.text.between(found.range.start, found.at);
        let has_macro = between.any(|part| {
            matches!(
                part,
                Part::Replaced {
                    origin: Origin::Definition,
                    ..
                }
            )
        });
        if found.kind == MistakeKind::MissingValue && has_macro {
            return None;
        }
        let is_from_macro = |offset: usize| {
            let part = self.replaced.text.part_at(offset).1;
            matches!(
                part,
                Part::Replaced {
                    origin: Origin::Definition,
                    ..
                }
            )
        };
        let is_made = is_from_macro(found.range.start) && found.is_in_fields;
        if is_from_macro(found.at) || is_made {
            return None;
        }
        // It is wrong in the macro, and not here.
        if found.open.is_some_and(|open| self.written(open).is_none()) {
            return None;
        }
        Some(Mistake {
            range: self.range(&found.range),
            at: self.range(&(found.at..found.at + 1)).start,
            open: found.open.and_then(|open| self.written(open)),
            names: names?,
            ..found
        })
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

    /// What a side that no macro was given uses, from the first reading. It doesn't know the
    /// names that the macro declares: these are the names that are also written in the side that
    /// was read, without being used there.
    fn uses_of_side(&self, side: &Range<usize>, found: &[Use], first: &Uses) -> Vec<Use> {
        let place = |offset| {
            first
                .list
                .partition_point(|used| used.name.start() < offset)
        };
        let mut uses = first.list[place(side.start)..place(side.end)].to_vec();
        let calls = &self.replaced.calls;
        let after = calls.partition_point(|call| call.start <= side.start);
        let Some(call) = after.checked_sub(1).map(|at| &calls[at]) else {
            return uses;
        };
        let text = |token: &Token| self.file.source.text(token);
        let is_here = |used: &&Use| call.contains(&used.name.start());
        let used: HashSet<_> = found
            .iter()
            .filter(is_here)
            .map(|one| text(&one.name))
            .collect();
        let is_read = |index: &usize| {
            let start = self.file.tokens[*index].start();
            let mut sides = self.replaced.other_sides.iter();
            !sides.any(|side| side.contains(&start))
        };
        let tokens = self.file.index_at(call.start)..self.file.index_at(call.end);
        let tokens = self.file.significant(tokens).filter(is_read);
        let written: HashSet<_> = tokens.map(|index| self.file.text(index)).collect();
        uses.retain(|one| {
            let name = text(&one.name);
            used.contains(&name) || !written.contains(&name)
        });
        uses
    }

    fn uses(&self, found: Uses, declarations: &Declarations, first: &Uses) -> Uses {
        let declared = declarations.list.iter().filter_map(|declaration| {
            let name = declaration.name?;
            let is_macro = declaration.kind == DeclarationKind::MacroUse;
            (!is_macro).then(|| (name.start(), declaration.full_name.as_deref()))
        });
        let declared: HashSet<_> = declared.collect();
        let mut list = Vec::with_capacity(found.list.len() + self.replaced.names.len());
        for used in found.list {
            let Some(name) = self.name(&used.name) else {
                continue;
            };
            if declared.contains(&(name.token.start(), name.full.as_deref())) {
                continue;
            }
            // Each definition of `__string` is for one stage of `TRACE_EVENT`. When they are mixed,
            // an argument can look like something global.
            let is_value = matches!(used.kind, UseKind::Value | UseKind::ValueOrType);
            let arguments = &first.macro_arguments;
            if is_value
                && name.full.is_none()
                && arguments.binary_search(&name.token.start()).is_ok()
            {
                continue;
            }
            let field = used.field.and_then(|field| self.name(&field));
            list.push(Use {
                name: name.token,
                full_name: name.full,
                field: field.map(|field| field.token),
                ..used
            });
        }
        for side in &self.replaced.other_sides {
            let others = self.uses_of_side(side, &list, first);
            list.extend(others);
        }
        // The macros themselves come after what is known about the same names.
        let is_from_text = list.len();
        let mut order: Vec<usize> = (0..is_from_text).collect();
        list.extend(self.replaced.names.iter().map(|&(start, kind)| Use {
            name: self.file.tokens[self.file.index_at(start)],
            full_name: None,
            kind,
            field: None,
            is_local: false,
        }));
        order.extend(is_from_text..list.len());
        let key = |at: usize| (list[at].name.start(), list[at].full_name.as_deref());
        order.sort_by(|&one, &other| key(one).cmp(&key(other)));
        // The same argument can be there several times: the clearest use is kept.
        let clearest = order
            .chunk_by(|&one, &other| key(one) == key(other))
            .map(|same| {
                let mut best = same[0];
                for &at in &same[1..] {
                    if at < is_from_text && clarity(&list[at]) > clarity(&list[best]) {
                        best = at;
                    }
                }
                best
            });
        let clearest: Vec<_> = clearest.collect();
        let mut list: Vec<_> = list.into_iter().map(Some).collect();
        let kept = clearest.into_iter().filter_map(|at| list[at].take());
        Uses {
            list: kept.collect(),
            in_macros: Vec::new(),
            problems: self.problems(found.problems),
            macro_arguments: Vec::new(),
            locals: LocalNames::default(),
            mistakes: Vec::new(),
        }
    }

    /// The place of the file where a name is written, or else the start of the macro that gives it.
    fn origin(&self, start: usize) -> (Option<usize>, Option<usize>) {
        match self.replaced.text.part_at(start) {
            (from, Part::Same(original)) => (Some(original + start - from), None),
            (_, Part::Replaced { origin, call }) => match origin {
                Origin::Original(index) | Origin::Pasted(index) => {
                    (Some(self.file.tokens[index as usize].start()), None)
                }
                Origin::Definition => (None, Some(self.replaced.calls[call].start)),
            },
        }
    }

    fn locals(&self, found: &LocalNames, first: &LocalNames) -> LocalNames {
        let part_at = |start: usize| self.origin(start);
        // What a macro declares without being told its name is at its call.
        let declared = |&start: &usize| {
            let (written, call) = part_at(start);
            written.or(call).expect("it is one of the two")
        };
        let sets = found.sets.iter();
        let mut sets: Vec<Vec<usize>> =
            sets.map(|set| set.iter().map(declared).collect()).collect();
        let names = found.names.iter();
        let names = names.filter_map(|&(start, set)| Some((part_at(start).0?, set)));
        let mut names: Vec<_> = names.collect();
        // A macro can do nothing with an argument. Then only the first reading knows it.
        let is_read: HashSet<u32> = self.replaced.text.originals().collect();
        let calls = &self.replaced.calls;
        let is_lost = |start: usize| {
            let call = calls
                .partition_point(|call| call.start <= start)
                .checked_sub(1);
            let is_in_call = call.is_some_and(|call| calls[call].contains(&start));
            is_in_call && !is_read.contains(&(self.file.index_at(start) as u32))
        };
        let lost = first.names.iter().filter(|(start, _)| is_lost(*start));
        for &(start, set) in lost {
            names.push((start, sets.len() as SetId));
            sets.push(first.sets[set as usize].clone());
        }
        let cursor = found.cursor.clone().or_else(|| {
            let mut lost = first.cursor.clone()?;
            for (_, set, _) in &mut lost.names {
                sets.push(first.sets[*set as usize].clone());
                *set = sets.len() as SetId - 1;
            }
            Some(lost)
        });
        let global = found.global.iter();
        LocalNames {
            names,
            sets,
            global: global.filter_map(|&start| part_at(start).0).collect(),
            cursor,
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
        match kept[first..].iter_mut().find(|known| is_same(known)) {
            Some(known) => {
                // It is only weak if all the definitions of the macro say it.
                known.is_weak &= declaration.is_weak;
                if !known.defined && known.alias.is_none() {
                    known.alias = declaration.alias;
                }
            }
            None => kept.push(declaration),
        }
    }
    kept
}
