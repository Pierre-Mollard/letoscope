//! The calls through a pointer: the functions that a field can have, and the calls that can reach a function.
//!
//! The key is the field of one structure, not its name alone: `read` of `struct file_operations`. What is stored there is
//! found in three ways:
//!
//! - `.read = f` and `a->read = f`: the linker knows these places, and the types say which structure it is;
//! - `{ 1, f }`: the type of the list says which field has this number;
//! - `a->read = handler`, where `handler` is a parameter: what is given to this function is stored there.
//!
//! A list can always be too long, or miss something: it is never certain.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use c_linker::{FileId, Kind, NameId, Place, Reference, Targets, Used, View};
use c_parser::{OpenCall, Source, Token, TokenKind, UseKind};

use crate::Code;
use crate::arguments::{argument, parameter_name, parameter_number};
use crate::calls::{Call, Callable, callable, callable_around};
use crate::definition::{self, Definitions, Sure, shown_condition};
use crate::types::{FieldPlace, FileTypes, Follower, Known, Spot};
use crate::uses::{Search, Subject, uses};

/// How many times a function can give to another one what it was given.
const DEEPEST: usize = 3;

/// How many fields can be copied into each other.
const MOST_COPIES: usize = 20;

/// The search of the functions that a field can have, in all the project. It is cut into files, as [`Search`].
pub struct StoredSearch<'p> {
    known: Known<'p>,
    name: String,
    fields: Vec<FieldPlace>,
    /// The numbers of the fields in their structures.
    numbers: Vec<usize>,
    /// The same, for other fields that are searched at the same time.
    others: Vec<(String, Vec<FieldPlace>, Vec<usize>)>,
    files: Vec<FileId>,
    /// Those that can have a list of values without the names of the fields.
    with_lists: HashSet<FileId>,
    /// All the fields that were searched.
    seen: Vec<StoredIn>,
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
    name: String,
    places: Vec<FieldPlace>,
}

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
    StoredSearch::new(code, search.name, places)
}

impl<'p> StoredSearch<'p> {
    fn new(code: &Code<'p>, name: String, fields: Vec<FieldPlace>) -> Option<Self> {
        let project = code.project;
        let known = Known::new(*code);
        let mut files = match project.find_name(&name) {
            Some(name) => project.files_with_field(name),
            None => Vec::new(),
        };
        // The lists of values without names: only where a variable has the type.
        let mut numbers = Vec::new();
        let mut with_lists = HashSet::new();
        for place in &fields {
            let types = known.file(place.file)?;
            for one in &types.types.structures {
                let Some(number) = one.fields.iter().position(|field| field.at == place.at) else {
                    continue;
                };
                numbers.push(number);
                with_lists.extend(files_with(&known, place.file, one.at));
            }
        }
        files.extend(&with_lists);
        files.retain(|&file| can_know(&known, file, &fields));
        files.sort();
        files.dedup();
        let own = StoredIn {
            name: name.clone(),
            places: fields.clone(),
        };
        Some(Self {
            known,
            name,
            fields,
            numbers,
            others: Vec::new(),
            files,
            with_lists,
            seen: vec![own],
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The same for all the places that are the same field.
    pub fn key(&self) -> String {
        format!("{} {:?}", self.name, self.fields)
    }

    pub fn count(&self) -> usize {
        self.files.len()
    }

    /// What one of these files stores there.
    pub fn in_file(&self, number: usize) -> StoredFunctions {
        let file = self.files[number];
        let mut found = StoredFunctions::default();
        for value in self.stored_at(file) {
            follow(&self.known, file, value, DEEPEST, &mut found);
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
            let Some(search) = Self::new(&self.known.code, one.name, one.places) else {
                continue;
            };
            match &mut next {
                Some(known) => {
                    known
                        .others
                        .push((search.name, search.fields, search.numbers));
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
        let own = (&self.name, &self.fields, &self.numbers);
        let others = self.others.iter();
        let others = others.map(|(name, fields, numbers)| (name, fields, numbers));
        let all = [own].into_iter().chain(others);
        all.flat_map(|(name, fields, numbers)| self.stored_with(id, name, fields, numbers))
            .collect()
    }

    fn stored_with(
        &self,
        id: FileId,
        name: &str,
        fields: &[FieldPlace],
        numbers: &[usize],
    ) -> Vec<Value> {
        let project = self.known.code.project;
        let file = Spot::own(id);
        let Some(text) = self.known.text(file) else {
            return Vec::new();
        };
        let has_value = is_assigned(&text, name.as_bytes());
        if !has_value && !self.with_lists.contains(&id) {
            return Vec::new();
        }
        let types = Arc::new(FileTypes::read_with(project, id, &text, name));
        let follower = Follower::new(&self.known, Some((file, types.clone())));
        let is_it =
            |found: &[(FieldPlace, Sure)]| found.iter().any(|(place, _)| fields.contains(place));
        let mut found = Vec::new();
        let uses = types.types.fields.iter().filter(|used| {
            let word = used.name.start()..used.name.end();
            text.get(word) == Some(name.as_bytes())
        });
        for used in uses {
            if let Some(value) = Value::after(&text, used.name.end())
                && is_it(&follower.fields(file, name, &used.of))
            {
                found.push(value);
            }
        }
        for placed in &types.types.placed {
            if numbers.contains(&placed.number) && is_it(&follower.field_of(file, placed)) {
                found.push(Value {
                    word: placed.name.start()..placed.name.end(),
                    is_field: false,
                });
            }
        }
        found
    }
}

/// Whether a text has `name =`.
fn is_assigned(text: &[u8], name: &[u8]) -> bool {
    let mut from = 0;
    while let Some(at) = find(&text[from..], name) {
        let after = text[from + at + name.len()..].trim_ascii_start();
        if after.first() == Some(&b'=') && after.get(1) != Some(&b'=') {
            return true;
        }
        from += at + name.len();
    }
    false
}

fn find(text: &[u8], word: &[u8]) -> Option<usize> {
    let first = word.first()?;
    let mut from = 0;
    while let Some(at) = text[from..].iter().position(|byte| byte == first) {
        if text[from + at..].starts_with(word) {
            return Some(from + at);
        }
        from += at + 1;
    }
    None
}

/// A name that is stored somewhere.
#[derive(Clone, Debug)]
struct Value {
    word: Range<usize>,
    /// `a->run`: what this other field has.
    is_field: bool,
}

impl Value {
    /// The value in `= f;`, that starts at an offset. `None` when it isn't only a name.
    fn after(text: &[u8], start: usize) -> Option<Self> {
        /// A value that is only a name isn't longer.
        const LONGEST: usize = 400;
        let source = Source::new(&text[start..text.len().min(start + LONGEST)]);
        let tokens = source.tokens();
        let mut tokens = tokens.iter().filter(|token| token.kind.is_significant());
        if *source.text(tokens.next()?) != *b"=" {
            return None;
        }
        let mut depth = 0;
        let mut value = Vec::new();
        for token in tokens {
            match &*source.text(token) {
                b"(" | b"[" => depth += 1,
                b")" | b"]" if depth > 0 => depth -= 1,
                b";" | b"," | b"}" | b")" if depth == 0 => {
                    return Self::of(&source, &value, start);
                }
                b"{" | b"?" | b"=" => return None,
                _ => {}
            }
            value.push(token);
        }
        None
    }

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
        let is_field = before.last().is_some_and(|token| is(token, &[b".", b"->"]));
        let is_alone = before
            .last()
            .is_none_or(|token| is(token, &[b"&", b"(", b")"]));
        (is_field || is_alone).then(|| Self {
            word: start + last.start()..start + last.end(),
            is_field,
        })
    }
}

/// Whether a file can use a field: it sees its structure. A header can take it from the files that include it.
fn can_know(known: &Known, file: FileId, fields: &[FieldPlace]) -> bool {
    let project = known.code.project;
    let is_seen = |place: &FieldPlace| place.file.is_system || project.sees(file, place.file.file);
    !project.file(file).path().ends_with(".c") || fields.iter().any(is_seen)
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

/// The files where a variable can have a structure as its type.
fn files_with(known: &Known, file: Spot, structure: usize) -> Vec<FileId> {
    let project = known.code.project;
    if file.is_system {
        return Vec::new();
    }
    let mut names: Vec<NameId> = Vec::new();
    for place in project.places(file.file) {
        let one = project.declared(place);
        let is_it = one.start() == structure
            || one.kind == Kind::Typedef && one.range().contains(&structure);
        if is_it {
            names.push(one.name());
        }
    }
    // `typedef struct a a_t;` can be anywhere.
    let tags = names.clone();
    for &tag in &tags {
        for &user in project.used_in(tag) {
            let uses = project.file(user).uses().iter();
            for used in uses.filter(|used| used.name() == tag && used.kind != UseKind::Value) {
                let around = View::new(project, user).around_use(used);
                let around = around.map(|place| project.declared(place));
                if let Some(one) = around.filter(|one| one.kind == Kind::Typedef) {
                    names.push(one.name());
                }
            }
        }
    }
    names.sort();
    names.dedup();
    let mut found = Vec::new();
    for name in names {
        for &user in project.used_in(name) {
            let mut places = project.places(user);
            let has_list = places.any(|place| {
                let one = project.declared(place);
                one.kind == Kind::Variable && one.is_defined() && !one.range().is_empty()
            });
            if has_list {
                found.push(user);
            }
        }
    }
    found
}

/// The functions that a value can be. A parameter is what is given to its function.
fn follow(known: &Known, file: FileId, value: Value, depth: usize, found: &mut StoredFunctions) {
    let project = known.code.project;
    let uses = project.file(file).uses();
    let view = View::new(project, file);
    if value.is_field {
        found.copies.extend(copied(known, file, &value));
        return;
    }
    let used = uses.binary_search_by_key(&value.word.start, Used::start);
    if let Some(used) = used
        .ok()
        .map(|at| &uses[at])
        .filter(|used| !used.is_local())
    {
        let links = view.links(used);
        let links = links.iter().flat_map(|links| &links.list);
        let functions = links.filter(|link| project.declared(link.place).kind == Kind::Function);
        found.list.extend(functions.map(|link| StoredFunction {
            function: link.place,
            file,
            word: value.word.clone(),
        }));
        return;
    }
    let Some(depth) = depth.checked_sub(1) else {
        return;
    };
    let Some((function, number)) = parameter(known, file, &value) else {
        return;
    };
    for (file, given) in given(known, function, number) {
        follow(known, file, given, depth, found);
    }
}

/// The field that a value is, in `= a->run`.
fn copied(known: &Known, id: FileId, value: &Value) -> Option<StoredIn> {
    let file = Spot::own(id);
    let text = known.text(file)?;
    let name = String::from_utf8_lossy(text.get(value.word.clone())?).into_owned();
    let types = Arc::new(FileTypes::read_with(known.code.project, id, &text, &name));
    let follower = Follower::new(known, Some((file, types.clone())));
    let mut uses = types.types.fields.iter();
    let used = uses.find(|used| used.name.start() == value.word.start)?;
    let places = follower.fields(file, &name, &used.of).into_iter();
    let mut places: Vec<_> = places.map(|(place, _)| place).collect();
    places.sort();
    (!places.is_empty()).then_some(StoredIn { name, places })
}

/// The function of a parameter, and its number. `None` for another local name.
fn parameter(known: &Known, file: FileId, value: &Value) -> Option<(Place, usize)> {
    let project = known.code.project;
    let mut places = project.places(file);
    let function = places.find(|&place| {
        let one = project.declared(place);
        one.kind == Kind::Function && one.range().contains(&value.word.start)
    })?;
    let declared = project.declared(function);
    let text = known.text(Spot::own(file))?;
    let name = String::from_utf8_lossy(text.get(value.word.clone())?);
    let signature = text.get(declared.word().end..declared.range().end)?;
    let number = parameter_number(signature, &name)?;
    Some((function, number))
}

/// What the calls of a function give for one of its parameters.
fn given(known: &Known, function: Place, number: usize) -> Vec<(FileId, Value)> {
    /// A function that everybody calls says nothing.
    const MOST_FILES: usize = 300;
    let project = known.code.project;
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
            found.extend(word.map(|(word, is_field)| (file, Value { word, is_field })));
        }
    }
    found
}

/// The fields where a function is stored, from the places where its address is taken.
pub(crate) fn fields_of(known: &Known, uses: &[(FileId, Reference)]) -> Vec<StoredIn> {
    let mut found = HashSet::new();
    for (file, one) in uses {
        fields_with(known, *file, &one.used, DEEPEST, &mut found);
    }
    let mut found: Vec<_> = found.into_iter().collect();
    found.sort();
    found
}

/// The fields where a value goes: directly, or through a function that gets it.
fn fields_with(
    known: &Known,
    id: FileId,
    used: &Used,
    depth: usize,
    found: &mut HashSet<StoredIn>,
) {
    let project = known.code.project;
    let file = Spot::own(id);
    let Some(text) = known.text(file) else {
        return;
    };
    let uses = project.file(id).uses();
    let Ok(at) = uses.binary_search_by_key(&used.start(), Used::start) else {
        return;
    };
    let field = project.file(id).field_of(at as u32);
    let word = project.name(used.name());
    let types = Arc::new(FileTypes::read_with(project, id, &text, word));
    let follower = Follower::new(known, Some((file, types.clone())));
    let mut add = |places: Vec<(FieldPlace, Sure)>| {
        let mut places: Vec<_> = places.into_iter().map(|(place, _)| place).collect();
        places.sort();
        let Some(first) = places.first() else {
            return;
        };
        if let Some(name) = known.word_at(first) {
            found.insert(StoredIn { name, places });
        }
    };
    if let Some(field) = field {
        let field = project.name(field);
        let before = types.types.fields.iter().filter(|one| {
            let word = one.name.start()..one.name.end();
            one.name.start() < used.start() && text.get(word) == Some(field.as_bytes())
        });
        if let Some(last) = before.max_by_key(|one| one.name.start()) {
            add(follower.fields(file, field, &last.of));
        }
        return;
    }
    let mut placed = types.types.placed.iter();
    if let Some(placed) = placed.find(|one| one.name.start() == used.start()) {
        add(follower.field_of(file, placed));
        return;
    }
    given_at(known, id, &text, used.start(), depth, found);
}

/// `register(a, f)`: the fields where this function stores what it gets there.
fn given_at(
    known: &Known,
    id: FileId,
    text: &[u8],
    at: usize,
    depth: usize,
    found: &mut HashSet<StoredIn>,
) {
    let project = known.code.project;
    let uses = project.file(id).uses();
    let Some((depth, call)) = depth.checked_sub(1).zip(OpenCall::read(text, at)) else {
        return;
    };
    // `register(a, f(1))` gives something else.
    let word = argument(text, call.name.end, call.argument);
    let called = uses.binary_search_by_key(&call.name.start, Used::start);
    let (Some(_), Ok(called)) = (word.filter(|(word, _)| word.start == at), called) else {
        return;
    };
    let view = View::new(project, id);
    let links = view.links(&uses[called]);
    let links = links.iter().flat_map(|links| &links.list);
    for link in links.filter(|link| project.declared(link.place).kind == Kind::Function) {
        fields_of_parameter(known, link.place, call.argument, depth, found);
    }
}

/// The fields where a function stores one of its parameters, itself or through another one.
fn fields_of_parameter(
    known: &Known,
    function: Place,
    number: usize,
    depth: usize,
    found: &mut HashSet<StoredIn>,
) {
    let project = known.code.project;
    let declared = project.declared(function);
    let (word, range) = (declared.word(), declared.range());
    let file = Spot::own(function.file);
    let Some(text) = known.text(file) else {
        return;
    };
    let signature = text.get(word.end..range.end).unwrap_or_default();
    let Some(name) = parameter_name(signature, number) else {
        return;
    };
    let types = Arc::new(FileTypes::read_with(project, function.file, &text, &name));
    let follower = Follower::new(known, Some((file, types.clone())));
    let inside = types.types.fields.iter();
    for used in inside.filter(|used| range.contains(&used.name.start())) {
        let value = Value::after(&text, used.name.end());
        let is_it = |value: Value| !value.is_field && text.get(value.word) == Some(name.as_bytes());
        if !value.is_some_and(is_it) {
            continue;
        }
        let field = String::from_utf8_lossy(&text[used.name.start()..used.name.end()]);
        let places = follower.fields(file, &field, &used.of).into_iter();
        let mut places: Vec<_> = places.map(|(place, _)| place).collect();
        places.sort();
        if !places.is_empty() {
            let name = field.into_owned();
            found.insert(StoredIn { name, places });
        }
    }
    let mut from = word.end;
    while let Some(at) = text
        .get(from..range.end)
        .and_then(|rest| find(rest, name.as_bytes()))
    {
        given_at(known, function.file, &text, from + at, depth, found);
        from += at + name.len();
    }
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

/// `file_operations.read`
fn through(known: &Known, stored: &StoredIn) -> Arc<str> {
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
    let stored = StoredIn {
        name: search.name.clone(),
        places: search.fields.clone(),
    };
    let mut functions: Vec<_> = functions.into_iter().collect();
    functions.sort();
    let functions = functions.into_iter().map(|place| callable(code, place));
    Some((through(&search.known, &stored), functions.collect()))
}
