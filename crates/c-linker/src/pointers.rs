//! The calls through a pointer: the functions that a field can have.
//!
//! The key is the field of one structure, not its name alone: `read` of `struct file_operations`. What is stored there is
//! found in three ways:
//!
//! - `.read = f` and `a->read = f`: the linker knows these places, and the types say which structure it is;
//! - `{ 1, f }`: the type of the list says which field has this number;
//! - `a->read = handler`, where `handler` is a parameter: what is given to this function is stored there.
//!
//! A list can always be too long, or miss something: it is never certain.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use c_parser::{OpenCall, Source, Token, TokenKind, UseKind};

use crate::arguments::{
    Parameter, argument, names_given, parameter_name, parameter_number, parameters,
};
use crate::types::{FieldPlace, FileTypes, Follower, Spot, Typed};
use crate::words::words;
use crate::{FileId, Kind, LinkKind, NameId, Place, Project, Reference, Targets, Used, View};

/// How many times a function can give to another one what it was given.
const DEEPEST: usize = 3;

/// How many fields can be copied into each other.
const MOST_COPIES: usize = 20;

/// The search of the functions that a field can have, in all the project. It is cut into files, as [`Search`].
pub struct StoredSearch<'p> {
    known: Typed<'p>,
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
}

impl<'p> StoredSearch<'p> {
    pub fn new(known: &Typed<'p>, name: String, fields: Vec<FieldPlace>) -> Option<Self> {
        let project = known.project;
        let known = known.again();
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
                // The structure can have no name: `static struct { ... } commands[] = { ... };`
                with_lists.extend((!place.file.is_system).then_some(place.file.file));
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

    /// The field, such as `file_operations.read`.
    pub fn through(&self) -> Arc<str> {
        through(&self.known, &self.seen[0])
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
            let Some(search) = Self::new(&self.known, one.name, one.places) else {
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
        let project = self.known.project;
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
        let is_it = |found: &[(FieldPlace, LinkKind)]| {
            found.iter().any(|(place, _)| fields.contains(place))
        };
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
    words(text, name).any(|word| {
        let after = text[word.end..].trim_ascii_start();
        after.first() == Some(&b'=') && after.get(1) != Some(&b'=')
    })
}

/// Whether a text has `= name`, or `= &name` and `= (type)name`.
fn is_value(text: &[u8], name: &[u8]) -> bool {
    words(text, name).any(|word| {
        let before = text[..word.start].trim_ascii_end().last();
        matches!(before, Some(b'=' | b'&' | b')' | b'('))
    })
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
pub fn can_know(known: &Typed, file: FileId, fields: &[FieldPlace]) -> bool {
    let project = known.project;
    let is_seen = |place: &FieldPlace| place.file.is_system || project.sees(file, place.file.file);
    // `kernel/sched/build_policy.c` includes `rt.c`, that has nothing by itself.
    let is_part = || !project.included_by(file).is_empty();
    !project.file(file).path().ends_with(".c") || fields.iter().any(is_seen) || is_part()
}

/// The files where a variable can have a structure as its type.
fn files_with(known: &Typed, file: Spot, structure: usize) -> Vec<FileId> {
    let project = known.project;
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
fn follow(known: &Typed, file: FileId, value: Value, depth: usize, found: &mut StoredFunctions) {
    let project = known.project;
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
    (!places.is_empty()).then_some(StoredIn { name, places })
}

/// The function of a parameter, and its number. `None` for another local name.
fn parameter(known: &Typed, file: FileId, value: &Value) -> Option<(Place, usize)> {
    let project = known.project;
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
fn given(known: &Typed, function: Place, number: usize) -> Vec<(FileId, Value)> {
    /// A function that everybody calls says nothing.
    const MOST_FILES: usize = 300;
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
            found.extend(word.map(|(word, is_field)| (file, Value { word, is_field })));
        }
    }
    found
}

/// The fields where a function is stored, from the places where its address is taken.
pub fn fields_of(known: &Typed, uses: &[(FileId, Reference)]) -> Vec<StoredIn> {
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
    known: &Typed,
    id: FileId,
    used: &Used,
    depth: usize,
    found: &mut HashSet<StoredIn>,
) {
    let Some(text) = known.text(Spot::own(id)) else {
        return;
    };
    let word = known.project.name(used.name());
    let types = FileTypes::read_with(known.project, id, &text, word);
    let looked = Looked::new(known, id, text, types);
    let uses = known.project.file(id).uses();
    if let Ok(number) = uses.binary_search_by_key(&used.start(), Used::start) {
        looked.fields_with(number, depth, found);
    }
}

/// A file whose values are followed.
struct Looked<'k, 'p> {
    known: &'k Typed<'p>,
    id: FileId,
    text: Arc<[u8]>,
    types: Arc<FileTypes>,
    follower: Follower<'k, 'p>,
    view: View<'p>,
}

impl<'k, 'p> Looked<'k, 'p> {
    fn new(known: &'k Typed<'p>, id: FileId, text: Arc<[u8]>, types: FileTypes) -> Self {
        let types = Arc::new(types);
        Self {
            follower: Follower::new(known, Some((Spot::own(id), types.clone()))),
            view: View::new(known.project, id),
            known,
            id,
            text,
            types,
        }
    }

    fn fields_with(&self, number: usize, depth: usize, found: &mut HashSet<StoredIn>) {
        if !self.stored_with(number, found) {
            let start = self.known.project.file(self.id).uses()[number].start();
            given_at(self.known, &self.view, &self.text, start, depth, found);
        }
    }

    /// The field where a value is directly stored. `false` when it goes elsewhere.
    fn stored_with(&self, number: usize, found: &mut HashSet<StoredIn>) -> bool {
        let (known, file) = (self.known, Spot::own(self.id));
        let content = known.project.file(self.id);
        let used = &content.uses()[number];
        let mut add = |places: Vec<(FieldPlace, LinkKind)>| {
            let places = places.into_iter().map(|(place, _)| place).collect();
            found.extend(StoredIn::at(known, places));
        };
        if let Some(field) = content.field_of(number as u32) {
            let field = known.project.name(field);
            let before = self.types.types.fields.iter().filter(|one| {
                let word = one.name.start()..one.name.end();
                one.name.start() < used.start() && self.text.get(word) == Some(field.as_bytes())
            });
            if let Some(last) = before.max_by_key(|one| one.name.start()) {
                add(self.follower.fields(file, field, &last.of));
            }
            return true;
        }
        let mut placed = self.types.types.placed.iter();
        if let Some(placed) = placed.find(|one| one.name.start() == used.start()) {
            add(self.follower.field_of(file, placed));
            return true;
        }
        false
    }
}

/// `register(a, f)`: the fields where this function stores what it gets there.
fn given_at(
    known: &Typed,
    view: &View,
    text: &[u8],
    at: usize,
    depth: usize,
    found: &mut HashSet<StoredIn>,
) {
    let project = known.project;
    let uses = view.file().uses();
    let Some((depth, call)) = depth.checked_sub(1).zip(OpenCall::read(text, at)) else {
        return;
    };
    // `register(a, f(1))` gives something else.
    let word = argument(text, call.name.end, call.argument);
    let called = uses.binary_search_by_key(&call.name.start, Used::start);
    let (Some(_), Ok(called)) = (word.filter(|(word, _)| word.start == at), called) else {
        return;
    };
    let links = view.links(&uses[called]);
    let links = links.iter().flat_map(|links| &links.list);
    for link in links.filter(|link| project.declared(link.place).kind == Kind::Function) {
        let key = (link.place, call.argument, depth);
        let fields = known.kept().fields_of_parameter(key, || {
            let mut found = HashSet::new();
            fields_of_parameter(known, link.place, call.argument, depth, &mut found);
            found.into_iter().collect()
        });
        found.extend(fields.iter().cloned());
    }
}

/// The fields where a function stores one of its parameters, itself or through another one.
fn fields_of_parameter(
    known: &Typed,
    function: Place,
    number: usize,
    depth: usize,
    found: &mut HashSet<StoredIn>,
) {
    let project = known.project;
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
    // Reading the types takes much longer than looking for `= name`.
    if is_value(
        text.get(word.end..range.end).unwrap_or_default(),
        name.as_bytes(),
    ) {
        let types = FileTypes::read_with(project, function.file, &text, &name);
        let looked = Looked::new(known, function.file, text.clone(), types);
        let inside = looked.types.types.fields.iter();
        for used in inside.filter(|used| range.contains(&used.name.start())) {
            let value = Value::after(&text, used.name.end());
            let is_it =
                |value: Value| !value.is_field && text.get(value.word) == Some(name.as_bytes());
            if !value.is_some_and(is_it) {
                continue;
            }
            let field = String::from_utf8_lossy(&text[used.name.start()..used.name.end()]);
            let places = looked.follower.fields(file, &field, &used.of).into_iter();
            let places = places.map(|(place, _)| place).collect();
            found.extend(StoredIn::at(known, places));
        }
    }
    let view = View::new(project, function.file);
    let body = text.get(word.end..range.end).unwrap_or_default();
    for one in words(body, name.as_bytes()) {
        given_at(known, &view, &text, word.end + one.start, depth, found);
    }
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

/// The names of the fields that matter: those that some code calls, and those where a function is stored.
pub struct CalledNames(HashSet<NameId>);

impl CalledNames {
    fn has(&self, project: &Project, name: &[u8]) -> bool {
        let name = std::str::from_utf8(name).ok();
        let name = name.and_then(|name| project.find_name(name));
        name.is_some_and(|name| self.0.contains(&name))
    }

    pub fn new(project: &Project) -> Self {
        let uses = project.files().flat_map(|file| project.file(file).uses());
        let called = uses.filter(|used| used.kind == UseKind::FieldCall);
        let stored = project.files().flat_map(|file| {
            let content = project.file(file);
            let stored = content.stored().filter(move |&(_, number)| {
                let name = content.uses()[number as usize].name();
                let mut places = project.declared_as(name).iter();
                places.any(|&place| project.declared(place).kind == Kind::Function)
            });
            stored.map(|(field, _)| field)
        });
        Self(called.map(Used::name).chain(stored).collect())
    }
}

/// A parameter of a function, from its number.
type Given = (Place, usize);

/// What a file says of the calls through a pointer: the first step of [`PointerLinks`].
#[derive(Debug, Default)]
pub struct FilePointers {
    /// The number of each use that calls a field, and the field.
    calls: Vec<(u32, StoredIn)>,
    /// The functions that are stored in a field.
    stored: Vec<(Place, StoredIn)>,
    /// `a->run = b->run`: from the second one, to the first one.
    copies: Vec<(StoredIn, StoredIn)>,
    /// The functions that are given to another one: `start(loop, f)`.
    given: Vec<(Place, Given)>,
    /// The same for what is in a field: `start(loop, a->run)`.
    fields_given: Vec<(StoredIn, Given)>,
    /// The parameters that a function gives to another one.
    passed: Vec<(Given, Given)>,
    /// The parameters that a function stores in a field.
    kept: Vec<(Given, StoredIn)>,
}

/// A function whose parameters are followed.
struct WithParameters {
    function: Place,
    range: Range<usize>,
    parameters: Vec<Option<Parameter>>,
}

impl FilePointers {
    pub fn read(known: &Typed, id: FileId, called: &CalledNames) -> Self {
        let project = known.project;
        let Some(text) = known.text(Spot::own(id)) else {
            return Self::default();
        };
        let mut reading = Reading {
            known,
            uses: project.file(id).uses(),
            functions: with_parameters(project, id, &text),
            view: View::new(project, id),
            text: &text,
            fields_given: Vec::new(),
            found: Self::default(),
        };
        let left = reading.arguments(called);
        if left.is_empty() && reading.fields_given.is_empty() && !reading.has_fields(called) {
            return reading.found;
        }
        let types = FileTypes::read(project, id, &text);
        let looked = Looked::new(known, id, text.clone(), types);
        reading.fields(&looked, called);
        for (number, functions) in left {
            let mut fields = HashSet::new();
            looked.stored_with(number, &mut fields);
            for function in functions {
                let fields = fields.iter().cloned();
                let fields = fields.map(|field| (function, field));
                reading.found.stored.extend(fields);
            }
        }
        reading.found
    }
}

impl FilePointers {
    /// The calls through a field: the number of each use, and the field.
    pub fn calls(&self) -> impl Iterator<Item = (u32, &StoredIn)> {
        self.calls.iter().map(|(number, field)| (*number, field))
    }
}

/// The functions of a file that have a parameter that can be a function, in order.
fn with_parameters(project: &Project, file: FileId, text: &[u8]) -> Vec<WithParameters> {
    let all = project.places(file).filter_map(|function| {
        let one = project.declared(function);
        let is_there = one.kind == Kind::Function && one.is_defined();
        let signature = text.get(one.word().end..one.range().end);
        let parameters = parameters(signature.filter(|_| is_there)?);
        let mut each = parameters.iter().flatten();
        each.any(|one| one.can_be_function).then(|| WithParameters {
            function,
            range: one.range(),
            parameters,
        })
    });
    let mut all: Vec<_> = all.collect();
    all.sort_by_key(|one| one.range.start);
    all
}

/// A file that is being read, without its types when they are not needed.
struct Reading<'r, 'p> {
    known: &'r Typed<'p>,
    text: &'r [u8],
    uses: &'p [Used],
    functions: Vec<WithParameters>,
    view: View<'p>,
    /// Where the fields that are given to a function are.
    fields_given: Vec<(usize, Given)>,
    found: FilePointers,
}

impl Reading<'_, '_> {
    /// The functions that a use refers to.
    fn functions_of(&self, number: usize) -> Vec<Place> {
        let project = self.known.project;
        let is_function = |place: &Place| project.declared(*place).kind == Kind::Function;
        let used = &self.uses[number];
        // Most names are something else, and this is much faster.
        if used.is_local() || !project.declared_as(used.name()).iter().any(is_function) {
            return Vec::new();
        }
        let links = self.view.links(used);
        let places = links.iter().flat_map(|links| &links.list);
        places.map(|link| link.place).filter(is_function).collect()
    }

    /// The parameter that is written at a place, inside its function.
    fn parameter(&self, start: usize, end: usize) -> Option<Given> {
        let after = self
            .functions
            .partition_point(|one| one.range.start <= start);
        let own = self.functions[..after]
            .last()
            .filter(|one| one.range.contains(&start))?;
        let name = self.text.get(start..end)?;
        let number = own.parameters.iter().position(|one| {
            let one = one.as_ref().filter(|one| one.can_be_function);
            one.is_some_and(|one| *one.name == *name)
        })?;
        Some((own.function, number))
    }

    /// What is given to a function. The functions that go elsewhere are left, with the number of their uses.
    fn arguments(&mut self, names: &CalledNames) -> Vec<(usize, Vec<Place>)> {
        let source = Source::new(self.text);
        let given = names_given(&source, &source.tokens());
        let number_of = |start: usize| self.uses.binary_search_by_key(&start, Used::start).ok();
        let mut called: HashMap<usize, Vec<Place>> = HashMap::new();
        let mut gone = HashSet::new();
        let (mut functions, mut passed, mut fields) = (Vec::new(), Vec::new(), Vec::new());
        for one in given {
            let mut callees = || -> Vec<Given> {
                let callees = called.entry(one.call).or_insert_with(|| {
                    let number = number_of(one.call);
                    number.map_or_else(Vec::new, |number| self.functions_of(number))
                });
                callees.iter().map(|&place| (place, one.number)).collect()
            };
            if one.is_field {
                if names.has(self.known.project, &self.text[one.start..one.end]) {
                    fields.extend(callees().into_iter().map(|callee| (one.start, callee)));
                }
                continue;
            }
            if let Some(parameter) = self.parameter(one.start, one.end) {
                passed.extend(callees().into_iter().map(|callee| (parameter, callee)));
                continue;
            }
            let Some(number) = number_of(one.start) else {
                continue;
            };
            let own = self.functions_of(number);
            if !own.is_empty() && self.uses[number].kind == UseKind::Value {
                gone.insert(number);
                for callee in callees() {
                    functions.extend(own.iter().map(|&function| (function, callee)));
                }
            }
        }
        let is_left = |(number, used): &(usize, &Used)| {
            used.kind == UseKind::Value && !used.is_in_macro() && !gone.contains(number)
        };
        let left = self.uses.iter().enumerate().filter(is_left);
        let left = left.map(|(number, _)| (number, self.functions_of(number)));
        let left = left
            .filter(|(_, functions)| !functions.is_empty())
            .collect();
        (self.found.given, self.found.passed) = (functions, passed);
        self.fields_given = fields;
        left
    }

    /// Whether the types say something: a field is called, or something that can be a function is written in one.
    fn has_fields(&self, called: &CalledNames) -> bool {
        let is_call = |used: &Used| used.kind == UseKind::FieldCall;
        self.uses.iter().any(is_call) || {
            let source = Source::new(self.text);
            let tokens = source.tokens();
            let tokens: Vec<&Token> = tokens
                .iter()
                .filter(|token| token.kind.is_significant())
                .collect();
            tokens.windows(3).any(|part| {
                let is = |at: usize, all: &[&[u8]]| all.contains(&&*source.text(part[at]));
                is(0, &[b".", b"->"])
                    && is(2, &[b"="])
                    && called.has(self.known.project, &source.text(part[1]))
            })
        }
    }

    /// The fields that are called, and those that get a parameter or another field.
    fn fields(&mut self, looked: &Looked, called: &CalledNames) {
        let (known, file) = (self.known, Spot::own(looked.id));
        let types = &looked.types.types;
        let field_at = |name: &Token, of| {
            let name = std::str::from_utf8(self.text.get(name.start()..name.end())?).ok()?;
            let places = looked.follower.fields(file, name, of).into_iter();
            StoredIn::at(known, places.map(|(place, _)| place).collect())
        };
        // `{ a, handler }`, where `handler` is a parameter.
        for placed in &types.placed {
            if let Some(parameter) = self.parameter(placed.name.start(), placed.name.end()) {
                let places = looked.follower.field_of(file, placed).into_iter();
                let field = StoredIn::at(known, places.map(|(place, _)| place).collect());
                self.found
                    .kept
                    .extend(field.map(|field| (parameter, field)));
            }
        }
        let given: HashMap<usize, Vec<Given>> = std::mem::take(&mut self.fields_given)
            .into_iter()
            .fold(HashMap::new(), |mut all, (start, callee)| {
                all.entry(start).or_insert_with(Vec::new).push(callee);
                all
            });
        for used in &types.fields {
            let (start, end) = (used.name.start(), used.name.end());
            if let Some(callees) = given.get(&start)
                && let Some(field) = field_at(&used.name, &used.of)
            {
                let callees = callees.iter().map(|&callee| (field.clone(), callee));
                self.found.fields_given.extend(callees);
            }
            let number = self.uses.binary_search_by_key(&start, Used::start).ok();
            if let Some(number) = number.filter(|&at| self.uses[at].kind == UseKind::FieldCall) {
                let field = field_at(&used.name, &used.of);
                self.found
                    .calls
                    .extend(field.map(|field| (number as u32, field)));
                continue;
            }
            let after = self.text[end..].trim_ascii_start();
            if !after.starts_with(b"=") || after.starts_with(b"==") {
                continue;
            }
            let Some(value) = Value::after(self.text, end) else {
                continue;
            };
            let is_called = |word: Range<usize>| {
                self.text
                    .get(word)
                    .is_some_and(|name| called.has(known.project, name))
            };
            if !value.is_field {
                let parameter = self.parameter(value.word.start, value.word.end);
                let kept = parameter.and_then(|one| Some((one, field_at(&used.name, &used.of)?)));
                self.found.kept.extend(kept);
            } else if is_called(start..end) || is_called(value.word.clone()) {
                let mut all = types.fields.iter();
                let from = all.find(|one| one.name.start() == value.word.start);
                let from = from.and_then(|from| field_at(&from.name, &from.of));
                let copy = from.and_then(|from| Some((from, field_at(&used.name, &used.of)?)));
                self.found.copies.extend(copy);
            }
        }
    }
}

/// All the calls through a pointer of a project, and the functions that each one can reach.
#[derive(Debug, Default)]
pub struct PointerLinks {
    /// The fields that are called.
    fields: Vec<CalledField>,
    /// The number of the field that each use calls.
    calls: HashMap<(FileId, u32), usize>,
}

/// A field that is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalledField {
    /// `file_operations.read`
    pub name: Arc<str>,
    /// Those that are stored there.
    pub functions: Vec<Place>,
}

/// Follows what is given to the functions, until it is stored in a field.
fn given_to_fields(files: &mut [(FileId, FilePointers)]) {
    let (mut kept, mut passed) = (HashMap::new(), HashMap::new());
    for (_, file) in files.iter_mut() {
        for (parameter, field) in std::mem::take(&mut file.kept) {
            kept.entry(parameter).or_insert_with(Vec::new).push(field);
        }
        for (from, to) in std::mem::take(&mut file.passed) {
            passed.entry(from).or_insert_with(Vec::new).push(to);
        }
    }
    let mut known: HashMap<Given, Vec<StoredIn>> = HashMap::new();
    let mut fields_of = |parameter: Given| {
        let find = || {
            let (mut seen, mut last) = (HashSet::from([parameter]), vec![parameter]);
            // The first function is one of them.
            for _ in 1..DEEPEST {
                let next = last.iter().filter_map(|one| passed.get(one)).flatten();
                let next = next.copied().filter(|one| seen.insert(*one));
                last = next.collect();
            }
            let fields = seen.iter().filter_map(|one| kept.get(one)).flatten();
            fields.cloned().collect()
        };
        known.entry(parameter).or_insert_with(find).clone()
    };
    for (_, file) in files {
        for (function, parameter) in std::mem::take(&mut file.given) {
            let fields = fields_of(parameter).into_iter();
            file.stored.extend(fields.map(|field| (function, field)));
        }
        for (from, parameter) in std::mem::take(&mut file.fields_given) {
            let fields = fields_of(parameter).into_iter();
            file.copies
                .extend(fields.map(|field| (from.clone(), field)));
        }
    }
}

impl PointerLinks {
    pub fn new(known: &Typed, mut files: Vec<(FileId, FilePointers)>) -> Self {
        given_to_fields(&mut files);
        let mut stored: HashMap<FieldPlace, BTreeSet<Place>> = HashMap::new();
        let mut copies: HashMap<FieldPlace, HashSet<FieldPlace>> = HashMap::new();
        for (_, file) in &files {
            for (function, field) in &file.stored {
                for &place in &field.places {
                    stored.entry(place).or_default().insert(*function);
                }
            }
            for (from, to) in &file.copies {
                for &place in &from.places {
                    copies.entry(place).or_default().extend(&to.places);
                }
            }
        }
        // What is copied can be copied again.
        let mut left: Vec<FieldPlace> = stored.keys().copied().collect();
        while let Some(from) = left.pop() {
            let functions = stored[&from].clone();
            for &to in copies.get(&from).into_iter().flatten() {
                let own = stored.entry(to).or_default();
                let count = own.len();
                own.extend(&functions);
                if own.len() > count {
                    left.push(to);
                }
            }
        }
        let mut numbers: HashMap<StoredIn, usize> = HashMap::new();
        let mut found = Self::default();
        for (file, one) in files {
            for (number, field) in one.calls {
                let field = *numbers.entry(field).or_insert_with_key(|field| {
                    let functions = field.places.iter().filter_map(|place| stored.get(place));
                    let functions: BTreeSet<Place> = functions.flatten().copied().collect();
                    found.fields.push(CalledField {
                        name: through(known, field),
                        functions: functions.into_iter().collect(),
                    });
                    found.fields.len() - 1
                });
                found.calls.insert((file, number), field);
            }
        }
        found
    }

    /// The field that a use calls.
    pub fn called(&self, project: &Project, file: FileId, used: &Used) -> Option<&CalledField> {
        let uses = project.file(file).uses();
        let number = uses.binary_search_by_key(&used.start(), Used::start).ok()?;
        let field = self.calls.get(&(file, number as u32))?;
        Some(&self.fields[*field])
    }

    /// Each call: the file, the number of the use, and the field.
    pub fn calls(&self) -> impl Iterator<Item = (FileId, u32, &CalledField)> {
        let calls = self.calls.iter();
        calls.map(|(&(file, number), &field)| (file, number, &self.fields[field]))
    }

    /// The calls that can reach one of these functions, in order.
    pub fn calls_to(&self, functions: &HashSet<Place>) -> Vec<(FileId, u32, &CalledField)> {
        let is_there =
            |field: &CalledField| field.functions.iter().any(|one| functions.contains(one));
        let mut found: Vec<_> = self
            .calls()
            .filter(|(_, _, field)| is_there(field))
            .collect();
        found.sort_by_key(|&(file, number, _)| (file, number));
        found
    }
}
