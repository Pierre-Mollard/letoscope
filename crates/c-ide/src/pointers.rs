//! The calls through a pointer: the functions that a field can have, and the calls that can reach a function.
//!
//! [`c_linker::pointers`] follows what is stored. A list can always be too long, or miss something: it is never certain.

use std::collections::HashSet;
use std::sync::Arc;

use c_linker::pointers::{StoredIn, StoredSearch, can_know, through};
use c_linker::{FileId, Place, Used, View};
use c_parser::UseKind;

use crate::Code;
use crate::calls::{Call, Callable, callable, callable_around};
use crate::definition::{self, Definitions, Sure, shown_condition};
use crate::known::Known;
use crate::uses::{Search, Subject, uses};

/// The functions that the field at a place can have. `None` when it isn't a field.
pub fn stored<'p>(
    code: &Code<'p>,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<StoredSearch<'p>> {
    let search = uses(code, path, text, offset)?;
    let Subject::Field(places) = search.subject else {
        return None;
    };
    StoredSearch::new(&code.typed(), search.name, places)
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

/// The search of the calls through the fields where a function is stored, in all the project.
pub struct PointerSearch<'p> {
    /// Each field, and the files that call through a field with its name.
    fields: Vec<(StoredIn, Search<'p>)>,
    files: Vec<(usize, usize)>,
}

impl<'p> PointerSearch<'p> {
    pub(crate) fn new(code: &Code<'p>, stored: Vec<StoredIn>) -> Self {
        let project = code.project;
        let known = Known::new(*code);
        let fields = stored.into_iter().map(|one| {
            let name = project.find_name(&one.name);
            let calls = |file: &FileId| {
                let mut uses = project.file(*file).uses().iter();
                uses.any(|used| used.kind == UseKind::FieldCall && Some(used.name()) == name)
            };
            let files = name.map_or(&[][..], |name| project.used_in(name));
            let search = Search {
                name: one.name.clone(),
                known: Known::new(*code),
                subject: Subject::Field(one.places.clone()),
                files: files
                    .iter()
                    .copied()
                    .filter(|file| calls(file) && can_know(&known, *file, &one.places))
                    .collect(),
                elsewhere: Vec::new(),
            };
            (one, search)
        });
        let fields: Vec<_> = fields.collect();
        let files = fields.iter().enumerate();
        let files = files
            .flat_map(|(field, (_, search))| (0..search.count()).map(move |file| (field, file)));
        Self {
            files: files.collect(),
            fields,
        }
    }

    /// The fields where the function is stored, such as `file_operations.read`.
    pub fn fields(&self) -> impl Iterator<Item = Arc<str>> {
        let fields = self.fields.iter();
        fields.map(|(stored, search)| through(&search.known, stored))
    }

    pub fn count(&self) -> usize {
        self.files.len()
    }

    /// The functions of one file that can call it, with the field of each one.
    pub fn in_file(&self, number: usize) -> Vec<Call> {
        let (field, number) = self.files[number];
        let (stored, search) = &self.fields[field];
        let (code, file) = (search.known.code, search.files[number]);
        let through = through(&search.known, stored);
        let uses = code.project.file(file).uses();
        let view = View::new(code.project, file);
        let mut found: Vec<Call> = Vec::new();
        for one in search.in_file(number).1.list {
            let used = uses.binary_search_by_key(&one.word.start, Used::start);
            let Some(used) = used.ok().map(|at| &uses[at]) else {
                continue;
            };
            if used.kind != UseKind::FieldCall {
                continue;
            }
            let other = callable_around(&code, file, view.around_use(used), &one.word);
            match found.iter_mut().find(|known| known.other == other) {
                Some(known) => known.places.push(one.word),
                None => found.push(Call {
                    other,
                    places: vec![one.word],
                    sure: Sure::CantTell,
                    through: Some(through.clone()),
                    is_possible: true,
                }),
            }
        }
        found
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

/// The functions that the call through a field can reach, when there are not too many.
pub(crate) fn reached(
    code: &Code,
    path: &str,
    text: &[u8],
    offset: usize,
    most: usize,
) -> Option<(Arc<str>, Vec<Callable>)> {
    let search = stored(code, path, text, offset)?;
    // This is asked for each call of a function.
    const MOST_FILES: usize = 200;
    if search.count() > MOST_FILES {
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
