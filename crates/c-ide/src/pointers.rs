//! The calls through a pointer: the functions that a field can have, and the calls that can reach a function.
//!
//! [`c_linker::pointers`] follows what is stored. A list can always be too long, or miss something: it is never certain.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use c_linker::pointers::{Spread, StoredIn, StoredSearch, VariableCall, taken_from, through};
use c_linker::structures::Owners;
use c_linker::{FileId, Kind, Place, Used, View};
use c_parser::UseKind;

use crate::Code;
use crate::calls::{Call, Callable, callable, callable_around};
use crate::definition::{self, Definitions, Sure, shown_condition};
use crate::known::Known;
use crate::uses::{Search, Subject, uses};

/// The functions that the field at a place can have, or the variable that is called there. `None` when it is something else.
pub fn stored<'p>(
    code: &Code<'p>,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<StoredSearch<'p>> {
    if let Some((file, word)) = called_variable(code, path, offset) {
        return StoredSearch::of_variable(&code.typed(), file, word);
    }
    let search = uses(code, path, text, offset)?;
    let Subject::Field(places, _) = search.subject else {
        return None;
    };
    let known = code.typed();
    let field = StoredIn {
        name: search.name,
        places,
    };
    // Nothing has to be searched for a number.
    if !field.can_be_function(&known) {
        return None;
    }
    StoredSearch::new(&known, field.name, field.places)
}

/// The variable or the parameter that is called at a place: `handler(1)`.
fn called_variable(code: &Code, path: &str, offset: usize) -> Option<(FileId, Range<usize>)> {
    let project = code.project;
    let file = project.find_file(path)?;
    let view = View::new(project, file);
    let mut uses = view.file().uses().iter();
    let used = uses.find(|used| {
        let word = used.word();
        is_variable_call(used) && (word.contains(&offset) || word.end == offset)
    })?;
    let is_it = used.is_local() || {
        let links = view.links(used)?;
        let mut places = links.list.iter().map(|link| project.declared(link.place));
        !links.list.is_empty() && places.all(|one| one.kind == Kind::Variable)
    };
    is_it.then(|| (file, used.word()))
}

fn is_variable_call(used: &Used) -> bool {
    matches!(used.kind, UseKind::Call | UseKind::PointerCall)
}

/// The functions that a field with this name can have, in any structure: for when nothing more is known.
pub fn with_same_name(code: &Code, path: &str, offset: usize) -> Vec<Place> {
    let project = code.project;
    let Some(file) = project.find_file(path) else {
        return Vec::new();
    };
    let view = View::new(project, file);
    let mut uses = view.file().uses().iter();
    let used = uses.find(|used| used.kind == UseKind::FieldCall && used.word().contains(&offset));
    let links = used.and_then(|used| view.links(used));
    let links = links.iter().flat_map(|links| &links.list);
    links.map(|link| link.place).collect()
}

/// When more files use a field with this name, only its calls are looked for, and not where it is copied.
const MOST_FILES: usize = 3000;

/// The search of the calls that can reach a function through a pointer, in all the project: through the fields where it is stored,
/// and through the variables and the parameters that get it.
pub struct PointerSearch<'p> {
    code: Code<'p>,
    /// Each field, and the files that use a field with its name.
    fields: Vec<(StoredIn, Search<'p>)>,
    files: Vec<(usize, usize)>,
    /// The calls through a variable that are already known, by file.
    calls: Vec<Vec<VariableCall>>,
    /// All the fields that were searched.
    seen: HashSet<StoredIn>,
}

/// The calls that one part of a [`PointerSearch`] finds.
#[derive(Clone, Debug, Default)]
pub struct PointerCalls {
    pub calls: Vec<Call>,
    /// The fields where the ones of this search are copied: see [`PointerSearch::with_copies`].
    pub copies: Vec<StoredIn>,
}

impl<'p> PointerSearch<'p> {
    pub(crate) fn new(code: &Code<'p>, spread: Spread) -> Self {
        let project = code.project;
        let known = Known::new(*code);
        let seen = spread.fields.iter().cloned().collect();
        let fields = spread.fields.into_iter().map(|one| {
            let name = project.find_name(&one.name);
            let files = name.map_or_else(Vec::new, |name| {
                let called = project.used_in(name).iter().copied();
                let called = called.filter(|file| {
                    let mut uses = project.file(*file).uses().iter();
                    uses.any(|used| used.kind == UseKind::FieldCall && used.name() == name)
                });
                // What is taken from `void *data` can be anything, and a name such as `start` is nearly always a number.
                let others = match one.can_be_function(&known) {
                    true => project.files_with_field(name),
                    false => Vec::new(),
                };
                let is_common = others.len() > MOST_FILES;
                called
                    .chain(if is_common { Vec::new() } else { others })
                    .collect()
            });
            let mut files: Vec<FileId> = files;
            files.sort();
            files.dedup();
            let owners = Owners::new(&known, &one.name, &one.places);
            let search = Search {
                name: one.name.clone(),
                known: Known::new(*code),
                subject: Subject::Field(one.places.clone(), owners),
                files,
                elsewhere: Vec::new(),
            };
            (one, search)
        });
        let fields: Vec<_> = fields.collect();
        let files = fields.iter().enumerate();
        let files = files
            .flat_map(|(field, (_, search))| (0..search.count()).map(move |file| (field, file)));
        let calls: Vec<_> = spread.calls.into_iter().collect();
        let calls = calls.chunk_by(|one, other| one.file == other.file);
        Self {
            code: *code,
            files: files.collect(),
            calls: calls.map(<[_]>::to_vec).collect(),
            fields,
            seen,
        }
    }

    /// The fields where the function is stored, such as `file_operations.read`, then the variables that call it.
    pub fn names(&self) -> Vec<Arc<str>> {
        let fields = self.fields.iter();
        let fields = fields.map(|(stored, search)| through(&search.known, stored));
        let variables = self.calls.iter().flatten().map(|call| call.through.clone());
        let mut names: Vec<Arc<str>> = fields.chain(variables).collect();
        let mut seen = HashSet::new();
        names.retain(|name| seen.insert(name.clone()));
        names
    }

    pub fn count(&self) -> usize {
        self.files.len() + self.calls.len()
    }

    /// The search of what the fields that are copied from the ones of this search reach. `None` when there is nothing new.
    pub fn with_copies(&mut self, copies: Vec<StoredIn>) -> Option<Self> {
        /// Fields that are copied everywhere say nothing.
        const MOST: usize = 20;
        let mut fields: Vec<StoredIn> = copies;
        fields.retain(|field| self.seen.len() < MOST && self.seen.insert(field.clone()));
        if fields.is_empty() {
            return None;
        }
        let spread = Spread {
            fields: fields.into_iter().collect(),
            ..Spread::default()
        };
        let mut next = Self::new(&self.code, spread);
        next.seen.extend(self.seen.iter().cloned());
        Some(next)
    }

    /// The functions of one file that can call it, with the field or the variable of each one.
    pub fn in_file(&self, number: usize) -> PointerCalls {
        let mut found = PointerCalls::default();
        let Some(&(field, number)) = self.files.get(number) else {
            self.add(&self.calls[number - self.files.len()], &mut found.calls);
            return found;
        };
        let (stored, search) = &self.fields[field];
        let (project, file) = (self.code.project, search.files[number]);
        let uses = project.file(file).uses();
        let name = project.find_name(&stored.name);
        let is_call = |used: &Used| used.kind == UseKind::FieldCall && Some(used.name()) == name;
        if uses.iter().any(is_call) {
            let through = through(&search.known, stored);
            let list = search.in_file(number).1.list.into_iter();
            let calls = list.filter(|one| {
                let used = uses.binary_search_by_key(&one.word.start, Used::start);
                used.is_ok_and(|at| uses[at].kind == UseKind::FieldCall)
            });
            let calls = calls.map(|one| VariableCall {
                file,
                start: one.word.start,
                through: through.clone(),
            });
            self.add(&calls.collect::<Vec<_>>(), &mut found.calls);
        }
        let taken = taken_from(&search.known, file, stored);
        self.add(
            &taken.calls.into_iter().collect::<Vec<_>>(),
            &mut found.calls,
        );
        found.copies.extend(taken.fields);
        found
    }

    /// The function around each call.
    fn add(&self, calls: &[VariableCall], found: &mut Vec<Call>) {
        let project = self.code.project;
        for same in calls.chunk_by(|one, other| one.file == other.file) {
            let file = same[0].file;
            let (view, uses) = (View::new(project, file), project.file(file).uses());
            for one in same {
                let Ok(at) = uses.binary_search_by_key(&one.start, Used::start) else {
                    continue;
                };
                let word = uses[at].word();
                let other = callable_around(&self.code, file, view.around_use(&uses[at]), &word);
                let is_same = |known: &&mut Call| {
                    known.other == other && known.through.as_ref() == Some(&one.through)
                };
                match found.iter_mut().find(is_same) {
                    Some(known) => known.places.push(word),
                    None => found.push(Call {
                        other,
                        places: vec![word],
                        sure: Sure::CantTell,
                        through: Some(one.through.clone()),
                        is_possible: true,
                    }),
                }
            }
        }
    }
}

/// The functions that a field can have, as definitions.
pub fn as_definitions(
    code: &Code,
    name: &str,
    found: impl IntoIterator<Item = Place>,
) -> Definitions {
    let project = code.project;
    let found: HashSet<Place> = found.into_iter().collect();
    let places = found.into_iter().map(|place| definition::Place {
        path: project.file(place.file).path().to_owned(),
        word: project.declared(place).word(),
        when: shown_condition(&project.condition(place)),
    });
    let mut places: Vec<_> = places.collect();
    places.sort_by(|one, other| (&one.path, one.word.start).cmp(&(&other.path, other.word.start)));
    code.keep_build(Definitions {
        name: name.to_owned(),
        sure: Sure::CantTell,
        places,
        is_left_out: false,
    })
}

/// The functions that the call through a field or a variable can reach, when there are not too many.
pub(crate) fn reached(
    code: &Code,
    path: &str,
    text: &[u8],
    offset: usize,
    most: usize,
) -> Option<(Arc<str>, Vec<Callable>)> {
    let search = stored(code, path, text, offset)?;
    // This is asked for each call of a function.
    const MOST_LOOKED: usize = 400;
    if search.count() > MOST_LOOKED {
        return None;
    }
    let found = (0..search.count()).flat_map(|number| search.in_file(number).list);
    let functions: HashSet<Place> = found.map(|one| one.function).collect();
    if functions.is_empty() || functions.len() > most {
        return None;
    }
    let mut functions: Vec<_> = functions.into_iter().collect();
    functions.sort();
    let functions = functions.into_iter().map(|place| callable(code, place));
    Some((search.through(), functions.collect()))
}
