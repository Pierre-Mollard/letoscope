//! Who calls a function, and what it calls.

use std::ops::Range;
use std::sync::Arc;

use c_linker::{FileId, Kind, LinkKind, Reference, Targets, Used, View};
use c_parser::UseKind;

use crate::at::At;
use crate::definition::{self, Sure, shown_condition};
use crate::elsewhere;
use crate::outline::SymbolKind;
use crate::pointers::{self, PointerSearch};
use crate::uses::{Search, Subject, uses};
use crate::{Around, Code};

/// When a call through a pointer can reach more functions than this, it is only counted.
const MOST_REACHED: usize = 20;

/// What can be called.
const CALLED: [Kind; 2] = [Kind::Function, Kind::Macro];

/// With what functions only use.
const ALL: [Kind; 4] = [Kind::Function, Kind::Macro, Kind::Variable, Kind::EnumValue];

/// A function, or a macro. Outside any of them, what contains the call: a variable, or the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Callable {
    pub name: String,
    /// `None` for a file.
    pub kind: Option<SymbolKind>,
    /// From the folder of the project. It starts with `/` in a header of the system.
    pub path: String,
    /// The offsets of the name, then of the whole definition, in bytes.
    pub word: Range<usize>,
    pub range: Range<usize>,
    /// When it is compiled, if it isn't always.
    pub when: Option<String>,
}

/// The calls between two functions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// The one that calls, or the one that is called.
    pub other: Callable,
    /// The names of the function that is called, in the file of the one that calls. In order.
    pub places: Vec<Range<usize>>,
    pub sure: Sure,
    /// The name that is called, when it is another one: `s_malloc` for `zmalloc`, after `#define s_malloc zmalloc`. For a call
    /// through a pointer, the field: `file_operations.read`.
    pub through: Option<Arc<str>>,
    /// The call goes through a pointer that can have this function. Never sure.
    pub is_possible: bool,
}

/// The search of the calls to a function, in all the project. It is cut into files, as [`Search`].
pub struct CallerSearch<'p> {
    search: Search<'p>,
    /// It is a variable or a value of an `enum`: each use counts, and not only the calls.
    is_data: bool,
}

/// How a function is given or stored somewhere.
pub type Address = (FileId, Reference);

/// Who calls a function in one file.
#[derive(Clone, Debug, Default)]
pub struct FileCalls {
    pub calls: Vec<Call>,
    /// Where the function is stored or given: it can then be called through a pointer.
    pub addresses: Vec<Address>,
}

/// What a function calls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Calls {
    pub list: Vec<Call>,
    /// How many calls go through a pointer: what they reach isn't known.
    pub through_pointers: usize,
    /// The functions that are not in the project, nor declared anywhere.
    pub unknown: Vec<String>,
}

/// The functions and the macros that the name at a place can be, the best one first, or the variables and the values of an
/// `enum`: the functions that use them make a tree too. Nothing when it is something else.
pub fn callables(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Vec<Callable>> {
    let found = definition::definition(code, path, text, offset)?;
    // From the definition itself, the answer is where it is announced.
    if let Some(own) = own_definition(code, path, offset) {
        return Some(vec![own]);
    }
    let places = found.places.iter();
    let found =
        places.filter_map(|place| callable_at(code, &ALL, &place.path, place.word.start, |_| true));
    let found: Vec<_> = found.collect();
    (!found.is_empty()).then_some(found)
}

fn own_definition(code: &Code, path: &str, offset: usize) -> Option<Callable> {
    let is_there = |start: usize| callable_at(code, &ALL, path, start, |is_defined| is_defined);
    let around = code.around(path)?;
    let view = View::new(around.code.project, around.file);
    let at = At::find(around.code.project, &view, offset)?;
    is_there(at.word(around.code.project).start)
}

/// The function or the macro whose name is at this offset.
fn callable_at(
    code: &Code,
    kinds: &[Kind],
    path: &str,
    start: usize,
    is_right: impl Fn(bool) -> bool,
) -> Option<Callable> {
    let Around { code, file, .. } = code.around(path)?;
    let project = code.project;
    let mut places = project.places(file);
    let place = places.find(|&place| {
        let declared = project.declared(place);
        let is_callable = kinds.contains(&declared.kind);
        is_callable && declared.word().start == start && is_right(declared.is_defined())
    })?;
    Some(callable(&code, place))
}

pub(crate) fn callable(code: &Code, place: c_linker::Place) -> Callable {
    let project = code.project;
    let declared = project.declared(place);
    let (word, range) = (declared.word(), declared.range());
    Callable {
        name: project.name(declared.name()).to_owned(),
        kind: Some(declared.kind.into()),
        path: project.file(place.file).path().to_owned(),
        range: range.start.min(word.start)..range.end.max(word.end),
        when: shown_condition(&project.condition(place)),
        word,
    }
}

/// What contains a call: a function, or the file.
pub(crate) fn callable_around(
    code: &Code,
    file: FileId,
    inside: Option<c_linker::Place>,
    word: &Range<usize>,
) -> Callable {
    let path = code.project.file(file).path();
    let of_file = || Callable {
        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        kind: None,
        path: path.to_owned(),
        range: word.clone(),
        word: word.clone(),
        when: None,
    };
    inside.map_or_else(of_file, |place| callable(code, place))
}

/// Prepares the search of what calls the function whose name is at this offset. `None` when it isn't a function nor a macro.
pub fn callers<'p>(
    code: &Code<'p>,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<CallerSearch<'p>> {
    let found = callables(code, path, text, offset)?;
    let is_called = found
        .iter()
        .any(|one| matches!(one.kind, Some(SymbolKind::Function | SymbolKind::Macro)));
    if !is_called {
        return None;
    }
    let mut search = uses(code, path, text, offset)?;
    let project = code.project;
    let Subject::Name { targets, .. } = &mut search.subject else {
        return None;
    };
    // A function can be another name for this one.
    let aliases = project
        .find_name(&search.name)
        .map(|name| project.aliases(name));
    let aliases = aliases.filter(|aliases| !aliases.is_empty());
    if let Some(aliases) = aliases {
        let others = Targets::new(project, aliases);
        search.files.extend(others.files(project));
        search.files.sort();
        search.files.dedup();
        targets.push(others);
    }
    Some(CallerSearch {
        search,
        is_data: false,
    })
}

/// The same for a variable or a value of an `enum`: the functions that use it. `None` for anything else.
pub fn users<'p>(
    code: &Code<'p>,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<CallerSearch<'p>> {
    let found = callables(code, path, text, offset)?;
    let is_data =
        |one: &Callable| matches!(one.kind, Some(SymbolKind::Variable | SymbolKind::EnumValue));
    let search = found
        .iter()
        .any(is_data)
        .then(|| uses(code, path, text, offset))??;
    let is_right = matches!(search.subject, Subject::Name { .. });
    is_right.then_some(CallerSearch {
        search,
        is_data: true,
    })
}

impl<'p> CallerSearch<'p> {
    /// The calls through the pointers that can have this function, from all its addresses.
    pub fn through_pointers(&self, addresses: &[Address]) -> PointerSearch<'p> {
        let spread = c_linker::pointers::spread_of(&self.search.known, addresses);
        PointerSearch::new(&self.search.known.code, spread)
    }

    pub fn name(&self) -> &str {
        &self.search.name
    }

    /// The number of files where a call can be: [`Self::in_file`] has to look at each one.
    pub fn count(&self) -> usize {
        self.search.count()
    }

    /// The calls of one of these files, in order.
    pub fn in_file(&self, number: usize) -> FileCalls {
        let code = self.search.known.code;
        let Some(&file) = self.search.files.get(number) else {
            let (path, uses) = &self.search.elsewhere[number - self.search.files.len()];
            let calls = elsewhere::calls_in(code.project, path, uses);
            return FileCalls {
                calls,
                addresses: Vec::new(),
            };
        };
        let Subject::Name {
            targets, others, ..
        } = &self.search.subject
        else {
            return FileCalls::default();
        };
        let view = View::new(code.project, file);
        let own = targets.iter().map(|targets| (None, targets));
        let others = others.iter().map(|(name, targets)| (Some(name), targets));
        let uses = own.chain(others).flat_map(|(through, targets)| {
            let uses = view.uses_of(targets).into_iter();
            uses.map(move |one| (one, through))
        });
        let mut uses: Vec<(Reference, Option<&Arc<str>>)> = uses.collect();
        uses.sort_by_key(|(one, _)| (one.used.start(), one.kind));
        uses.dedup_by_key(|(one, _)| one.used.start());
        let is_address = |(one, through): &&(Reference, Option<&Arc<str>>)| {
            let kind = one.to.map(|place| code.project.declared(place).kind);
            let is_function = kind.is_none_or(|kind| kind == Kind::Function) || through.is_some();
            // `#define s_malloc zmalloc` only gives it another name.
            !self.is_data
                && one.used.kind == UseKind::Value
                && is_function
                && !one.used.is_whole_value()
        };
        let mut found = FileCalls {
            addresses: uses
                .iter()
                .filter(is_address)
                .map(|(one, _)| (file, one.clone()))
                .collect(),
            calls: Vec::new(),
        };
        let mut known = Vec::new();
        for (one, through) in uses.iter().filter(|(one, _)| self.is_data || one.is_call()) {
            let sure = one.kind;
            let key = (one.inside, *through);
            if let Some(at) = known.iter().position(|other| *other == key) {
                let call: &mut Call = &mut found.calls[at];
                call.places.push(one.used.word());
                // One call that is sure is enough.
                call.sure = call.sure.min(sure);
                continue;
            }
            known.push(key);
            let word = one.used.word();
            found.calls.push(Call {
                other: callable_around(&code, file, one.inside, &word),
                places: vec![word],
                sure,
                through: through.cloned(),
                is_possible: false,
            });
        }
        found
    }
}

/// What the function whose definition is at this offset calls. `None` when there is no function nor macro there.
pub fn calls(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Calls> {
    let around = code.around(path)?;
    let project = around.code.project;
    let view = View::new(project, around.file);
    let at = At::find(project, &view, offset)?;
    let has_code = |place: &&c_linker::Place| {
        let declared = project.declared(**place);
        declared.is_defined() && matches!(declared.kind, Kind::Function | Kind::Macro)
    };
    let own = project.declared(*at.declared.iter().find(has_code)?);
    let is_macro = own.kind == Kind::Macro;
    let mut found = Calls::default();
    // The names that are called, with the places in the list of what they can be.
    let mut known: Vec<(c_linker::NameId, Vec<usize>)> = Vec::new();
    for used in view.file().uses() {
        // A `#define` in a function is not a part of it.
        if !own.range().contains(&used.start()) || used.is_in_macro() != is_macro {
            continue;
        }
        match used.kind {
            UseKind::Call if !used.is_local() => {}
            UseKind::FieldCall | UseKind::Call | UseKind::PointerCall => {
                through_pointer(code, (path, text), used, &mut found);
                continue;
            }
            _ => continue,
        }
        let name = used.name();
        if let Some((_, same)) = known.iter().find(|(known, _)| *known == name) {
            for &number in same {
                found.list[number].places.push(used.word());
            }
            continue;
        }
        let others = definition::definition(code, path, text, used.start());
        let mut numbers = Vec::new();
        for place in others.iter().flat_map(|others| &others.places) {
            let Some(mut other) =
                callable_at(code, &CALLED, &place.path, place.word.start, |_| true)
            else {
                continue;
            };
            other.when = place.when.clone();
            numbers.push(found.list.len());
            found.list.push(Call {
                other,
                places: vec![used.word()],
                sure: others.as_ref().map_or(Sure::CantTell, |others| others.sure),
                through: None,
                is_possible: false,
            });
        }
        let links = view.links(used);
        let is_variable =
            links.is_some_and(|links| links.kind != LinkKind::Outside && !links.is_not_in_c());
        if numbers.is_empty() && is_variable {
            through_pointer(code, (path, text), used, &mut found);
            continue;
        } else if numbers.is_empty() {
            found.unknown.push(project.name(name).to_owned());
        }
        known.push((name, numbers));
    }
    Some(found)
}

/// Adds the functions that a call through a pointer can reach.
fn through_pointer(code: &Code, (path, text): (&str, &[u8]), used: &Used, found: &mut Calls) {
    let word = used.word();
    let Some((through, functions)) = pointers::reached(code, path, text, word.start, MOST_REACHED)
    else {
        found.through_pointers += 1;
        return;
    };
    for other in functions {
        let is_same = |one: &&mut Call| one.is_possible && one.other == other;
        match found.list.iter_mut().find(is_same) {
            Some(same) => same.places.push(word.clone()),
            None => found.list.push(Call {
                other,
                places: vec![word.clone()],
                sure: Sure::CantTell,
                through: Some(through.clone()),
                is_possible: true,
            }),
        }
    }
}
