//! Follows the types from file to file, to know which structure `a->b` is about.
//!
//! The project doesn't have the types: the files are read when they are needed. An answer is only as sure as the weakest
//! link on the way: the type of `a`, then the one behind each `typedef`...

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use c_parser::{
    Argument, Base, Block, Derived, Expression, Field, FieldOf, Placed, PlacedIn, Source,
    Structure, Type, Types, UseKind, Written,
};

use crate::kept::Kept;
use crate::system::{InSystem, Places, System};
use crate::words::word_around;
use crate::{FileId, Kind, LinkKind, Place, Project, View};

/// Beyond this, a type is given up: it can be defined by itself in code that is not finished.
const MOST_DEEP: usize = 40;

/// Nearly all the fields need fewer than a hundred steps. Macros inside each other can need millions of them.
const MOST_STEPS: usize = 20_000;

/// Several ways to get the same type, one for each build, can multiply.
const MOST_VALUES: usize = 16;

/// The types of a file, by their offsets.
pub struct FileTypes {
    pub types: Types,
    declared: HashMap<usize, Vec<usize>>,
    structures: HashMap<usize, usize>,
    macros: HashMap<usize, usize>,
}

/// A file of the project, or a header of the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Spot {
    pub is_system: bool,
    pub file: FileId,
}

/// A definition or a declaration, there.
#[derive(Clone, Copy)]
struct Declaration {
    file: Spot,
    place: Place,
}

/// Gives the text of a file, as its project knows it, from its path.
pub type Read<'r> = &'r (dyn Fn(&str) -> Option<Arc<[u8]>> + Sync);

/// The code whose types are followed, with what was already read, for all the threads.
pub struct Typed<'p> {
    pub project: &'p Project,
    /// The headers of the system, when they are known.
    pub system: Option<System<'p>>,
    read: Read<'p>,
    kept: Option<&'p Kept>,
    /// Only when the caller keeps nothing.
    own: Kept,
}

/// Follows the types, for one thread.
pub struct Follower<'k, 'p> {
    known: &'k Typed<'p>,
    views: RefCell<HashMap<Spot, Rc<View<'p>>>>,
    /// The file that is looked at: it is not kept after it.
    own: Option<(Spot, Arc<FileTypes>)>,
    /// See [`Follower::can_be_field`]: the text of this file can change without the others.
    own_parameters: RefCell<HashMap<(usize, usize), bool>>,
    /// How many expressions were followed for this question.
    steps: Cell<usize>,
}

/// Where a name is written: the names of a macro are the ones of its own file, except its parameters.
#[derive(Clone)]
struct Scope {
    file: Spot,
    call: Option<Rc<MacroCall>>,
}

struct MacroCall {
    /// Where the name of the macro is written.
    at: Option<usize>,
    parameters: Vec<Box<str>>,
    arguments: Vec<Argument>,
    /// The one of the arguments.
    scope: Scope,
}

#[derive(Clone)]
struct Value {
    kind: Type,
    scope: Scope,
    sure: LinkKind,
}

/// Where a field is declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FieldPlace {
    pub file: Spot,
    pub at: usize,
}

/// Where the values of an enum are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumPlace {
    pub file: Spot,
    pub range: Range<usize>,
    /// The offsets are in the text that is being typed, and not in the one that the project has.
    pub is_typed: bool,
}

fn contains(text: &[u8], word: &[u8]) -> bool {
    let Some(&first) = word.first() else {
        return true;
    };
    let mut starts = text.iter().enumerate().filter(|(_, byte)| **byte == first);
    starts.any(|(at, _)| text[at..].starts_with(word))
}

impl FileTypes {
    pub fn read(project: &Project, file: FileId, code: &[u8]) -> Self {
        let path = project.file(file).path();
        let source = Source::of_file(path, code);
        Self::new(Types::read(&source, path, project.macros()))
    }

    /// Without what is inside the functions and the lists of values that don't contain a word.
    pub fn read_with(project: &Project, file: FileId, code: &[u8], word: &str) -> Self {
        let has_word = |block: &Block| contains(&code[block.range.clone()], word.as_bytes());
        Self::read_some(project, file, code, has_word)
    }

    /// Without what isn't needed: see [`Types::read_some`].
    pub fn read_some(
        project: &Project,
        file: FileId,
        code: &[u8],
        is_needed: impl Fn(&Block) -> bool,
    ) -> Self {
        let path = project.file(file).path();
        let source = Source::of_file(path, code);
        Self::new(Types::read_some(&source, path, project.macros(), is_needed))
    }

    /// Only what the other files can use.
    fn read_outside(project: &Project, file: FileId, code: &[u8]) -> Self {
        Self::read_some(project, file, code, |_| false)
    }

    pub fn new(types: Types) -> Self {
        let mut declared: HashMap<usize, Vec<usize>> = HashMap::new();
        for (number, one) in types.declared.iter().enumerate() {
            declared.entry(one.at).or_default().push(number);
        }
        let structures = types.structures.iter().enumerate();
        let macros = types.macros.iter().enumerate();
        Self {
            declared,
            structures: structures.map(|(number, one)| (one.at, number)).collect(),
            macros: macros.map(|(number, one)| (one.at, number)).collect(),
            types,
        }
    }

    pub fn kinds(&self, at: usize, name: &str) -> impl Iterator<Item = &Type> {
        let known = self.declared.get(&at).into_iter().flatten();
        let known = known.map(|&number| &self.types.declared[number]);
        // Without a name, it is all that a macro declares.
        let found = known.filter(move |one| name.is_empty() || *one.name == *name);
        found.map(|one| &one.kind)
    }

    /// The macros that are made of a field and of what is inside it, with this field and their offset.
    pub fn macros_of_fields(&self) -> impl Iterator<Item = (&str, usize)> {
        let macros = self
            .types
            .macros
            .iter()
            .filter(|one| one.parameters.is_none());
        macros.filter_map(|one| {
            let mut value = &one.value.value;
            let Expression::Field(..) = value else {
                return None;
            };
            loop {
                match value {
                    Expression::Field(inside, _) | Expression::Target(inside) => value = inside,
                    Expression::Name(name) => return Some((&*name.name, one.at)),
                    _ => return None,
                }
            }
        })
    }

    pub fn structure(&self, at: usize) -> Option<&Structure> {
        Some(&self.types.structures[*self.structures.get(&at)?])
    }
}

impl FileTypes {
    /// The declarations of the field that is declared at an offset, on all the sides of the `#if`s. None when it isn't
    /// one.
    pub fn same_field(&self, at: usize, name: &str) -> Vec<usize> {
        let is_same = |field: &&c_parser::Field| field.name.as_deref() == Some(name);
        let structures = self.types.structures.iter();
        let mut structures = structures.map(|one| {
            let same = one.fields.iter().filter(is_same);
            same.map(|field| field.at).collect::<Vec<_>>()
        });
        structures
            .find(|fields| fields.contains(&at))
            .unwrap_or_default()
    }

    /// `struct a`, or `foo_t` for `typedef struct { } foo_t;`: the structure that has a field.
    pub fn structure_of(&self, at: usize) -> Option<String> {
        let mut structures = self.types.structures.iter();
        let found = structures.find(|one| one.fields.iter().any(|field| field.at == at))?;
        if let Some(name) = &found.name {
            return Some(format!("struct {name}"));
        }
        let is_it = |base: &Base| matches!(base, Base::Structure(own) if *own == found.at);
        let mut declared = self.types.declared.iter();
        let name = declared
            .find(|one| is_it(&one.kind.base))
            .map(|one| one.name.to_string());
        name.or_else(|| {
            // Inside another one, without a name.
            let mut fields = self.types.structures.iter().flat_map(|one| &one.fields);
            let outer = fields.find(|field| is_it(&field.kind.base))?;
            self.structure_of(outer.at)
        })
    }
}

impl<'p> Typed<'p> {
    /// What is `kept` serves for the next questions, as long as the project is the same.
    pub fn new(
        project: &'p Project,
        system: Option<System<'p>>,
        read: Read<'p>,
        kept: Option<&'p Kept>,
    ) -> Self {
        if let Some(kept) = kept {
            kept.shorten();
        }
        Self {
            project,
            system,
            read,
            kept,
            own: Kept::default(),
        }
    }

    /// The same code, for another search.
    pub fn again(&self) -> Self {
        Self::new(self.project, self.system, self.read, self.kept)
    }

    pub(crate) fn kept(&self) -> &Kept {
        self.kept.unwrap_or(&self.own)
    }

    pub fn all_in_system(&self, system: &System, name: &str, kind: UseKind) -> Places {
        self.kept().all_in_system(system, name, kind)
    }

    /// The headers of the system that a file of the project sees.
    pub fn seen_of_system(&self, system: &System, file: FileId) -> Arc<HashSet<FileId>> {
        self.kept().seen_of_system(system, self.project, file)
    }

    /// The project that has a file.
    pub fn project_of(&self, file: Spot) -> &'p Project {
        let system = self.system.filter(|_| file.is_system);
        system.map_or(self.project, |system| system.project)
    }

    pub fn path(&self, file: Spot) -> &'p str {
        self.project_of(file).file(file.file).path()
    }

    /// The name of a field, from its place.
    pub fn word_at(&self, place: &FieldPlace) -> Option<String> {
        let text = self.text(place.file)?;
        let word = word_around(&text, place.at)?;
        Some(String::from_utf8_lossy(&text[word]).into_owned())
    }

    /// The text of a file.
    pub fn text(&self, file: Spot) -> Option<Arc<[u8]>> {
        (self.read)(self.path(file))
    }

    fn read_types(&self, file: Spot) -> Option<Arc<FileTypes>> {
        let code = self.text(file)?;
        Some(Arc::new(FileTypes::read_outside(
            self.project_of(file),
            file.file,
            &code,
        )))
    }

    pub fn file(&self, file: Spot) -> Option<Arc<FileTypes>> {
        self.kept().file(file, || self.read_types(file))
    }
}

/// The ways to use these kinds of things.
fn uses_of(kinds: &[Kind]) -> &'static [UseKind] {
    match kinds {
        [Kind::Struct, ..] => &[UseKind::Struct, UseKind::Union],
        [Kind::Typedef, ..] => &[UseKind::Type],
        [Kind::Enum] => &[UseKind::Enum],
        [Kind::Macro] => &[UseKind::Call],
        _ => &[UseKind::Value],
    }
}

fn in_system(found: &InSystem) -> impl Iterator<Item = (Declaration, LinkKind)> {
    let sure = found.sure();
    let places = found.places.iter().take(MOST_VALUES);
    places.map(move |&(place, _)| {
        let file = Spot {
            is_system: true,
            file: place.file,
        };
        (Declaration { file, place }, sure)
    })
}

/// The name of a type, when an argument is only this.
fn is_name(argument: &Argument) -> Option<&Written> {
    match &argument.kind {
        Some(Type {
            base: Base::Name(name),
            ..
        }) => Some(name),
        _ => None,
    }
}

impl Spot {
    pub fn own(file: FileId) -> Self {
        Self {
            is_system: false,
            file,
        }
    }
}

impl Scope {
    fn of(file: Spot) -> Self {
        Self { file, call: None }
    }

    /// The argument of a macro, and where it is written.
    fn argument(&self, name: &str) -> Option<(&Argument, &Self)> {
        let call = self.call.as_ref()?;
        let number = call.parameters.iter().position(|one| **one == *name)?;
        Some((call.arguments.get(number)?, &call.scope))
    }
}

impl Value {
    /// The same with another type, that this one leads to.
    fn to(&self, kind: Type, scope: Scope, sure: LinkKind) -> Self {
        let mut derived = self.kind.derived.clone();
        derived.extend(&kind.derived);
        Self {
            kind: Type {
                base: kind.base,
                derived,
            },
            scope,
            sure: self.sure.max(sure),
        }
    }
}

impl<'k, 'p> Follower<'k, 'p> {
    pub fn new(known: &'k Typed<'p>, own: Option<(Spot, Arc<FileTypes>)>) -> Self {
        Self {
            known,
            views: RefCell::default(),
            own,
            own_parameters: RefCell::default(),
            steps: Cell::new(0),
        }
    }

    fn types(&self, file: Spot) -> Option<Arc<FileTypes>> {
        match &self.own {
            Some((own, types)) if *own == file => Some(types.clone()),
            _ => self.known.file(file),
        }
    }

    fn is_own(&self, file: Spot) -> bool {
        self.own.as_ref().is_some_and(|(own, _)| *own == file)
    }

    fn is_too_long(&self) -> bool {
        self.steps.set(self.steps.get() + 1);
        self.steps.get() > MOST_STEPS
    }

    /// Where the field at a place can be declared: `of` is from the types of this file.
    pub fn fields(&self, file: Spot, name: &str, of: &FieldOf) -> Vec<(FieldPlace, LinkKind)> {
        self.steps.set(0);
        let Some(types) = self.types(file) else {
            return Vec::new();
        };
        let found = self.field(Some(name), of, &types.types.calls, &Scope::of(file), 0);
        let mut places: Vec<(FieldPlace, LinkKind)> = Vec::new();
        for (file, field, sure) in found {
            let place = FieldPlace { file, at: field.at };
            match places.iter_mut().find(|(known, _)| *known == place) {
                Some((_, known)) => *known = sure.min(*known),
                None => places.push((place, sure)),
            }
        }
        if places.is_empty()
            && let FieldOf::Value(value) = of
        {
            places = self.field_macros(file, name, value);
        }
        places
    }

    /// The field of a value in a list: the second one for `f` in `{ 1, f }`.
    pub fn field_of(&self, file: Spot, placed: &Placed) -> Vec<(FieldPlace, LinkKind)> {
        let number = match &placed.field {
            PlacedIn::Number(number) => *number,
            PlacedIn::Field(field) => {
                return self.fields(file, &field.name, &FieldOf::Value(placed.of.clone()));
            }
        };
        self.steps.set(0);
        let lists = self.values(&placed.of, &Scope::of(file), 0).into_iter();
        let lists = lists.flat_map(|one| self.structures(&one, 0));
        let fields = lists.filter_map(|(file, types, at, sure)| {
            let field = types.structure(at)?.fields.get(number)?;
            field.name.as_ref()?;
            Some((FieldPlace { file, at: field.at }, sure))
        });
        fields.collect()
    }

    /// All the fields that can be written at a place: the ones of `a` after `a->`.
    pub fn all_fields(&self, file: Spot, of: &FieldOf) -> Vec<(Spot, Field, LinkKind)> {
        self.steps.set(0);
        let types = self.types(file);
        let calls = types.as_ref().map(|types| &types.types.calls[..]);
        self.field(None, of, calls.unwrap_or_default(), &Scope::of(file), 0)
    }

    /// The enums that a value can be: `a` in `a.b`.
    pub fn enums(&self, file: Spot, of: &FieldOf) -> Vec<EnumPlace> {
        self.steps.set(0);
        let FieldOf::Value(value) = of else {
            return Vec::new();
        };
        let values = self.values(value, &Scope::of(file), 0).into_iter();
        let values = values.flat_map(|one| self.expanded(one, 0));
        let values = values.filter(|one| one.kind.derived.is_empty());
        let mut found: Vec<EnumPlace> = Vec::new();
        for one in values {
            let file = one.scope.file;
            match &one.kind.base {
                Base::Enum(range) => found.push(EnumPlace {
                    file,
                    range: range.clone(),
                    is_typed: self.is_own(file),
                }),
                Base::Tag(name) => {
                    let links = self.links(name, file, &[Kind::Enum]).into_iter();
                    found.extend(links.map(|(one, _)| EnumPlace {
                        file: one.file,
                        range: self.known.project_of(one.file).declared(one.place).range(),
                        is_typed: false,
                    }));
                }
                _ => {}
            }
        }
        found.dedup();
        found
    }

    /// Some fields are macros: `#define sk_family __sk_common.skc_family`, then `sk->sk_family`.
    fn field_macros(
        &self,
        file: Spot,
        name: &str,
        value: &Expression,
    ) -> Vec<(FieldPlace, LinkKind)> {
        let mut found: Vec<(Declaration, LinkKind)> = Vec::new();
        for inside in self.values(value, &Scope::of(file), 0) {
            for (one, values, sure) in self.macros_inside(&inside, name, file, 0) {
                let is_new = !found
                    .iter()
                    .any(|(known, _)| self.start(*known) == self.start(one));
                if !values.is_empty() && is_new {
                    found.push((one, sure.max(inside.sure)));
                }
            }
        }
        if found.is_empty() {
            found = self.of_system(name, file, &[Kind::Macro], true);
        }
        let places = found.into_iter().map(|(one, sure)| {
            let at = self.start(one);
            (FieldPlace { file: one.file, at }, sure)
        });
        places.collect()
    }

    /// The macros with this name that give something inside a structure, and what they give.
    fn macros_inside(
        &self,
        structure: &Value,
        name: &str,
        file: Spot,
        depth: usize,
    ) -> Vec<(Declaration, Vec<Value>, LinkKind)> {
        if depth > MOST_DEEP || self.is_too_long() {
            return Vec::new();
        }
        let name = Written {
            name: name.into(),
            at: None,
            declared: Vec::new(),
        };
        let macros = self.macros_named(&name, file).into_iter();
        let found = macros.filter_map(|(one, sure)| {
            let (value, _) = self.macro_value(one, None, &Scope::of(file))?;
            let values = self.inside(structure, &value.value, one.file, depth + 1);
            Some((one, values, sure))
        });
        found.collect()
    }

    /// What `a.b` is, when `a` is a field of a structure.
    fn inside(&self, structure: &Value, path: &Expression, file: Spot, depth: usize) -> Vec<Value> {
        match path {
            Expression::Name(name) => self.member(structure, &name.name, file, depth),
            Expression::Field(first, name) => {
                let first = self.inside(structure, first, file, depth).into_iter();
                first
                    .flat_map(|one| self.member(&one, name, file, depth))
                    .collect()
            }
            Expression::Target(first) => {
                let first = self.inside(structure, first, file, depth);
                self.targets(first, depth + 1)
            }
            _ => Vec::new(),
        }
    }

    /// The types of a field of a structure. It can be a macro.
    fn member(&self, structure: &Value, name: &str, file: Spot, depth: usize) -> Vec<Value> {
        let fields = self.fields_named(structure, Some(name), depth).into_iter();
        let fields: Vec<Value> = fields
            .map(|(file, field, sure)| Value {
                kind: field.kind,
                scope: Scope::of(file),
                sure,
            })
            .collect();
        if !fields.is_empty() {
            return fields;
        }
        let macros = self.macros_inside(structure, name, file, depth).into_iter();
        macros.flat_map(|(_, values, _)| values).collect()
    }

    fn field(
        &self,
        name: Option<&str>,
        of: &FieldOf,
        calls: &[Expression],
        scope: &Scope,
        depth: usize,
    ) -> Vec<(Spot, Field, LinkKind)> {
        if depth > MOST_DEEP {
            return Vec::new();
        }
        let (call, number) = match of {
            FieldOf::Value(value) => {
                let values = self.values(value, scope, depth + 1);
                let found = values
                    .iter()
                    .flat_map(|one| self.fields_named(one, name, depth + 1));
                return found.collect();
            }
            FieldOf::Argument(call, number) => (&calls[*call], *number),
        };
        // What the macro does with this argument.
        let Expression::Call(function, arguments) = call else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (types, number_of_macro, inside, sure) in self.macros(function, arguments, scope) {
            let one = &types.types.macros[number_of_macro];
            let parameter = one.parameters.as_ref().and_then(|list| list.get(number));
            let Some(parameter) = parameter else {
                continue;
            };
            if !self.can_be_field(inside.file, &types, number_of_macro, number) {
                continue;
            }
            for (_, of) in one.fields.iter().filter(|(field, _)| field == parameter) {
                let fields = self.field(name, of, &one.calls, &inside, depth + 1);
                found.extend(
                    fields
                        .into_iter()
                        .map(|(file, field, own)| (file, field, own.max(sure))),
                );
            }
        }
        found
    }

    /// Whether a macro uses a parameter as the name of a field, itself or in another macro. In Linux, `readl(a)` is made
    /// of macros that have a definition for each processor: following all of them each time would take minutes.
    fn can_be_field(&self, file: Spot, types: &FileTypes, number: usize, parameter: usize) -> bool {
        let one = &types.types.macros[number];
        let is_own = self.is_own(file);
        let (own, shared) = ((one.at, parameter), (file, one.at, parameter));
        let known = if is_own {
            self.own_parameters.borrow().get(&own).copied()
        } else {
            self.known.kept().can_be_field(shared)
        };
        if let Some(known) = known {
            return known;
        }
        let set = |is_field: bool| {
            if is_own {
                self.own_parameters.borrow_mut().insert(own, is_field);
            } else {
                self.known.kept().set_can_be_field(shared, is_field);
            }
        };
        // It can use itself.
        set(false);
        let name = one.parameters.as_ref().and_then(|list| list.get(parameter));
        let mut uses = one.fields.iter().filter(|(field, _)| Some(field) == name);
        let found = uses.any(|(_, of)| match of {
            FieldOf::Value(_) => true,
            FieldOf::Argument(call, number) => {
                let Expression::Call(function, _) = &one.calls[*call] else {
                    return false;
                };
                let Expression::Name(function) = &**function else {
                    return false;
                };
                let is_parameter = one
                    .parameters
                    .iter()
                    .flatten()
                    .any(|name| *name == function.name);
                is_parameter
                    || self
                        .macros_named(function, file)
                        .into_iter()
                        .any(|(found, _)| {
                            let types = self.types(found.file);
                            types.is_some_and(|types| {
                                let inside = types.macros.get(&self.start(found));
                                inside.is_some_and(|&inside| {
                                    self.can_be_field(found.file, &types, inside, *number)
                                })
                            })
                        })
            }
        });
        set(found);
        found
    }

    fn macros_named(&self, name: &Written, file: Spot) -> Vec<(Declaration, LinkKind)> {
        self.links(name, file, &[Kind::Macro])
    }

    /// The macros that a call can be, each with the scope of what it contains.
    fn macros(
        &self,
        function: &Expression,
        arguments: &[Argument],
        scope: &Scope,
    ) -> Vec<(Arc<FileTypes>, usize, Scope, LinkKind)> {
        let Expression::Name(name) = function else {
            return Vec::new();
        };
        if !name.declared.is_empty() || scope.argument(&name.name).is_some() {
            return Vec::new();
        }
        let links = self.macros_named(name, scope.file).into_iter();
        let found = links.filter_map(|(found, sure)| {
            let types = self.types(found.file)?;
            let number = *types.macros.get(&self.start(found))?;
            let parameters = types.types.macros[number].parameters.clone()?;
            let call = MacroCall {
                at: name.at,
                parameters,
                arguments: arguments.to_vec(),
                scope: scope.clone(),
            };
            let inside = Scope {
                file: found.file,
                call: Some(Rc::new(call)),
            };
            Some((types, number, inside, sure))
        });
        found.collect()
    }

    fn kind(&self, one: Declaration) -> Kind {
        self.known.project_of(one.file).declared(one.place).kind
    }

    fn start(&self, one: Declaration) -> usize {
        self.known.project_of(one.file).declared(one.place).start()
    }

    fn view(&self, file: Spot) -> Rc<View<'p>> {
        let mut views = self.views.borrow_mut();
        let view = views.entry(file);
        let project = self.known.project_of(file);
        view.or_insert_with(|| Rc::new(View::new(project, file.file)))
            .clone()
    }

    /// What a name that isn't local can be, among these kinds of things.
    fn links(&self, name: &Written, file: Spot, kinds: &[Kind]) -> Vec<(Declaration, LinkKind)> {
        let project = self.known.project_of(file);
        let is_right = |place: &Place| kinds.contains(&project.declared(*place).kind);
        let there = |place: Place| Declaration {
            file: Spot {
                file: place.file,
                ..file
            },
            place,
        };
        if let Some(at) = name.at {
            let view = self.view(file);
            let uses = view.file().uses();
            let first = uses.partition_point(|used| used.start() < at);
            let here = uses[first..].iter().take_while(|used| used.start() == at);
            let mut here = here.filter(|used| project.name(used.name()) == &*name.name);
            // While the file is being changed, the project can have an older text.
            let anywhere = || {
                let id = project.find_name(&name.name)?;
                let mut ways = uses_of(kinds).iter();
                let links = ways.find_map(|&kind| {
                    let links = view.links_to(id, kind);
                    let is_there = !links.list.is_empty() || !links.declared.is_empty();
                    is_there.then_some(links)
                });
                links.map(Rc::new)
            };
            let links = here.find_map(|used| view.links(used));
            if let Some(links) = links.or_else(anywhere) {
                let list = links.list.iter().map(|link| link.place);
                let mut places: Vec<Place> = list.filter(is_right).collect();
                let mut system = uses_of(kinds).iter().filter_map(|&kind| {
                    let is_right = |kind: Kind| kinds.contains(&kind);
                    let known = self.known;
                    known.beside(file, &name.name, kind, &links, is_right)
                });
                if let Some(system) = system.next().filter(|_| !file.is_system) {
                    places.retain(|place| !system.hidden.contains(place));
                    let own = places.into_iter();
                    let own = own.map(|place| (there(place), (links.kind)));
                    return own.chain(in_system(&system)).take(MOST_VALUES).collect();
                }
                if places.is_empty() {
                    places.extend(links.declared.iter().copied().filter(is_right));
                }
                let sure = match links.kind {
                    LinkKind::Outside => LinkKind::Certain,
                    sure => sure,
                };
                places.truncate(MOST_VALUES);
                return places
                    .into_iter()
                    .map(|place| (there(place), sure))
                    .collect();
            }
        }
        // It comes from the definition of a macro: only its name is known.
        let id = project.find_name(&name.name);
        let places = id.map(|id| project.declared_as(id)).unwrap_or_default();
        let mut places: Vec<Place> = places.iter().copied().filter(is_right).collect();
        if places.is_empty() {
            return self.of_system(&name.name, file, kinds, false);
        }
        if places
            .iter()
            .any(|&place| project.declared(place).is_defined())
        {
            places.retain(|&place| project.declared(place).is_defined());
        }
        let own = places
            .iter()
            .copied()
            .filter(|place| place.file == file.file);
        let own: Vec<Place> = own.collect();
        if !own.is_empty() {
            places = own;
        }
        let sure = if places.len() < 2 {
            LinkKind::Certain
        } else {
            LinkKind::CantTell
        };
        places.truncate(MOST_VALUES);
        places
            .into_iter()
            .map(|place| (there(place), sure))
            .collect()
    }

    /// The same in the headers of the system, for a name of the project.
    fn of_system(
        &self,
        name: &str,
        file: Spot,
        kinds: &[Kind],
        only_seen: bool,
    ) -> Vec<(Declaration, LinkKind)> {
        if file.is_system {
            return Vec::new();
        }
        let is_right = |kind: Kind| kinds.contains(&kind);
        let found = uses_of(kinds).iter();
        let found = found.map(|&kind| self.known.in_system(file, name, kind, is_right));
        let mut found = found.filter(|found| found.is_seen || !only_seen);
        let found = found.find(|found| !found.places.is_empty());
        found
            .map(|found| in_system(&found).collect())
            .unwrap_or_default()
    }

    /// The types that a global name has where it is declared.
    fn declared(&self, found: Vec<(Declaration, LinkKind)>) -> Vec<Value> {
        let found = found.into_iter().flat_map(|(one, sure)| {
            let name = self.known.project_of(one.file).name_of(one.place);
            let types = self.types(one.file);
            let mut kinds: Vec<Type> = match &types {
                Some(types) => types.kinds(self.start(one), name).cloned().collect(),
                None => Vec::new(),
            };
            // While a file is being typed, only the text before the cursor is there: a function can be announced in it,
            // and defined after it.
            if kinds.is_empty() && self.is_own(one.file) {
                let declared = types.iter().flat_map(|types| &types.types.declared);
                let mut same = declared.filter(|other| *other.name == *name);
                kinds.extend(same.next().map(|other| other.kind.clone()));
            }
            let scope = Scope::of(one.file);
            kinds.into_iter().map(move |kind| Value {
                kind,
                scope: scope.clone(),
                sure,
            })
        });
        found.collect()
    }

    /// The types that a local name has. Several when each side of an `#if` declares it.
    fn local(&self, name: &Written, file: Spot) -> Vec<Value> {
        let Some(types) = self.types(file) else {
            return Vec::new();
        };
        let kinds = name
            .declared
            .iter()
            .flat_map(|&at| types.kinds(at, &name.name));
        let kinds: Vec<_> = kinds.cloned().collect();
        let sure = if kinds.len() < 2 {
            LinkKind::Certain
        } else {
            LinkKind::DependsOnBuild
        };
        let values = kinds.into_iter().map(|kind| Value {
            kind,
            scope: Scope::of(file),
            sure,
        });
        values.collect()
    }

    /// The types that an expression can have.
    fn values(&self, value: &Expression, scope: &Scope, depth: usize) -> Vec<Value> {
        if depth > MOST_DEEP || self.is_too_long() {
            return Vec::new();
        }
        let next = depth + 1;
        let mut found = match value {
            Expression::Unknown => Vec::new(),
            Expression::Name(name) => self.of_name(name, scope, next),
            Expression::Typed(kind) => vec![Value {
                kind: kind.clone(),
                scope: scope.clone(),
                sure: LinkKind::Certain,
            }],
            Expression::Field(inside, name) => {
                let inside = self.values(inside, scope, next).into_iter();
                inside
                    .flat_map(|one| self.member(&one, name, scope.file, next))
                    .collect()
            }
            Expression::Target(inside) => self.targets(self.values(inside, scope, next), next),
            Expression::Address(inside) => {
                let mut found = self.values(inside, scope, next);
                for one in &mut found {
                    one.kind.derived.insert(0, Derived::Pointer);
                }
                found
            }
            Expression::Call(function, arguments) => self.called(function, arguments, scope, next),
            Expression::Element(inside, number) => {
                let inside = self.values(inside, scope, next);
                let inside = inside.into_iter().flat_map(|one| self.expanded(one, next));
                let elements = inside.flat_map(|mut one| {
                    if !one.kind.derived.is_empty() {
                        one.kind.derived.remove(0);
                        return vec![one];
                    }
                    let fields = self.structures(&one, next).into_iter();
                    let fields = fields.filter_map(|(file, types, at, sure)| {
                        let field = types.structure(at)?.fields.get(*number)?;
                        Some(Value {
                            kind: field.kind.clone(),
                            scope: Scope::of(file),
                            sure,
                        })
                    });
                    fields.collect()
                });
                elements.collect()
            }
        };
        found.truncate(MOST_VALUES);
        found
    }

    /// `*a`
    fn targets(&self, inside: Vec<Value>, depth: usize) -> Vec<Value> {
        let inside = inside.into_iter().flat_map(|one| self.expanded(one, depth));
        let targets = inside.filter_map(|mut one| {
            // `(*f)(a)` is `f(a)`.
            if *one.kind.derived.first()? != Derived::Function {
                one.kind.derived.remove(0);
            }
            Some(one)
        });
        targets.collect()
    }

    fn of_name(&self, name: &Written, scope: &Scope, depth: usize) -> Vec<Value> {
        if let Some((argument, scope)) = scope.argument(&name.name) {
            return self.values(&argument.value, scope, depth);
        }
        if !name.declared.is_empty() {
            return self.local(name, scope.file);
        }
        let kinds = [Kind::Variable, Kind::Function, Kind::Macro];
        let links = self.links(name, scope.file, &kinds);
        let is_macro = |(one, _): &(Declaration, LinkKind)| self.kind(*one) == Kind::Macro;
        let (macros, others): (Vec<_>, Vec<_>) = links.into_iter().partition(is_macro);
        let mut found = self.declared(others);
        if found.is_empty() && macros.is_empty() {
            return self.of_caller(name, scope);
        }
        // `#define current get_current()`
        for (place, sure) in macros {
            let Some((value, scope)) = self.macro_value(place, name.at, scope) else {
                continue;
            };
            let values = self.values(&value.value, &scope, depth).into_iter();
            found.extend(values.map(|one| Value {
                sure: one.sure.max(sure),
                ..one
            }));
        }
        found
    }

    /// What a macro without parameters becomes.
    fn macro_value(
        &self,
        found: Declaration,
        at: Option<usize>,
        scope: &Scope,
    ) -> Option<(Argument, Scope)> {
        let types = self.types(found.file)?;
        let one = &types.types.macros[*types.macros.get(&self.start(found))?];
        let call = MacroCall {
            at,
            parameters: Vec::new(),
            arguments: Vec::new(),
            scope: scope.clone(),
        };
        let inside = Scope {
            file: found.file,
            call: Some(Rc::new(call)),
        };
        one.parameters
            .is_none()
            .then(|| (one.value.clone(), inside))
    }

    /// Some macros use a variable of the function that contains them, without having it in their arguments. It is probably
    /// the last one that has this name before the macro.
    fn of_caller(&self, name: &Written, scope: &Scope) -> Vec<Value> {
        let mut call = scope.call.as_ref();
        // The macro that is written in the function.
        while let Some(outer) = call.and_then(|call| call.scope.call.as_ref()) {
            call = Some(outer);
        }
        let place = call.and_then(|call| Some((call.at?, call.scope.file)));
        let Some((at, file)) = place else {
            return Vec::new();
        };
        let Some(types) = self.types(file) else {
            return Vec::new();
        };
        let declared = types.types.declared.iter();
        let before = declared.filter(|one| one.at < at && one.name == name.name);
        let last = before.max_by_key(|one| one.at);
        let value = last.map(|one| Value {
            kind: one.kind.clone(),
            scope: Scope::of(file),
            sure: LinkKind::CantTell,
        });
        value.into_iter().collect()
    }

    fn called(
        &self,
        function: &Expression,
        arguments: &[Argument],
        scope: &Scope,
        depth: usize,
    ) -> Vec<Value> {
        let mut found = Vec::new();
        for (types, number, inside, sure) in self.macros(function, arguments, scope) {
            let value = &types.types.macros[number].value.value;
            let values = self.values(value, &inside, depth).into_iter();
            found.extend(values.map(|one| Value {
                sure: one.sure.max(sure),
                ..one
            }));
        }
        let values = self.values(function, scope, depth).into_iter();
        let values = values.flat_map(|one| self.expanded(one, depth));
        found.extend(values.filter_map(|mut one| {
            let count = match one.kind.derived[..] {
                [Derived::Function, ..] => 1,
                [Derived::Pointer, Derived::Function, ..] => 2,
                [Derived::Pointer] => {
                    // `typedef int foo_t(void); foo_t *f;`
                    one.kind.derived.clear();
                    let mut inside = self.expanded(one, depth).into_iter();
                    one =
                        inside.find(|one| one.kind.derived.first() == Some(&Derived::Function))?;
                    1
                }
                _ => return None,
            };
            one.kind.derived.drain(..count);
            Some(one)
        }));
        found
    }

    /// Whether a type can be the one of a function, or of a pointer to one. The name of a type that isn't found can be anything.
    pub fn can_be_function(&self, file: Spot, kind: &Type) -> bool {
        self.steps.set(0);
        let value = Value {
            kind: kind.clone(),
            scope: Scope::of(file),
            sure: LinkKind::Certain,
        };
        self.leads_to_function(value, 0)
    }

    /// `typedef run_t *run_p;`: what is around each name counts too.
    fn leads_to_function(&self, mut value: Value, depth: usize) -> bool {
        if value.kind.derived.contains(&Derived::Function) {
            return true;
        }
        if !matches!(value.kind.base, Base::Name(_) | Base::Of(_)) {
            return false;
        }
        if depth > MOST_DEEP {
            return true;
        }
        value.kind.derived.clear();
        let found = self.expanded(value, depth);
        let mut all = found.iter();
        found.is_empty() || all.any(|one| self.leads_to_function(one.clone(), depth + 1))
    }

    /// Goes through `typedef` and `typeof`, until something is around the type, or it is a structure.
    fn expanded(&self, value: Value, depth: usize) -> Vec<Value> {
        if !value.kind.derived.is_empty() || depth > MOST_DEEP {
            return vec![value];
        }
        let next: Vec<Value> = match &value.kind.base {
            Base::Other | Base::Structure(_) | Base::Tag(_) | Base::Enum(_) => return vec![value],
            Base::Of(inside) => {
                let values = self.values(inside, &value.scope, depth + 1).into_iter();
                values
                    .map(|one| value.to(one.kind, one.scope, one.sure))
                    .collect()
            }
            Base::Name(name) => {
                if let Some((argument, scope)) = value.scope.argument(&name.name) {
                    let kind = argument.kind.clone();
                    kind.map(|kind| value.to(kind, scope.clone(), LinkKind::Certain))
                        .into_iter()
                        .collect()
                } else if name.declared.is_empty() {
                    let kinds = [Kind::Typedef, Kind::Macro];
                    let links = self.links(name, value.scope.file, &kinds);
                    // `#define foo_t struct foo`
                    let macros = links.iter().filter_map(|&(place, sure)| {
                        let (argument, scope) = self.macro_value(place, name.at, &value.scope)?;
                        Some(value.to(argument.kind?, scope, sure))
                    });
                    let macros: Vec<_> = macros.collect();
                    let types = self.declared(links).into_iter();
                    let types = types.map(|one| value.to(one.kind, one.scope, one.sure));
                    macros.into_iter().chain(types).collect()
                } else {
                    let types = self.local(name, value.scope.file).into_iter();
                    types
                        .map(|one| value.to(one.kind, one.scope, one.sure))
                        .collect()
                }
            }
        };
        let next = next.into_iter().take(MOST_VALUES);
        next.flat_map(|one| self.expanded(one, depth + 1)).collect()
    }

    /// The structures that a type is: their file, its types, and the offset of each one.
    fn structures(
        &self,
        value: &Value,
        depth: usize,
    ) -> Vec<(Spot, Arc<FileTypes>, usize, LinkKind)> {
        let mut found = Vec::new();
        for one in self.expanded(value.clone(), depth) {
            if !one.kind.derived.is_empty() {
                continue;
            }
            let file = one.scope.file;
            let places: Vec<(Spot, usize, LinkKind)> = match &one.kind.base {
                Base::Structure(at) => vec![(file, *at, one.sure)],
                Base::Tag(name) => {
                    // `struct type`, when `type` is a parameter.
                    let given = one.scope.argument(&name.name);
                    match given {
                        Some((argument, scope)) if let Some(name) = is_name(argument) => {
                            self.tags(name, scope.file, one.sure, depth)
                        }
                        _ => self.tags(name, file, one.sure, depth),
                    }
                }
                _ => Vec::new(),
            };
            for (file, at, sure) in places {
                if let Some(types) = self.types(file) {
                    found.push((file, types, at, sure));
                }
            }
        }
        found
    }

    fn tags(
        &self,
        name: &Written,
        file: Spot,
        sure: LinkKind,
        depth: usize,
    ) -> Vec<(Spot, usize, LinkKind)> {
        if !name.declared.is_empty() {
            let places = name.declared.iter();
            return places.map(|&at| (file, at, sure)).collect();
        }
        let links = self.links(name, file, &[Kind::Struct, Kind::Union]);
        if links.is_empty() && depth < MOST_DEEP {
            // `#define redis_stat stat`, then `struct redis_stat`.
            let macros = self.links(name, file, &[Kind::Macro]).into_iter();
            let found = macros.filter_map(|(one, own)| {
                let (value, _) = self.macro_value(one, None, &Scope::of(file))?;
                let name = Written {
                    // There, the linker doesn't know that it is a tag.
                    at: Some(usize::MAX),
                    ..is_name(&value)?.clone()
                };
                Some(self.tags(&name, one.file, own.max(sure), depth + 1))
            });
            return found.flatten().collect();
        }
        let places = links.into_iter().map(|(one, own)| {
            let mut start = self.start(one);
            if self.is_own(one.file)
                && let Some(types) = self.types(one.file)
                && types.structure(start).is_none()
            {
                // As for the functions.
                let mut all = types.types.structures.iter();
                let same = all.find(|other| other.name.as_deref() == Some(&*name.name));
                start = same.map_or(start, |other| other.at);
            }
            (one.file, start, own.max(sure))
        });
        places.collect()
    }

    /// The fields with this name, or all of them, in the structures without a name inside it too.
    fn fields_named(
        &self,
        value: &Value,
        name: Option<&str>,
        depth: usize,
    ) -> Vec<(Spot, Field, LinkKind)> {
        if depth > MOST_DEEP {
            return Vec::new();
        }
        let mut found = Vec::new();
        for (file, types, at, sure) in self.structures(value, depth) {
            let Some(structure) = types.structure(at) else {
                continue;
            };
            for field in &structure.fields {
                match &field.name {
                    Some(own) if name.is_none_or(|name| **own == *name) => {
                        found.push((file, field.clone(), sure));
                    }
                    Some(_) => {}
                    None => {
                        let inside = Value {
                            kind: field.kind.clone(),
                            scope: Scope::of(file),
                            sure,
                        };
                        found.extend(self.fields_named(&inside, name, depth + 1));
                    }
                }
            }
        }
        found
    }
}
