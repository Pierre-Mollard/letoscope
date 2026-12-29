//! The calls through a pointer: the functions that a field can have.
//!
//! The key is the field of one structure, not its name alone: `read` of `struct file_operations`. What is stored there is
//! found in three ways:
//!
//! - `.read = f` and `a->read = f`: the linker knows these places, and the types say which structure it is;
//! - `{ 1, f }`: the type of the list says which field has this number;
//! - `a->read = handler`, where `handler` is a parameter: what is given to this function is stored there.
//!
//! A function can also be called through a variable or a parameter, that got it directly or from a field: see [`variables`].
//!
//! A list can always be too long, or miss something: it is never certain.

mod links;
mod variables;

use std::cell::OnceCell;
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::sync::Arc;

use c_parser::{Block, OpenCall, PlacedIn, Source, Token, TokenKind, Types, UseKind};

use crate::arguments::{argument, is_type_of_number, parameter_name, parameter_number, parameters};
use crate::structures::{Owners, users_of};
use crate::types::{FieldPlace, FileTypes, Follower, Spot, Typed};
use crate::words::{all_words, open_before, word_around, word_at, words};
use crate::{FileId, Kind, LinkKind, NameId, Place, Project, Reference, Targets, Used, View};
pub use links::{CalledNames, CalledPointer, FilePointers, PointerLinks};
use variables::{target_of, values_after};

/// How many variables and parameters are followed for one place.
const MOST_VARIABLES: usize = 100;

/// Something that can have a function, besides the fields.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Variable {
    /// A parameter of a function, from its number.
    Parameter(Place, usize),
    /// A variable of a function.
    Local(Place, Box<str>),
    /// A variable outside of the functions.
    Global(Place),
}

/// A function that everybody calls says nothing. The same for a variable.
const MOST_FILES: usize = 300;

/// How many times a file is read again, with the macros of a file that includes it.
const MOST_INCLUDES: usize = 10;

/// How many macros can be inside each other.
const MOST_MACROS: usize = 1000;

/// How many fields can be copied into each other.
const MOST_COPIES: usize = 20;

/// The search of the functions that a field can have, in all the project. It is cut into files, as [`Search`].
pub struct StoredSearch<'p> {
    known: Typed<'p>,
    name: String,
    /// It is a variable: the only place to follow is the one where it is called.
    variable: Option<(FileId, Value)>,
    /// Several of them can be searched at the same time.
    fields: Vec<Wanted>,
    files: Vec<FileId>,
    /// All the fields that were searched.
    seen: Vec<StoredIn>,
}

/// A field that is searched.
struct Wanted {
    field: StoredIn,
    owners: Owners,
    /// The files that can have a list of values without the names of the fields.
    with_lists: HashSet<FileId>,
    /// The files that use a macro that has the name of the field.
    with_macros: HashSet<FileId>,
    /// The names of the structures, and of the macros that have them.
    names: HashSet<Box<[u8]>>,
    /// The macros that have the name of the field.
    macros: HashSet<Box<[u8]>>,
}

impl Wanted {
    /// The macros of a file that have the name of the field: those of the headers are already there.
    fn macros_of(&self, project: &Project, file: FileId, text: &[u8]) -> HashSet<Box<[u8]>> {
        let own = project.places(file).map(|place| project.declared(place));
        let own = own.filter(|one| one.kind == Kind::Macro);
        let own: Vec<_> = own
            .filter_map(|one| Some((project.name(one.name()).as_bytes(), text.get(one.range())?)))
            .collect();
        let mut found: HashSet<Box<[u8]>> = HashSet::new();
        // A macro can use another one.
        loop {
            let count = found.len();
            for (name, content) in &own {
                let is_ours = |word: &[u8]| self.stores(word) || self.names.contains(word);
                let has_name = |word: &[u8]| found.contains(word) || is_ours(word);
                if !found.contains(*name) && all_words(content).any(has_name) {
                    found.insert((*name).into());
                }
            }
            if found.len() == count {
                return found;
            }
        }
    }

    fn stores(&self, word: &[u8]) -> bool {
        self.macros.contains(word) || *word == *self.field.name.as_bytes()
    }

    /// Whether a part of a file can store something in the field. `macros` has the ones of the file.
    fn can_be_in(&self, text: &[u8], block: &Block, macros: &HashSet<Box<[u8]>>) -> bool {
        // `struct a b[] = {`: the type is before the list.
        let start = match block.is_list {
            true => {
                let mut before = text[..block.range.start].iter();
                let last = before.rposition(|byte| matches!(byte, b';' | b'}'));
                last.unwrap_or(0)
            }
            false => block.range.start,
        };
        let text = &text[start..block.range.end];
        // `struct a b = { 1, f };` or `(struct a){ 1, f }`, in a function.
        let is_list = |(at, byte): (usize, &u8)| {
            let before = text[..at].trim_ascii_end();
            let is_typed = || {
                let open = open_before(before);
                let mut words = open.into_iter().flat_map(|open| all_words(&before[open..]));
                words.any(|word| self.names.contains(word))
            };
            *byte == b'{'
                && match before.last() {
                    Some(b'=') => true,
                    Some(b')') => is_typed(),
                    _ => false,
                }
        };
        let has_list = block.is_list || text.iter().enumerate().any(is_list);
        let is_it = |word: &[u8]| {
            self.stores(word) || macros.contains(word) || has_list && self.names.contains(word)
        };
        all_words(text).any(is_it)
    }
}

/// What some code stores in a field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredFunctions {
    pub list: Vec<StoredFunction>,
    /// The fields that are copied there: `a->run = b->run`.
    pub copies: Vec<StoredIn>,
}

/// A function that can be called through a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredFunction {
    pub function: Place,
    /// Where it is stored.
    pub file: FileId,
    pub word: Range<usize>,
}

/// A field where a function is stored.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StoredIn {
    pub name: String,
    /// Where it is declared: once for each `#if` side.
    pub places: Vec<FieldPlace>,
}

impl StoredIn {
    /// The field that is declared at these places. `None` when nothing says where.
    fn at(known: &Typed, mut places: Vec<FieldPlace>) -> Option<Self> {
        places.sort();
        places.dedup();
        let name = known.word_at(places.first()?)?;
        Some(Self { name, places })
    }

    /// Whether its type can be the one of a function. `void *data` can have one too, but what is taken from there can be anything:
    /// following it only leads to wrong answers.
    pub fn can_be_function(&self, known: &Typed) -> bool {
        self.places.iter().any(|place| {
            let types = known.file(place.file);
            let mut fields = types
                .iter()
                .flat_map(|types| &types.types.structures)
                .flat_map(|one| &one.fields);
            // Not found: it is inside a function.
            fields
                .find(|field| field.at == place.at)
                .is_none_or(|field| {
                    Follower::new(known, None).can_be_function(place.file, &field.kind)
                })
        })
    }
}

impl<'p> StoredSearch<'p> {
    pub fn new(known: &Typed<'p>, name: String, fields: Vec<FieldPlace>) -> Option<Self> {
        let project = known.project;
        let known = known.again();
        let mut files = match project.find_name(&name) {
            Some(name) => project.files_with_field(name),
            None => Vec::new(),
        };
        let owners = Owners::new(&known, &name, &fields)?;
        // The lists of values without names: only where a variable has the type.
        // `#define ENTRY(f) struct a a_##f = { 1, f }`
        let names = with_macros(project, owners.names.clone());
        let mut with_lists: HashSet<FileId> = files_with(project, &names).into_iter().collect();
        // The structure can have no name: `static struct { ... } commands[] = { ... };`
        let own = fields.iter().filter(|place| !place.file.is_system);
        with_lists.extend(own.map(|place| place.file.file));
        // `DEVICE_ATTR(name, 0444, show, store)`: only the macro has the names of the fields.
        let structures = owners.names.iter().map(|&one| project.name(one));
        let structures: Vec<&str> = structures.collect();
        let macros = project.macros().storing(&name, &structures).into_iter();
        let macros = macros.filter_map(|one| project.find_name(one)).collect();
        let macros = with_macros(project, macros);
        let with_macros = macros.iter().flat_map(|&one| project.used_in(one));
        let with_macros: HashSet<FileId> = with_macros.copied().collect();
        let bytes = |one: NameId| -> Box<[u8]> { project.name(one).as_bytes().into() };
        let names = names.into_iter().map(bytes).collect();
        let macros = macros.into_iter().map(bytes).collect();
        // The same name can be another macro there.
        let can_see = |file: &&FileId| owners.can_be_seen_from(project, **file);
        files.extend(with_lists.iter().chain(&with_macros).filter(can_see));
        files.sort();
        files.dedup();
        let field = StoredIn {
            name: name.clone(),
            places: fields,
        };
        Some(Self {
            known,
            name,
            variable: None,
            files,
            seen: vec![field.clone()],
            fields: vec![Wanted {
                field,
                owners,
                with_lists,
                with_macros,
                names,
                macros,
            }],
        })
    }

    /// The functions that a variable or a parameter can have, where it is used. `None` when it is something else.
    pub fn of_variable(known: &Typed<'p>, file: FileId, word: Range<usize>) -> Option<Self> {
        let text = known.text(Spot::own(file))?;
        let name = String::from_utf8_lossy(text.get(word.clone())?).into_owned();
        let value = Value {
            word,
            full: None,
            is_field: false,
        };
        Some(Self {
            known: known.again(),
            name,
            variable: Some((file, value)),
            fields: Vec::new(),
            files: vec![file],
            seen: Vec::new(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The field, such as `file_operations.read`, or the name of the variable.
    pub fn through(&self) -> Arc<str> {
        match self.seen.first() {
            Some(first) if self.variable.is_none() => through(&self.known, first),
            _ => self.name.as_str().into(),
        }
    }

    /// The same for all the places that are the same field.
    pub fn key(&self) -> String {
        format!("{} {:?} {:?}", self.name, self.seen.first(), self.variable)
    }

    pub fn count(&self) -> usize {
        self.files.len()
    }

    /// What one of these files stores there.
    pub fn in_file(&self, number: usize) -> StoredFunctions {
        let file = self.files[number];
        let mut found = StoredFunctions::default();
        match &self.variable {
            Some((file, value)) => {
                follow(&self.known, vec![(*file, value.clone())], &mut found);
            }
            None => {
                let values = self.stored_at(file).into_iter();
                let values = values.map(|value| (file, value)).collect();
                follow(&self.known, values, &mut found);
            }
        }
        found.list.sort_by_key(|one| (one.function, one.word.start));
        found.list.dedup_by_key(|one| one.function);
        found
    }

    /// The search of what the fields that are copied into this one have. `None` when there is nothing new.
    pub fn with_copies(&mut self, copies: Vec<StoredIn>) -> Option<Self> {
        let mut next: Option<Self> = None;
        for one in copies {
            if self.seen.contains(&one) || self.seen.len() > MOST_COPIES {
                continue;
            }
            self.seen.push(one.clone());
            let Some(search) = Self::new(&self.known, one.name, one.places) else {
                continue;
            };
            match &mut next {
                Some(known) => {
                    known.fields.extend(search.fields);
                    known.files.extend(search.files);
                }
                None => next = Some(search),
            }
        }
        let mut next = next?;
        next.files.sort();
        next.files.dedup();
        next.seen.clone_from(&self.seen);
        Some(next)
    }

    /// The values that a file stores in the field.
    fn stored_at(&self, id: FileId) -> Vec<Value> {
        let all = self.fields.iter();
        all.flat_map(|field| self.stored_with(id, field)).collect()
    }

    fn stored_with(&self, id: FileId, wanted: &Wanted) -> Vec<Value> {
        let (name, fields) = (&*wanted.field.name, &wanted.field.places);
        let file = Spot::own(id);
        let Some(text) = self.known.text(file) else {
            return Vec::new();
        };
        let (project, owners) = (self.known.project, &wanted.owners);
        let is_in_macro =
            || wanted.with_macros.contains(&id) && owners.can_be_in(project, id, &text);
        let is_written =
            || is_assigned(&text, name.as_bytes()) && owners.can_be_used_in(project, id, &text);
        if !wanted.with_lists.contains(&id) && !is_in_macro() && !is_written() {
            return Vec::new();
        }
        let macros = wanted.macros_of(project, id, &text);
        let is_needed = |block: &Block| wanted.can_be_in(&text, block, &macros);
        let types = FileTypes::read_some(project, id, &text, is_needed);
        let types = Arc::new(with_includers(&self.known, id, &text, types));
        let follower = Follower::new(&self.known, Some((file, types.clone())));
        let is_it = |found: &[(FieldPlace, LinkKind)]| {
            found.iter().any(|(place, _)| fields.contains(place))
        };
        let mut found = Vec::new();
        let uses = types.types.fields.iter().filter(|used| {
            let word = used.name.start()..used.name.end();
            text.get(word) == Some(name.as_bytes())
        });
        for used in uses {
            let values = values_after(&text, used.name.end());
            if !values.is_empty() && is_it(&follower.fields(file, name, &used.of)) {
                found.extend(values);
            }
        }
        for placed in &types.types.placed {
            let can_be = match &placed.field {
                PlacedIn::Number(number) => wanted.owners.numbers.contains(number),
                PlacedIn::Field(field) => *field.name == *name,
            };
            if can_be && is_it(&follower.field_of(file, placed)) {
                found.push(Value {
                    word: placed.name.start()..placed.name.end(),
                    full: placed.full.clone(),
                    is_field: false,
                });
            }
        }
        found
    }
}

/// Adds to the types of a file what the macros of the files that include it put in the structures.
fn with_includers(known: &Typed, id: FileId, text: &[u8], mut types: FileTypes) -> FileTypes {
    let project = known.project;
    let includes = project.included_by(id);
    let is_source = |file: FileId| project.file(file).path().ends_with(".c");
    if !includes.iter().any(|&(from, _)| is_source(from)) {
        return types;
    }
    // Those of the headers are already known.
    let mut givers = BTreeSet::new();
    let calls = project.file(id).uses().iter();
    for used in calls.filter(|used| used.kind == UseKind::Call && !used.is_in_macro()) {
        let macros = project.declared_as(used.name()).iter();
        let macros = macros.filter(|place| project.declared(**place).kind == Kind::Macro);
        givers.extend(
            macros
                .map(|place| place.file)
                .filter(|&file| is_source(file)),
        );
    }
    let includes = includes.iter().filter(|(from, _)| givers.contains(from));
    let path = project.file(id).path();
    let source = Source::of_file(path, text);
    for &(from, number) in includes.take(MOST_INCLUDES) {
        let content = project.file(from);
        let (Some(code), Some(include)) = (
            known.text(Spot::own(from)),
            content.includes().get(number as usize),
        ) else {
            continue;
        };
        let before = Source::new(code.get(..include.start).unwrap_or_default());
        let macros = project.macros();
        let placed = Types::placed_after(&source, &before, content.path(), macros);
        types.types.placed.extend(placed);
    }
    types
}

/// Whether a text has `name =`.
fn is_assigned(text: &[u8], name: &[u8]) -> bool {
    words(text, name).any(|word| {
        let after = text[word.end..].trim_ascii_start();
        after.first() == Some(&b'=') && after.get(1) != Some(&b'=')
    })
}

/// A name that is stored somewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Value {
    word: Range<usize>,
    /// The whole name, when a macro makes it from this word: `a_show` from `a`.
    full: Option<Box<str>>,
    /// `a->run`: what this other field has.
    is_field: bool,
}

impl Value {
    /// The use that the linker knows at this place. A macro can make several names from the same word.
    fn used<'p>(&self, project: &'p Project, file: FileId) -> Option<&'p Used> {
        let uses = project.file(file).uses();
        let first = uses.partition_point(|used| used.start() < self.word.start);
        let all = uses[first..].iter();
        let mut all = all.take_while(|used| used.start() == self.word.start);
        all.find(|used| is_named(project, used, self.full.as_deref()))
    }

    /// The value between two signs, when it is only a name.
    fn of(source: &Source, value: &[&Token], start: usize) -> Option<Self> {
        let is = |token: &Token, all: &[&[u8]]| all.contains(&&*source.text(token));
        // `(handler)`
        let count = value
            .iter()
            .rev()
            .take_while(|token| is(token, &[b")"]))
            .count();
        let (last, before) = value[..value.len() - count].split_last()?;
        if last.kind != TokenKind::Word {
            return None;
        }
        // `get(a)` gives something else.
        let mut pairs = before.windows(2);
        let is_call = |pair: &[&Token]| pair[0].kind == TokenKind::Word && is(pair[1], &[b"("]);
        if count > 0 && pairs.any(is_call) {
            return None;
        }
        let is_field = before.last().is_some_and(|token| is(token, &[b".", b"->"]));
        let is_alone = before
            .last()
            .is_none_or(|token| is(token, &[b"&", b"(", b")"]));
        (is_field || is_alone).then(|| Self {
            word: start + last.start()..start + last.end(),
            full: None,
            is_field,
        })
    }
}

/// Whether a use has this whole name, or the one of the word that is written. A macro can make several names from the same word.
fn is_named(project: &Project, used: &Used, full: Option<&str>) -> bool {
    let name = project.name(used.name());
    match full {
        Some(full) => name == full,
        None => name.len() == used.word().len(),
    }
}

/// The same names, with all the macros that use one of them: see [`users_of`].
fn with_macros(project: &Project, names: Vec<NameId>) -> Vec<NameId> {
    let mut left = names;
    let mut found = BTreeSet::new();
    while let Some(name) = left.pop() {
        if found.insert(name) && found.len() < MOST_MACROS {
            left.extend(users_of(project, name, Kind::Macro));
        }
    }
    found.into_iter().collect()
}

/// The files where a variable can have as its type a structure that has these names.
fn files_with(project: &Project, names: &[NameId]) -> Vec<FileId> {
    let mut found = Vec::new();
    for &name in names {
        let users = project.used_in(name);
        for &user in users {
            let mut places = project.places(user);
            let has_list = places.any(|place| {
                let one = project.declared(place);
                one.kind == Kind::Variable && one.is_defined() && !one.range().is_empty()
            });
            // `struct help help = { handler, data };` in a function: looking at all of them is only possible when they are few.
            if has_list || users.len() <= MOST_FILES {
                found.push(user);
            }
        }
    }
    found
}

/// The functions that some values can be. A variable is all that it gets, and a parameter is what is given to its function.
fn follow(known: &Typed, mut left: Vec<(FileId, Value)>, found: &mut StoredFunctions) {
    let project = known.project;
    let mut seen: HashSet<Variable> = HashSet::new();
    while let Some((file, value)) = left.pop() {
        if value.is_field {
            found.copies.extend(copied(known, file, &value));
            continue;
        }
        let used = value.used(project, file);
        let mut variables = Vec::new();
        if let Some(used) = used.filter(|used| !used.is_local()) {
            let links = View::new(project, file).links(used);
            for link in links.iter().flat_map(|links| &links.list) {
                match project.declared(link.place).kind {
                    Kind::Function => found.list.push(StoredFunction {
                        function: link.place,
                        file,
                        word: value.word.clone(),
                    }),
                    Kind::Variable => variables.push(Variable::Global(link.place)),
                    _ => {}
                }
            }
            if variables.is_empty() {
                continue;
            }
        } else {
            let local = Local::at(known, file, value.word);
            variables.extend(local.map(|local| local.variable()));
        }
        for variable in variables {
            if seen.len() < MOST_VARIABLES && seen.insert(variable.clone()) {
                left.extend(values_of_variable(known, &variable));
            }
        }
    }
}

/// All that a variable gets.
fn values_of_variable(known: &Typed, variable: &Variable) -> Vec<(FileId, Value)> {
    if let Variable::Global(place) = variable {
        return values_of_global(known, *place);
    }
    let Some(local) = Local::of_variable(known, variable) else {
        return Vec::new();
    };
    let file = local.function.file;
    let own = local.values().into_iter().map(|value| (file, value));
    let mut found: Vec<_> = own.collect();
    if let Variable::Parameter(function, number) = variable {
        found.extend(given(known, *function, *number));
    }
    found
}

/// A variable or a parameter of a function.
struct Local {
    function: Place,
    name: String,
    /// The code of its function, after its name.
    inside: Range<usize>,
    text: Arc<[u8]>,
}

impl Local {
    /// `None` outside of the functions.
    fn at(known: &Typed, file: FileId, word: Range<usize>) -> Option<Self> {
        let project = known.project;
        let mut places = project.places(file);
        let function = places.find(|&place| {
            let one = project.declared(place);
            one.kind == Kind::Function && one.range().contains(&word.start)
        })?;
        let text = known.text(Spot::own(file))?;
        let name = String::from_utf8_lossy(text.get(word)?).into_owned();
        Self::of(known, function, name)
    }

    fn of(known: &Typed, function: Place, name: String) -> Option<Self> {
        let text = known.text(Spot::own(function.file))?;
        let declared = known.project.declared(function);
        let inside = declared.word().end..declared.range().end;
        text.get(inside.clone())?;
        Some(Self {
            function,
            name,
            inside,
            text,
        })
    }

    /// `None` for a variable that is outside of the functions.
    fn of_variable(known: &Typed, variable: &Variable) -> Option<Self> {
        match variable {
            Variable::Global(_) => None,
            Variable::Local(function, name) => Self::of(known, *function, name.to_string()),
            Variable::Parameter(function, number) => {
                let text = known.text(Spot::own(function.file))?;
                let declared = known.project.declared(*function);
                let signature = text.get(declared.word().end..declared.range().end)?;
                let name = parameter_name(signature, *number)?;
                Self::of(known, *function, name)
            }
        }
    }

    fn variable(&self) -> Variable {
        match self.parameter() {
            Some(number) => Variable::Parameter(self.function, number),
            None => Variable::Local(self.function, self.name.as_str().into()),
        }
    }

    /// All that it gets in its function.
    fn values(&self) -> Vec<Value> {
        let found = variables::values_of(&self.text, &self.inside, self.name.as_bytes());
        found.into_iter().map(|(_, value)| value).collect()
    }

    /// Its number, when it is a parameter.
    fn parameter(&self) -> Option<usize> {
        parameter_number(&self.text[self.inside.clone()], &self.name)
    }

    /// The uses that call it.
    fn calls<'u>(&self, uses: &'u [Used], project: &Project) -> impl Iterator<Item = &'u Used> {
        let name = project.find_name(&self.name);
        let first = uses.partition_point(|used| used.start() < self.inside.start);
        let end = self.inside.end;
        let inside = uses[first..]
            .iter()
            .take_while(move |used| used.start() < end);
        inside.filter(move |used| {
            used.is_local() && is_called(used) && Some(used.name()) == name && !used.is_in_macro()
        })
    }
}

fn is_called(used: &Used) -> bool {
    matches!(used.kind, UseKind::Call | UseKind::PointerCall)
}

/// The files that see a variable outside of the functions, and what refers to it there.
fn uses_of_global(known: &Typed, variable: Place) -> (Targets, Vec<FileId>) {
    let project = known.project;
    let declared = project.declared(variable);
    let own = View::new(project, variable.file).links_of(declared);
    let places = own.list.iter().map(|link| link.place);
    let targets = Targets::new(
        project,
        [variable].into_iter().chain(places).chain(own.declared),
    );
    let mut files = targets.files(project);
    if declared.is_static() || !project.declared(variable).is_symbol() {
        files.retain(|&file| file == variable.file);
    }
    files.truncate(MOST_FILES);
    (targets, files)
}

/// All that a variable outside of the functions gets, in all the files.
fn values_of_global(known: &Typed, variable: Place) -> Vec<(FileId, Value)> {
    let project = known.project;
    let name = project.name_of(variable).as_bytes();
    let (targets, files) = uses_of_global(known, variable);
    let mut found = Vec::new();
    for file in files {
        let Some(text) = known.text(Spot::own(file)) else {
            continue;
        };
        let values = variables::values_of(&text, &(0..text.len()), name);
        if values.is_empty() {
            continue;
        }
        let used = View::new(project, file).uses_of(&targets);
        let used = used.into_iter().map(|one| one.used.start());
        let own = project.places(file).map(|place| project.declared(place));
        let own = own.filter(|one| project.name(one.name()).as_bytes() == name);
        // A local variable can have the same name.
        let places: HashSet<usize> = used.chain(own.map(|one| one.word().start)).collect();
        let values = values.into_iter().filter(|(at, _)| places.contains(at));
        found.extend(values.map(|(_, value)| (file, value)));
    }
    found
}

/// The field that a value is, in `= a->run`.
fn copied(known: &Typed, id: FileId, value: &Value) -> Option<StoredIn> {
    let file = Spot::own(id);
    let text = known.text(file)?;
    let name = String::from_utf8_lossy(text.get(value.word.clone())?).into_owned();
    let types = Arc::new(FileTypes::read_with(known.project, id, &text, &name));
    let follower = Follower::new(known, Some((file, types.clone())));
    let mut uses = types.types.fields.iter();
    let used = uses.find(|used| used.name.start() == value.word.start)?;
    let places = follower.fields(file, &name, &used.of).into_iter();
    let mut places: Vec<_> = places.map(|(place, _)| place).collect();
    places.sort();
    let found = (!places.is_empty()).then_some(StoredIn { name, places });
    found.filter(|found| found.can_be_function(known))
}

/// What the calls of a function give for one of its parameters.
fn given(known: &Typed, function: Place, number: usize) -> Vec<(FileId, Value)> {
    let project = known.project;
    // The callers see its declaration.
    let own = View::new(project, function.file).links_of(project.declared(function));
    let targets = Targets::new(project, [function].into_iter().chain(own.declared));
    let mut files = targets.files(project);
    files.truncate(MOST_FILES);
    let mut found = Vec::new();
    for file in files {
        let view = View::new(project, file);
        let calls = view.uses_of(&targets).into_iter();
        let mut calls = calls.filter(Reference::is_call).peekable();
        if calls.peek().is_none() {
            continue;
        }
        let Some(text) = known.text(Spot::own(file)) else {
            continue;
        };
        for call in calls {
            let word = argument(&text, call.used.word().end, number);
            found.extend(word.map(|(word, is_field)| {
                (
                    file,
                    Value {
                        word,
                        full: None,
                        is_field,
                    },
                )
            }));
        }
    }
    found
}

/// Where a function goes: the fields that have it, and the variables that call it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spread {
    pub fields: BTreeSet<StoredIn>,
    pub calls: BTreeSet<VariableCall>,
}

/// `handler(1)`, where `handler` is a variable or a parameter.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VariableCall {
    pub file: FileId,
    /// The offset of the name that is called.
    pub start: usize,
    /// The field where the variable takes the function, or else its own name.
    pub through: Arc<str>,
}

/// What one variable does with its value.
#[derive(Clone, Debug, Default)]
pub(crate) struct Step {
    fields: Vec<StoredIn>,
    /// The files of the calls, and the offsets of the names that are called.
    calls: Vec<(FileId, usize)>,
    /// The other variables that get it.
    next: Vec<Variable>,
}

impl Spread {
    /// Follows what a place does, until nothing new is found. `through` is the name of the calls, or else each variable gives its own.
    fn follow(&mut self, known: &Typed, first: Step, through: Option<&Arc<str>>) {
        let mut seen: HashSet<Variable> = HashSet::new();
        let mut left = first.next;
        self.fields.extend(first.fields);
        while let Some(variable) = left.pop() {
            if seen.len() >= MOST_VARIABLES || !seen.insert(variable.clone()) {
                continue;
            }
            let step = known.kept().step(&variable, || step_of(known, &variable));
            self.fields.extend(step.fields.iter().cloned());
            left.extend(step.next.iter().cloned());
            if step.calls.is_empty() {
                continue;
            }
            let own = || name_of_variable(known, &variable);
            let through: Arc<str> = through.cloned().unwrap_or_else(own);
            self.calls
                .extend(step.calls.iter().map(|&(file, start)| VariableCall {
                    file,
                    start,
                    through: through.clone(),
                }));
        }
    }
}

fn name_of_variable(known: &Typed, variable: &Variable) -> Arc<str> {
    match variable {
        Variable::Global(place) => known.project.name_of(*place).into(),
        Variable::Local(_, name) => (&**name).into(),
        Variable::Parameter(..) => {
            let local = Local::of_variable(known, variable);
            local.map_or_else(String::new, |local| local.name).into()
        }
    }
}

/// What a variable does with its value: the calls, and where it goes.
fn step_of(known: &Typed, variable: &Variable) -> Step {
    let project = known.project;
    let mut found = Step::default();
    if let Variable::Global(place) = variable {
        let (targets, files) = uses_of_global(known, *place);
        for file in files {
            let uses = View::new(project, file).uses_of(&targets).into_iter();
            let calls = uses.filter(|one| is_called(&one.used));
            found
                .calls
                .extend(calls.map(|one| (file, one.used.start())));
        }
        return found;
    }
    let Some(local) = Local::of_variable(known, variable) else {
        return found;
    };
    if let Variable::Parameter(_, number) = variable {
        let all = parameters(&local.text[local.inside.clone()]);
        let own = all.into_iter().nth(*number).flatten();
        if own.is_some_and(|own| !own.can_be_function) {
            return found;
        }
    }
    let file = local.function.file;
    let calls = local.calls(project.file(file).uses(), project);
    found.calls.extend(calls.map(|used| (file, used.start())));
    let looked = Looked::with_word(known, file, local.text.clone(), &local.name);
    let body = &local.text[local.inside.clone()];
    for word in words(body, local.name.as_bytes()) {
        let after = body[word.end..].trim_ascii_start().first();
        if matches!(after, Some(b',' | b')' | b';' | b'}' | b':' | b'?')) {
            looked.goes_on(local.inside.start + word.start, &mut found);
        }
    }
    found
}

/// Where a function goes, from the places where its address is taken.
pub fn spread_of(known: &Typed, uses: &[(FileId, Reference)]) -> Spread {
    let mut found = Spread::default();
    let mut first = Step::default();
    for (file, one) in uses {
        let Some(text) = known.text(Spot::own(*file)) else {
            continue;
        };
        // `a`, in `ENTRY(a)`, can be a part of the name.
        let word = String::from_utf8_lossy(&text[one.used.word()]).into_owned();
        let looked = Looked::with_word(known, *file, text, &word);
        let uses = known.project.file(*file).uses();
        if let Ok(number) = uses.binary_search_by_key(&one.used.start(), Used::start)
            && !looked.stored_with(number, &mut found.fields)
        {
            looked.goes_on(one.used.start(), &mut first);
        }
    }
    found.follow(known, first, None);
    found
}

/// Where a file puts what it takes from a field: `handler = a->run`, `b->run = a->run` or `start(a->run)`.
pub fn taken_from(known: &Typed, file: FileId, field: &StoredIn) -> Spread {
    let mut found = Spread::default();
    let Some(text) = known.text(Spot::own(file)) else {
        return found;
    };
    let is_taken = |word: Range<usize>| {
        let after = text[word.end..].trim_ascii_start().first();
        let is_value = !matches!(after, Some(b'(' | b'=' | b'.' | b'-' | b'['));
        let is_it = is_value && variables::is_field(&text, word.start);
        let given = || {
            let call = OpenCall::read(&text, word.start)?;
            let (given, _) = argument(&text, call.name.end, call.argument)?;
            (given.start == word.start).then_some(())
        };
        let all = 0..text.len();
        is_it && (target_of(&text, &all, word.start).is_some() || given().is_some())
    };
    let taken: Vec<usize> = words(&text, field.name.as_bytes())
        .filter(|word| is_taken(word.clone()))
        .map(|word| word.start)
        .collect();
    if taken.is_empty() {
        return found;
    }
    let looked = Looked::with_word(known, file, text.clone(), &field.name);
    let through = through(known, field);
    for at in taken {
        let places = looked.fields_at(at);
        if places.iter().any(|place| field.places.contains(place)) {
            let mut first = Step::default();
            looked.goes_on(at, &mut first);
            found.follow(known, first, Some(&through));
        }
    }
    found
}

/// A file whose values are followed.
struct Looked<'k, 'p> {
    known: &'k Typed<'p>,
    id: FileId,
    text: Arc<[u8]>,
    /// Only what is around this word is read.
    word: String,
    types: OnceCell<(Arc<FileTypes>, Follower<'k, 'p>)>,
    view: View<'p>,
}

impl<'k, 'p> Looked<'k, 'p> {
    fn with_word(known: &'k Typed<'p>, id: FileId, text: Arc<[u8]>, word: &str) -> Self {
        Self {
            types: OnceCell::new(),
            view: View::new(known.project, id),
            word: word.to_owned(),
            known,
            id,
            text,
        }
    }

    fn new(known: &'k Typed<'p>, id: FileId, text: Arc<[u8]>, types: FileTypes) -> Self {
        let looked = Self::with_word(known, id, text, "");
        looked.types.get_or_init(|| looked.follow(types));
        looked
    }

    fn follow(&self, types: FileTypes) -> (Arc<FileTypes>, Follower<'k, 'p>) {
        let types = Arc::new(types);
        let own = Some((Spot::own(self.id), types.clone()));
        (types, Follower::new(self.known, own))
    }

    fn read(&self) -> &(Arc<FileTypes>, Follower<'k, 'p>) {
        self.types.get_or_init(|| {
            let types = FileTypes::read_with(self.known.project, self.id, &self.text, &self.word);
            self.follow(with_includers(self.known, self.id, &self.text, types))
        })
    }

    /// What the word at this offset is, when it is the name of a field.
    fn fields_at(&self, start: usize) -> Vec<FieldPlace> {
        let (types, follower) = self.read();
        let mut fields = types.types.fields.iter();
        let Some(used) = fields.find(|one| one.name.start() == start) else {
            return Vec::new();
        };
        let name = String::from_utf8_lossy(&self.text[start..used.name.end()]);
        let places = follower.fields(Spot::own(self.id), &name, &used.of);
        places.into_iter().map(|(place, _)| place).collect()
    }

    /// The field where a value is directly stored. `false` when it goes elsewhere.
    fn stored_with(&self, number: usize, found: &mut BTreeSet<StoredIn>) -> bool {
        let (known, file) = (self.known, Spot::own(self.id));
        let content = known.project.file(self.id);
        let used = &content.uses()[number];
        let mut add = |places: Vec<(FieldPlace, LinkKind)>| {
            let places = places.into_iter().map(|(place, _)| place).collect();
            found.extend(StoredIn::at(known, places));
        };
        if let Some(field) = content.field_of(number as u32) {
            let (types, follower) = self.read();
            let field = known.project.name(field);
            let before = types.types.fields.iter().filter(|one| {
                let word = one.name.start()..one.name.end();
                one.name.start() < used.start() && self.text.get(word) == Some(field.as_bytes())
            });
            if let Some(last) = before.max_by_key(|one| one.name.start()) {
                add(follower.fields(file, field, &last.of));
            }
            return true;
        }
        let (types, follower) = self.read();
        // A macro can put it in several fields.
        let mut is_known = false;
        for placed in &types.types.placed {
            if placed.name.start() == used.start()
                && is_named(known.project, used, placed.full.as_deref())
            {
                let places = follower.field_of(file, placed);
                is_known |= !places.is_empty();
                add(places);
            }
        }
        is_known
    }

    /// Where the value at this offset goes: to a field, a variable, or the function that gets it.
    fn goes_on(&self, at: usize, found: &mut Step) {
        self.given_at(at, found);
        let project = self.known.project;
        let function = project.places(self.id).find(|&place| {
            let one = project.declared(place);
            one.kind == Kind::Function && one.range().contains(&at)
        });
        let range = function.map_or(0..self.text.len(), |function| {
            let one = project.declared(function);
            one.word().end..one.range().end.min(self.text.len())
        });
        let target = target_of(&self.text, &range, at);
        // `struct help help = { handler, data };`
        let after = words_after(&self.text, at);
        if matches!(after, Some(b',' | b'}'))
            && target.as_ref().is_none_or(|(_, is_field)| !is_field)
        {
            let (types, follower) = self.read();
            let mut placed = types.types.placed.iter();
            if let Some(placed) = placed.find(|one| one.name.start() == at) {
                let places = follower.field_of(Spot::own(self.id), placed).into_iter();
                let places: Vec<_> = places.map(|(place, _)| place).collect();
                if !places.is_empty() {
                    found.fields.extend(StoredIn::at(self.known, places));
                    return;
                }
            }
        }
        let Some((word, is_field)) = target else {
            return;
        };
        if is_field {
            let field = StoredIn::at(self.known, self.fields_at(word.start));
            found.fields.extend(field);
            return;
        }
        let globals = self.globals_at(word.start);
        if !globals.is_empty() {
            found.next.extend(globals.into_iter().map(Variable::Global));
            return;
        }
        // `unsigned long start = a->start;`
        let before = word_around(&self.text, self.text[..word.start].trim_ascii_end().len());
        if before.is_some_and(|before| is_type_of_number(&self.text[before])) {
            return;
        }
        let name = String::from_utf8_lossy(&self.text[word]).into_owned();
        let local = function.and_then(|function| Local::of(self.known, function, name));
        found.next.extend(local.map(|local| local.variable()));
    }

    /// The variables outside of the functions that the word at this offset is.
    fn globals_at(&self, start: usize) -> Vec<Place> {
        let project = self.known.project;
        let is_variable = |place: &Place| project.declared(*place).kind == Kind::Variable;
        let uses = project.file(self.id).uses();
        if let Ok(number) = uses.binary_search_by_key(&start, Used::start)
            && !uses[number].is_local()
        {
            let links = self.view.links(&uses[number]);
            let places = links.iter().flat_map(|links| &links.list);
            return places.map(|link| link.place).filter(is_variable).collect();
        }
        let own = project.places(self.id).filter(is_variable);
        own.filter(|&place| project.declared(place).word().start == start)
            .collect()
    }

    /// `register(a, f)`: the parameter of this function that gets it.
    fn given_at(&self, at: usize, found: &mut Step) {
        let project = self.known.project;
        let uses = self.view.file().uses();
        let Some(call) = OpenCall::read(&self.text, at) else {
            return;
        };
        // `register(a, f(1))` gives something else.
        let word = argument(&self.text, call.name.end, call.argument);
        let called = uses.binary_search_by_key(&call.name.start, Used::start);
        let (Some(_), Ok(called)) = (word.filter(|(word, _)| word.start == at), called) else {
            return;
        };
        let links = self.view.links(&uses[called]);
        let links = links.iter().flat_map(|links| &links.list);
        let links = links.filter(|link| project.declared(link.place).kind == Kind::Function);
        let parameters = links.map(|link| Variable::Parameter(link.place, call.argument));
        found.next.extend(parameters);
    }
}

/// The first letter after the word at an offset, and after the spaces.
fn words_after(text: &[u8], at: usize) -> Option<u8> {
    let word = word_at(text, at);
    text[word.end..].trim_ascii_start().first().copied()
}

/// `file_operations.read`
pub fn through(known: &Typed, stored: &StoredIn) -> Arc<str> {
    let mut structures = stored.places.iter().filter_map(|place| {
        let types = known.file(place.file)?;
        types.structure_of(place.at)
    });
    match structures.next() {
        Some(structure) => {
            let structure = structure.trim_start_matches("struct ");
            format!("{structure}.{}", stored.name).into()
        }
        None => stored.name.as_str().into(),
    }
}
