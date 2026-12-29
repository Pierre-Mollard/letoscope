//! All the calls through a pointer of a project: each file is read once, then what each one says is followed.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::{Arc, Mutex};

use c_parser::{Source, Token, UseKind};

use super::variables::{given_to_variables, values_after};
use super::{Looked, StoredIn, Value, Variable, is_called, through, with_includers};
use crate::arguments::{Parameter, names_given, parameters};
use crate::types::{FieldPlace, FileTypes, Spot, Typed};
use crate::{FileId, Kind, NameId, Place, Project, Used, View};

/// The names that matter, to read only what can say something.
pub struct CalledNames {
    /// The fields that some code calls, and those where a function is stored.
    fields: HashSet<NameId>,
    /// The macros that were already looked at, and whether they can put an argument in a structure.
    macros: Mutex<HashMap<NameId, bool>>,
}

impl CalledNames {
    /// Whether a macro can put an argument in a structure, from the places where it is defined.
    fn can_store(&self, project: &Project, places: &[Place]) -> bool {
        let Some(&first) = places.first() else {
            return false;
        };
        let name = project.declared(first).name();
        let known = self.macros.lock().unwrap().get(&name).copied();
        let known = known.unwrap_or_else(|| {
            let found = project.macros().can_store(project.name(name));
            self.macros.lock().unwrap().insert(name, found);
            found
        });
        // Only the headers are known there.
        let is_source = |place: &Place| project.file(place.file).path().ends_with(".c");
        known || places.iter().any(is_source)
    }

    fn has(&self, project: &Project, name: &[u8]) -> bool {
        let name = std::str::from_utf8(name).ok();
        let name = name.and_then(|name| project.find_name(name));
        name.is_some_and(|name| self.fields.contains(&name))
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
        Self {
            fields: called.map(Used::name).chain(stored).collect(),
            macros: Mutex::default(),
        }
    }
}

/// Something that can have a function.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Slot {
    Field(StoredIn),
    Variable(Variable),
}

/// What a file says of the calls through a pointer: the first step of [`PointerLinks`].
#[derive(Debug, Default)]
pub struct FilePointers {
    /// The number of each use that calls something else than a function, and what it calls.
    calls: Vec<(u32, Slot)>,
    /// The functions that are stored or given somewhere.
    stored: Vec<(Place, Slot)>,
    /// `a->run = b->run`, or `start(run)`: from the second one, to the first one.
    flows: Vec<(Slot, Slot)>,
}

/// A function of a file.
struct Function {
    place: Place,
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
            id,
            uses: project.file(id).uses(),
            functions: functions(project, id, &text),
            view: View::new(project, id),
            text: &text,
            names: called,
            locals: HashSet::new(),
            fields: HashMap::new(),
            gone: HashSet::new(),
            found: Self::default(),
        };
        reading.variables();
        reading.arguments();
        let left = reading.left();
        if left.is_empty() && reading.fields.is_empty() && !reading.has_fields() {
            return reading.found;
        }
        let types = FileTypes::read(project, id, &text);
        let types = with_includers(known, id, &text, types);
        let looked = Looked::new(known, id, text.clone(), types);
        reading.fields(&looked);
        for (number, functions) in left {
            let mut fields = BTreeSet::new();
            looked.stored_with(number, &mut fields);
            for function in functions {
                let fields = fields.iter().cloned();
                let fields = fields.map(|field| (function, Slot::Field(field)));
                reading.found.stored.extend(fields);
            }
        }
        reading.found
    }

    /// The calls through a pointer: the number of each use.
    pub fn calls(&self) -> impl Iterator<Item = u32> {
        self.calls.iter().map(|(number, _)| *number)
    }
}

/// The functions that a file defines, in order.
fn functions(project: &Project, file: FileId, text: &[u8]) -> Vec<Function> {
    let all = project.places(file).filter_map(|place| {
        let one = project.declared(place);
        let is_there = one.kind == Kind::Function && one.is_defined();
        let signature = text.get(one.word().end..one.range().end);
        Some(Function {
            place,
            range: one.range(),
            parameters: parameters(signature.filter(|_| is_there)?),
        })
    });
    let mut all: Vec<_> = all.collect();
    all.sort_by_key(|one| one.range.start);
    all
}

/// Where a value comes from.
enum From {
    Functions(Vec<Place>),
    Slot(Slot),
    /// `a->run`: only the types say which one it is.
    Field,
}

/// A file that is being read, without its types when they are not needed.
struct Reading<'r, 'p> {
    known: &'r Typed<'p>,
    id: FileId,
    text: &'r [u8],
    uses: &'p [Used],
    functions: Vec<Function>,
    view: View<'p>,
    names: &'r CalledNames,
    /// The variables of the functions that can have a function.
    locals: HashSet<(Place, Box<str>)>,
    /// Where each field that is given or stored goes, from its offset.
    fields: HashMap<usize, Vec<Slot>>,
    /// The numbers of the uses that don't have to be followed any more.
    gone: HashSet<usize>,
    found: FilePointers,
}

impl Reading<'_, '_> {
    fn number_of(&self, start: usize) -> Option<usize> {
        self.uses.binary_search_by_key(&start, Used::start).ok()
    }

    /// What a use refers to: the functions, or the variables outside of them.
    fn places_of(&self, number: usize, kind: Kind) -> Vec<Place> {
        let project = self.known.project;
        let is_it = |place: &Place| project.declared(*place).kind == kind;
        let used = &self.uses[number];
        // Most names are something else, and this is much faster.
        if used.is_local() || !project.declared_as(used.name()).iter().any(is_it) {
            return Vec::new();
        }
        let links = self.view.links(used);
        let places = links.iter().flat_map(|links| &links.list);
        places.map(|link| link.place).filter(is_it).collect()
    }

    /// The function around a place.
    fn around(&self, start: usize) -> Option<&Function> {
        let after = self
            .functions
            .partition_point(|one| one.range.start <= start);
        let own = self.functions[..after].last()?;
        own.range.contains(&start).then_some(own)
    }

    fn word(&self, word: &Range<usize>) -> &str {
        std::str::from_utf8(&self.text[word.clone()]).unwrap_or_default()
    }

    /// The parameter or the variable of a function that is written at a place. A parameter such as `int a` can't be a function.
    fn local(&self, word: &Range<usize>) -> Option<Slot> {
        let own = self.around(word.start)?;
        let name = self.word(word);
        let mut parameters = own.parameters.iter().enumerate();
        let parameter = parameters.find_map(|(number, one)| {
            let one = one.as_ref().filter(|one| *one.name == *name.as_bytes())?;
            Some((number, one.can_be_function))
        });
        match parameter {
            Some((number, true)) => Some(Slot::Variable(Variable::Parameter(own.place, number))),
            Some(_) => None,
            None => Some(Slot::Variable(Variable::Local(own.place, name.into()))),
        }
    }

    /// Whether a local variable got something in this file. The others are not worth being followed.
    fn is_followed(&self, slot: &Slot) -> bool {
        match slot {
            Slot::Variable(Variable::Local(function, name)) => {
                self.locals.contains(&(*function, name.clone()))
            }
            _ => true,
        }
    }

    fn from(&self, value: &Value) -> Option<From> {
        if value.is_field {
            let is_known = self
                .names
                .has(self.known.project, &self.text[value.word.clone()]);
            return is_known.then_some(From::Field);
        }
        if let Some(number) = self.number_of(value.word.start)
            && !self.uses[number].is_local()
        {
            let functions = self.places_of(number, Kind::Function);
            if !functions.is_empty() {
                return Some(From::Functions(functions));
            }
            let mut variables = self.places_of(number, Kind::Variable).into_iter();
            return Some(From::Slot(Slot::Variable(Variable::Global(
                variables.next()?,
            ))));
        }
        let slot = self.local(&value.word)?;
        self.is_followed(&slot).then_some(From::Slot(slot))
    }

    /// Follows a value that goes somewhere.
    fn goes(&mut self, value: &Value, to: &[Slot]) {
        match self.from(value).filter(|_| !to.is_empty()) {
            Some(From::Functions(functions)) => {
                for function in functions {
                    let stored = to.iter().map(|to| (function, to.clone()));
                    self.found.stored.extend(stored);
                }
            }
            Some(From::Slot(from)) => {
                let flows = to.iter().filter(|to| **to != from);
                let flows = flows.map(|to| (from.clone(), to.clone()));
                self.found.flows.extend(flows);
            }
            Some(From::Field) => {
                let known = self.fields.entry(value.word.start).or_default();
                known.extend_from_slice(to);
            }
            None => {}
        }
    }

    /// What the variables get, and those that are called.
    fn variables(&mut self) {
        let all = given_to_variables(self.text);
        let mut left = Vec::new();
        for (word, value, is_list) in all {
            let to = match self.number_of(word.start) {
                Some(number) if !self.uses[number].is_local() => {
                    self.places_of(number, Kind::Variable)
                }
                _ if self.around(word.start).is_none() => self.own_variables(word.start),
                _ => Vec::new(),
            };
            let to: Vec<Slot> = match to.is_empty() {
                true => self.local(&word).into_iter().collect(),
                false => to
                    .into_iter()
                    .map(|one| Slot::Variable(Variable::Global(one)))
                    .collect(),
            };
            left.push((value, to, is_list));
        }
        // `a = f; b = a;`: a variable that gets another one is only worth it when this one is.
        const MOST: usize = 3;
        for _ in 0..MOST {
            let mut later = Vec::new();
            let before = self.locals.len();
            for (value, to, is_list) in left {
                if self.from(&value).is_none() {
                    later.push((value, to, is_list));
                    continue;
                }
                self.goes(&value, &to);
                // The types say if it is the list of a structure.
                if !is_list {
                    self.gone.extend(self.number_of(value.word.start));
                }
                self.locals.extend(to.into_iter().filter_map(|to| match to {
                    Slot::Variable(Variable::Local(function, name)) => Some((function, name)),
                    _ => None,
                }));
            }
            left = later;
            if self.locals.len() == before {
                break;
            }
        }
        for (number, used) in self.uses.iter().enumerate() {
            if !is_called(used) || used.is_in_macro() {
                continue;
            }
            let slot = if used.is_local() {
                let slot = self.local(&used.word());
                slot.filter(|slot| self.is_followed(slot))
            } else {
                // In a big project, a test has a variable `memset`.
                let is_function = !self.places_of(number, Kind::Function).is_empty();
                let variables = self.places_of(number, Kind::Variable).into_iter();
                variables
                    .take(if is_function { 0 } else { 1 })
                    .next()
                    .map(|one| Slot::Variable(Variable::Global(one)))
            };
            self.found
                .calls
                .extend(slot.map(|slot| (number as u32, slot)));
        }
    }

    /// The variables outside of the functions that are declared at this offset.
    fn own_variables(&self, start: usize) -> Vec<Place> {
        let project = self.known.project;
        let own = project.places(self.id).filter(|&place| {
            let one = project.declared(place);
            one.kind == Kind::Variable && one.word().start == start
        });
        own.collect()
    }

    /// What is given to the functions.
    fn arguments(&mut self) {
        let source = Source::new(self.text);
        let mut called: HashMap<usize, Vec<Place>> = HashMap::new();
        for one in names_given(&source, &source.tokens()) {
            let value = Value {
                full: None,
                word: one.start..one.end,
                is_field: one.is_field,
            };
            // Finding the function that is called takes much longer.
            if self.from(&value).is_none() {
                continue;
            }
            let callees = called.entry(one.call).or_insert_with(|| {
                let number = self.uses.binary_search_by_key(&one.call, Used::start);
                number.map_or_else(|_| Vec::new(), |at| self.places_of(at, Kind::Function))
            });
            let callees = callees.iter();
            let callees =
                callees.map(|&place| Slot::Variable(Variable::Parameter(place, one.number)));
            let callees: Vec<Slot> = callees.collect();
            self.goes(&value, &callees);
            // The types say where a macro puts it.
            let is_stored = || {
                let number = self.number_of(one.call);
                let macros = number.map(|number| self.places_of(number, Kind::Macro));
                let known = self.known.project;
                macros.is_some_and(|macros| self.names.can_store(known, &macros))
            };
            if !callees.is_empty() || !is_stored() {
                self.gone.extend(self.number_of(one.start));
            }
        }
    }

    /// The functions that go elsewhere, with the numbers of their uses.
    fn left(&self) -> Vec<(usize, Vec<Place>)> {
        let is_left = |(number, used): &(usize, &Used)| {
            used.kind == UseKind::Value && !used.is_in_macro() && !self.gone.contains(number)
        };
        let left = self.uses.iter().enumerate().filter(is_left);
        let left = left.map(|(number, _)| (number, self.places_of(number, Kind::Function)));
        left.filter(|(_, functions)| !functions.is_empty())
            .collect()
    }

    /// Whether the types say something: a field is called, or something that can be a function is written in one.
    fn has_fields(&self) -> bool {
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
                    && self.names.has(self.known.project, &source.text(part[1]))
            })
        }
    }

    /// The fields that are called, and those that get something else than a function.
    fn fields(&mut self, looked: &Looked) {
        let known = self.known;
        let (types, follower) = looked.read();
        let types = &types.types;
        let field_at = |name: &Token, of| {
            let text = looked.text.get(name.start()..name.end())?;
            let name = std::str::from_utf8(text).ok()?;
            let places = follower.fields(Spot::own(looked.id), name, of).into_iter();
            StoredIn::at(known, places.map(|(place, _)| place).collect())
        };
        // `{ a, handler }`, where `handler` is a variable.
        for placed in &types.placed {
            let word = placed.name.start()..placed.name.end();
            let is_function = self.number_of(word.start).is_some();
            let slot = self
                .local(&word)
                .filter(|slot| !is_function && self.is_followed(slot));
            if let Some(slot) = slot {
                let places = follower.field_of(Spot::own(looked.id), placed).into_iter();
                let field = StoredIn::at(known, places.map(|(place, _)| place).collect());
                let field = field.map(|field| (slot, Slot::Field(field)));
                self.found.flows.extend(field);
            }
        }
        // First where the fields go, as one of them can be stored in another one.
        for used in &types.fields {
            let end = used.name.end();
            let after = self.text[end..].trim_ascii_start();
            if !after.starts_with(b"=") || after.starts_with(b"==") {
                continue;
            }
            let own = &self.text[used.name.start()..end];
            let is_known = self.names.has(known.project, own);
            let values = values_after(self.text, end).into_iter().filter(|value| {
                // The linker knows the place of `a->run = f`.
                let number = self.number_of(value.word.start);
                let is_there = number.is_some_and(|number| {
                    let content = known.project.file(self.id);
                    content.field_of(number as u32).is_some()
                });
                let is_worth = is_known
                    || value.is_field
                        && self
                            .names
                            .has(known.project, &self.text[value.word.clone()]);
                !is_there && is_worth && self.from(value).is_some()
            });
            let values: Vec<Value> = values.collect();
            if values.is_empty() {
                continue;
            }
            let Some(field) = field_at(&used.name, &used.of) else {
                continue;
            };
            for value in values {
                self.goes(&value, &[Slot::Field(field.clone())]);
            }
        }
        for used in &types.fields {
            let start = used.name.start();
            let number = self.number_of(start);
            let is_call = |&at: &usize| self.uses[at].kind == UseKind::FieldCall;
            let number = number.filter(is_call);
            let to = self.fields.remove(&start).unwrap_or_default();
            if number.is_none() && to.is_empty() {
                continue;
            }
            let Some(field) = field_at(&used.name, &used.of) else {
                continue;
            };
            if !to.is_empty() && field.can_be_function(known) {
                let flows = to.into_iter();
                let flows = flows.map(|to| (Slot::Field(field.clone()), to));
                self.found.flows.extend(flows);
            }
            let call = number.map(|number| (number as u32, Slot::Field(field)));
            self.found.calls.extend(call);
        }
    }
}

/// All the calls through a pointer of a project, and the functions that each one can reach.
#[derive(Debug, Default)]
pub struct PointerLinks {
    pointers: Vec<CalledPointer>,
    /// The number of the pointer that each use calls.
    calls: HashMap<(FileId, u32), usize>,
}

/// A field or a variable that is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalledPointer {
    /// `file_operations.read`, or the name of the variable.
    pub name: Arc<str>,
    /// Those that it can have.
    pub functions: Vec<Place>,
}

/// A field that several structures can have at different places is one node for each of them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Node {
    Field(FieldPlace),
    Other(Slot),
}

/// The numbers of the nodes.
#[derive(Default)]
struct Nodes(HashMap<Node, usize>);

impl Nodes {
    fn of(&mut self, slot: &Slot) -> Vec<usize> {
        let mut number = |node: Node| {
            let next = self.0.len();
            *self.0.entry(node).or_insert(next)
        };
        match slot {
            Slot::Field(field) => {
                let places = field.places.iter();
                places.map(|&place| number(Node::Field(place))).collect()
            }
            other => vec![number(Node::Other(other.clone()))],
        }
    }
}

impl PointerLinks {
    pub fn new(known: &Typed, files: Vec<(FileId, FilePointers)>) -> Self {
        let mut nodes = Nodes::default();
        let mut stored: Vec<(usize, Place)> = Vec::new();
        let mut flows: HashMap<usize, HashSet<usize>> = HashMap::new();
        for (_, file) in &files {
            for (function, slot) in &file.stored {
                stored.extend(nodes.of(slot).into_iter().map(|node| (node, *function)));
            }
            for (from, to) in &file.flows {
                let to = nodes.of(to);
                for from in nodes.of(from) {
                    flows.entry(from).or_default().extend(&to);
                }
            }
        }
        // What is given can be given again.
        let mut functions: HashMap<usize, BTreeSet<Place>> = HashMap::new();
        for (node, function) in stored {
            functions.entry(node).or_default().insert(function);
        }
        let mut left: VecDeque<usize> = functions.keys().copied().collect();
        let mut is_left: HashSet<usize> = left.iter().copied().collect();
        while let Some(from) = left.pop_front() {
            is_left.remove(&from);
            let Some(to) = flows.get(&from) else {
                continue;
            };
            let own = functions[&from].clone();
            for &to in to {
                let all = functions.entry(to).or_default();
                let count = all.len();
                all.extend(&own);
                if all.len() > count && is_left.insert(to) {
                    left.push_back(to);
                }
            }
        }
        let mut numbers: HashMap<Slot, usize> = HashMap::new();
        let mut found = Self::default();
        for (file, one) in files {
            for (number, slot) in one.calls {
                let pointer = *numbers.entry(slot).or_insert_with_key(|slot| {
                    let own = nodes.of(slot).into_iter();
                    let own = own.filter_map(|node| functions.get(&node));
                    let own: BTreeSet<Place> = own.flatten().copied().collect();
                    let name = match slot {
                        Slot::Field(field) => through(known, field),
                        _ => {
                            let used = &known.project.file(file).uses()[number as usize];
                            known.project.name(used.name()).into()
                        }
                    };
                    found.pointers.push(CalledPointer {
                        name,
                        functions: own.into_iter().collect(),
                    });
                    found.pointers.len() - 1
                });
                found.calls.insert((file, number), pointer);
            }
        }
        found
    }

    /// The field or the variable that a use calls.
    pub fn called(&self, project: &Project, file: FileId, used: &Used) -> Option<&CalledPointer> {
        let uses = project.file(file).uses();
        let number = uses.binary_search_by_key(&used.start(), Used::start).ok()?;
        let pointer = self.calls.get(&(file, number as u32))?;
        Some(&self.pointers[*pointer])
    }

    /// Each call: the file, the number of the use, and what is called.
    pub fn calls(&self) -> impl Iterator<Item = (FileId, u32, &CalledPointer)> {
        let calls = self.calls.iter();
        calls.map(|(&(file, number), &pointer)| (file, number, &self.pointers[pointer]))
    }

    /// The calls that can reach one of these functions, in order.
    pub fn calls_to(&self, functions: &HashSet<Place>) -> Vec<(FileId, u32, &CalledPointer)> {
        let is_there =
            |one: &CalledPointer| one.functions.iter().any(|one| functions.contains(one));
        let mut found: Vec<_> = self.calls().filter(|(_, _, one)| is_there(one)).collect();
        found.sort_by_key(|&(file, number, _)| (file, number));
        found
    }
}
