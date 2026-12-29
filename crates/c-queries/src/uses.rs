//! Where a name is used.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use c_linker::{FileId, Kind, LinkKind, Links, NameId, Place, Project, Targets, View};
use c_parser::{FieldOf, UseKind};

use crate::at::At;
use crate::definition::{Found, Sure, what_is_at};
use crate::elsewhere;
use crate::known::Known;
use crate::{Around, Code};
use c_linker::structures::Owners;
use c_linker::types::{FieldPlace, FileTypes, Follower, Spot};

/// The search of the uses of a name, in all the project. It is cut into files, so that several threads can share it, and
/// so that it can stop before the end.
pub struct Search<'p> {
    /// The name that is searched.
    pub name: String,
    pub(crate) known: Known<'p>,
    pub(crate) subject: Subject,
    pub(crate) files: Vec<FileId>,
    /// The places in other languages, for each file. They come after the C files.
    pub(crate) elsewhere: Vec<(String, Vec<Use>)>,
}

pub(crate) enum Subject {
    /// What the linker follows, with its definitions and its declarations, in the order of the files.
    Name {
        targets: Vec<Targets>,
        /// The macros that are another name for it, with their names: `s_malloc` after `#define s_malloc zmalloc`.
        others: Vec<(Arc<str>, Targets)>,
        declared: Vec<Place>,
        /// The macro can also be written as a field.
        field: Option<FieldPlace>,
    },
    /// All the places of a local name: they are in one file.
    Local(Vec<Use>),
    /// Where a field is declared, and which files can use it.
    Field(Vec<FieldPlace>, Option<Owners>),
    /// The text of a device: all its places.
    Text(Vec<(FileId, Range<usize>)>),
}

/// The places of a file where the name is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileUses {
    /// In order.
    pub list: Vec<Use>,
    /// How many times a field with this name is used in a structure that is not known. They are not in the list.
    pub unknown: usize,
}

/// A place where the name is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    /// The offsets of the name, in bytes.
    pub word: Range<usize>,
    /// It is defined or declared there.
    pub is_declaration: bool,
    /// Whether it is really the same thing. When nothing says it, it can be another one with the same name.
    pub is_sure: bool,
    /// The name that is written there, when it is another one: `s_malloc` for `zmalloc`, after `#define s_malloc zmalloc`.
    pub through: Option<Arc<str>>,
}

impl Search<'_> {
    /// How many of the places of a file are not in the selected build. 0 when all the builds are there.
    pub fn left_out(&self, number: usize, places: &[Use]) -> usize {
        let Some(&file) = self.files.get(number) else {
            return 0;
        };
        let path = self.known.code.project.file(file).path();
        let places = places.iter().map(|one| (path, one.word.start));
        let are_there = self.known.code.are_there(places).unwrap_or_default();
        are_there.iter().filter(|one| **one == Some(false)).count()
    }
}

/// The places of the same file where the name at this offset is written, in order: to show them when the cursor is on one.
/// Empty when it isn't a name.
pub fn highlights(code: &Code, path: &str, text: &[u8], offset: usize) -> Vec<Range<usize>> {
    let found = uses(code, path, text, offset).and_then(|search| {
        let project = search.known.code.project;
        let file = project.find_file(path)?;
        let number = search.files.iter().position(|one| *one == file)?;
        Some(search.in_file(number).1.list)
    });
    let found = found.unwrap_or_default().into_iter();
    // Another word can lead to the same thing: `s_malloc`, for `zmalloc`.
    let found = found.filter(|one| one.through.is_none());
    found.map(|one| one.word).collect()
}

/// Prepares the search of what uses the thing whose name is at this offset of a file. `code` is the text of the file, as
/// the project knows it. `None` when there is no name there, or when nothing says which field it is.
pub fn uses<'p>(code: &Code<'p>, path: &str, text: &[u8], offset: usize) -> Option<Search<'p>> {
    let around = code.around(path)?;
    if around.is_system {
        return from_system(code, &around, text, offset);
    }
    let (project, file) = (code.project, around.file);
    let view = View::new(project, file);
    let known = Known::new(*code);
    if let Some(found) = elsewhere::uses_of_text(code, &view, offset) {
        return Some(found);
    }
    let at = match what_is_at(&view, text, offset, &known)? {
        Found::Name(at) if at.is_field() => return None,
        Found::Name(at) => at,
        Found::Include => return None,
        Found::Local(local) => {
            let places = local.places.into_iter();
            let places = places.map(|(word, is_declaration)| Use {
                word,
                is_declaration,
                is_sure: true,
                through: None,
            });
            return Some(Search {
                name: local.name,
                known,
                subject: Subject::Local(places.collect()),
                files: vec![view.id()],
                elsewhere: Vec::new(),
            });
        }
        Found::Field(field) => {
            if field.is_guess {
                return None;
            }
            let own = Spot::own(view.id());
            let places = field.places.iter().flat_map(|(place, _)| {
                // The other sides of the `#if`s declare the same field.
                let types = if place.file == own {
                    Some(Arc::new(FileTypes::read(project, view.id(), text)))
                } else {
                    known.file(place.file)
                };
                let same = types.map(|types| types.same_field(place.at, &field.name));
                let same = same.unwrap_or_default().into_iter();
                same.map(|at| FieldPlace { at, ..*place }).chain([*place])
            });
            let mut places: Vec<_> = places.collect();
            places.sort();
            places.dedup();
            let files = project.files_with_field(project.find_name(&field.name)?);
            let owners = Owners::new(&known, &field.name, &places);
            return Some(Search {
                files,
                name: field.name,
                known,
                subject: Subject::Field(places, owners),
                elsewhere: Vec::new(),
            });
        }
    };
    let mut targets = Vec::new();
    let mut declared = Vec::new();
    let used = at
        .uses
        .iter()
        .filter(|used| used.kind != UseKind::FieldCall);
    let links = used.filter_map(|used| {
        let links = view.links(used)?;
        Some((used.name(), None, links.as_ref().clone()))
    });
    let own = at.declared.iter().map(|&place| {
        let declared = project.declared(place);
        (declared.name(), Some(place), view.links_of(declared))
    });
    for (name, own, links) in links.chain(own) {
        let mut places = defined(project, own, &links);
        let is_outside = places.is_empty() && links.is_not_in_c();
        let mut announced = announced(project, name, &places, &links);
        announced.extend(own);
        targets.push(if is_outside {
            Targets::outside(name)
        } else {
            Targets::new(project, places.iter().chain(&announced).copied())
        });
        declared.append(&mut places);
        declared.append(&mut announced);
    }
    if targets.is_empty() {
        return None;
    }
    declared.sort();
    declared.dedup();
    // Without any place in the project, such as `printf`, the name is only searched as it is written.
    let others = Targets::new(project, declared.iter().copied());
    let others = others.other_names(project).into_iter().map(|other| {
        let name = project.name(project.declared(other).name());
        (name.into(), Targets::new(project, [other]))
    });
    let others: Vec<(Arc<str>, Targets)> = others.collect();
    let all = targets.iter().chain(others.iter().map(|(_, other)| other));
    let using = all.flat_map(|targets| targets.files(project));
    let declaring = declared.iter().map(|place| place.file);
    let mut files: Vec<FileId> = using.chain(declaring).collect();
    let field = macro_of_field(&known, &view, &at, text);
    if field.is_some()
        && let Some(name) = project.find_name(at.name(project))
    {
        files.extend(project.files_with_field(name));
    }
    files.sort();
    files.dedup();
    let is_symbol = |place: &Place| {
        let one = project.declared(*place);
        one.is_symbol() && !one.is_static()
    };
    let is_shared = declared.is_empty() || declared.iter().any(is_symbol);
    let elsewhere = is_shared.then(|| elsewhere::symbols(project, at.name(project)));
    Some(Search {
        name: at.name(project).to_owned(),
        known,
        subject: Subject::Name {
            targets,
            others,
            declared,
            field,
        },
        files,
        elsewhere: elsewhere.unwrap_or_default(),
    })
}

/// The definitions that a name leads to, with the place under the cursor when it is one.
pub fn defined(project: &Project, own: Option<Place>, links: &Links) -> Vec<Place> {
    let defined = links.list.iter().map(|link| link.place);
    let own = own.filter(|&own| project.declared(own).is_defined());
    defined.chain(own).collect()
}

/// All the places that announce something with this name, without defining it: a file only sees some of them. `places` are
/// its definitions.
pub fn announced(project: &Project, name: NameId, places: &[Place], links: &Links) -> Vec<Place> {
    let is_outside = places.is_empty() && links.is_not_in_c();
    let is_same = |place: Place| {
        let view = View::new(project, place.file);
        let links = view.links_of(project.declared(place));
        let mut list = links.list.iter();
        is_outside && links.is_not_in_c() || list.any(|link| places.contains(&link.place))
    };
    let all = project.declared_as(name).iter().copied();
    let all = all.filter(|&place| !project.declared(place).is_defined() && is_same(place));
    all.chain(links.declared.iter().copied()).collect()
}

/// `#define sk_family __sk_common.skc_family`, under the cursor: it is used as a field.
fn macro_of_field(known: &Known, view: &View, at: &At, text: &[u8]) -> Option<FieldPlace> {
    let project = known.code.project;
    let mut declared = at.declared.iter().map(|&place| project.declared(place));
    let declared = declared.find(|one| one.kind == Kind::Macro)?;
    let types = FileTypes::read_with(project, view.id(), text, at.name(project));
    let mut macros = types.macros_of_fields();
    let found = macros.find(|(_, start)| *start == declared.start())?;
    Some(FieldPlace {
        file: Spot::own(view.id()),
        at: found.1,
    })
}

/// All that has a name outside the functions, for a name that comes from a file that isn't C. `None` when no file has it.
pub fn uses_of_name<'p>(code: &Code<'p>, name: &str) -> Option<Search<'p>> {
    let project = code.project;
    let id = project.find_name(name)?;
    let targets = Targets::named(project, id);
    let declared = project.declared_as(id).to_vec();
    let mut files = targets.files(project);
    files.extend(declared.iter().map(|place| place.file));
    files.sort();
    files.dedup();
    Some(Search {
        name: name.to_owned(),
        known: Known::new(*code),
        subject: Subject::Name {
            targets: vec![targets],
            others: Vec::new(),
            declared,
            field: None,
        },
        files,
        elsewhere: Vec::new(),
    })
}

/// What the project uses of the system, from the header of the system.
fn from_system<'p>(
    code: &Code<'p>,
    around: &Around<'p>,
    text: &[u8],
    offset: usize,
) -> Option<Search<'p>> {
    let project = code.project;
    let view = View::new(around.code.project, around.file);
    let (name, subject, files) = match what_is_at(&view, text, offset, &Known::new(around.code))? {
        Found::Name(at) => {
            let name = at.name(around.code.project);
            let targets = Targets::outside(project.find_name(name)?);
            let files = targets.files(project);
            let (targets, declared) = (vec![targets], Vec::new());
            let subject = Subject::Name {
                targets,
                others: Vec::new(),
                declared,
                field: None,
            };
            (name.to_owned(), subject, files)
        }
        Found::Field(field) if !field.is_guess => {
            let places = field.places.iter().map(|(place, _)| FieldPlace {
                file: Spot {
                    is_system: true,
                    ..place.file
                },
                ..*place
            });
            let files = project.files_with_field(project.find_name(&field.name)?);
            (field.name, Subject::Field(places.collect(), None), files)
        }
        Found::Include | Found::Local(_) | Found::Field(_) => return None,
    };
    Some(Search {
        name,
        known: Known::new(*code),
        subject,
        files,
        elsewhere: Vec::new(),
    })
}

impl<'p> Search<'p> {
    /// Whether the project declares it.
    pub(crate) fn is_declared(&self) -> bool {
        match &self.subject {
            Subject::Name { declared, .. } => !declared.is_empty(),
            Subject::Local(places) => places.iter().any(|one| one.is_declaration),
            Subject::Text(_) => true,
            Subject::Field(places, _) => !places.iter().any(|place| place.file.is_system),
        }
    }

    pub fn is_field(&self) -> bool {
        matches!(self.subject, Subject::Field(..))
    }

    pub(crate) fn is_local(&self) -> bool {
        matches!(self.subject, Subject::Local(_))
    }

    /// What declares it, outside the functions.
    pub(crate) fn kinds(&self, project: &Project) -> Vec<Kind> {
        match &self.subject {
            Subject::Name { declared, .. } => declared
                .iter()
                .map(|&place| project.declared(place).kind)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Adds all that is the same thing for some file: the definitions on the other sides of an `#if`, and what another file
    /// sees instead. The files that write the same name without anybody knowing what it is are looked at too.
    pub(crate) fn join(&mut self) {
        let project = self.known.code.project;
        let Subject::Name {
            targets, declared, ..
        } = &mut self.subject
        else {
            return;
        };
        let Some(&first) = declared.first() else {
            return;
        };
        let name = project.declared(first).name();
        let mut views: HashMap<FileId, View> = HashMap::new();
        let mut places: HashSet<Place> = declared.iter().copied().collect();
        loop {
            let before = places.len();
            let own = Targets::new(project, places.iter().copied());
            let mut add = |links: &Links| {
                if links.kind != LinkKind::CantTell {
                    let all = links.list.iter().map(|link| link.place);
                    let all = all.chain(links.declared.iter().copied());
                    places.extend(all.filter(|&place| project.declared(place).name() == name));
                }
            };
            for file in own.files(project) {
                let view = views
                    .entry(file)
                    .or_insert_with(|| View::new(project, file));
                for one in view.uses_of(&own) {
                    if let Some(links) = view.links(&one.used) {
                        add(&links);
                    }
                }
            }
            for place in declared.iter() {
                let view = views
                    .entry(place.file)
                    .or_insert_with(|| View::new(project, place.file));
                add(&view.links_of(project.declared(*place)));
            }
            *declared = places.iter().copied().collect();
            declared.sort();
            if places.len() == before {
                targets.push(own);
                break;
            }
        }
        self.files.extend(declared.iter().map(|place| place.file));
        self.files
            .extend(targets.iter().flat_map(|targets| targets.files(project)));
        self.files.extend_from_slice(project.used_in(name));
        self.files.sort();
        self.files.dedup();
    }

    /// The places of a file where the name is written, and where nothing says that it is another thing.
    pub(crate) fn left_in(&self, number: usize, found: &[Use]) -> Vec<Range<usize>> {
        let project = self.known.code.project;
        let Subject::Name { declared, .. } = &self.subject else {
            return Vec::new();
        };
        let Some(name) = declared
            .first()
            .map(|&place| project.declared(place).name())
        else {
            return Vec::new();
        };
        let view = View::new(project, self.files[number]);
        let uses = view.file().uses().iter();
        let uses = uses.filter(|used| used.name() == name && !used.is_local());
        let uses = uses.filter(|used| !found.iter().any(|one| one.word == used.word()));
        let left = uses.filter(|used| {
            let Some(links) = view.links(used) else {
                return true;
            };
            let places = links.list.iter().map(|link| link.place);
            let mut places = places.chain(links.declared.iter().copied());
            // A header that doesn't include it takes what the file that includes it has: maybe several things.
            let is_seen = places.any(|place| project.sees(self.files[number], place.file));
            !is_seen || matches!(links.kind, LinkKind::CantTell | LinkKind::Outside)
        });
        left.map(|used| used.word()).collect()
    }

    /// Whether it is a field, and no other structure has one with this name.
    pub(crate) fn is_only_field(&self) -> bool {
        let Subject::Field(places, _) = &self.subject else {
            return false;
        };
        let code = self.known.code;
        // The structures of the system are not known.
        let Some(system) = code.system else {
            return false;
        };
        let in_system = system.project.find_name(&self.name);
        if in_system.is_some_and(|name| !system.project.with_field(name).is_empty()) {
            return false;
        }
        let Some(name) = code.project.find_name(&self.name) else {
            return false;
        };
        code.project.with_field(name).iter().all(|&file| {
            let file = Spot::own(file);
            let Some(types) = self.known.file(file) else {
                return false;
            };
            let fields = types.types.structures.iter().flat_map(|one| &one.fields);
            let mut own = fields.filter(|field| field.name.as_deref() == Some(&*self.name));
            own.all(|field| places.contains(&FieldPlace { file, at: field.at }))
        })
    }

    /// Whether only its file has it.
    pub(crate) fn is_static(&self, project: &Project) -> bool {
        match &self.subject {
            Subject::Name { declared, .. } => declared
                .iter()
                .all(|&place| project.declared(place).is_static()),
            _ => true,
        }
    }

    /// Whether no other thing of the project has this name.
    pub(crate) fn is_alone(&self, project: &Project) -> bool {
        let Subject::Name { declared, .. } = &self.subject else {
            return false;
        };
        let all = project.find_name(&self.name);
        let all = all.map_or(&[][..], |name| project.declared_as(name));
        all.iter().all(|place| declared.contains(place))
    }

    /// The number of files where the name can be: [`Self::in_file`] has to look at each one.
    pub fn count(&self) -> usize {
        self.files.len() + self.elsewhere.len()
    }

    /// The path of one of these files.
    pub(crate) fn path(&self, number: usize) -> &str {
        match self.files.get(number) {
            Some(&file) => self.known.code.project.file(file).path(),
            None => &self.elsewhere[number - self.files.len()].0,
        }
    }

    /// The path of one of these files, and the places where the name is.
    pub fn in_file(&self, number: usize) -> (&str, FileUses) {
        let Some(&file) = self.files.get(number) else {
            let (path, list) = &self.elsewhere[number - self.files.len()];
            let list = list.clone();
            return (path, FileUses { list, unknown: 0 });
        };
        let project = self.known.code.project;
        let path = project.file(file).path();
        match &self.subject {
            Subject::Local(places) => {
                let list = places.clone();
                (path, FileUses { list, unknown: 0 })
            }
            Subject::Text(places) => {
                let own = places.iter().filter(|(one, _)| *one == file);
                let list = own.map(|(_, word)| Use {
                    word: word.clone(),
                    is_declaration: false,
                    is_sure: true,
                    through: None,
                });
                let list = list.collect();
                (path, FileUses { list, unknown: 0 })
            }
            Subject::Field(places, owners) => {
                let spot = Spot::own(file);
                let is_left_out = owners.as_ref().is_some_and(|owners| {
                    let text = self.known.text(spot);
                    text.is_none_or(|text| !owners.can_be_used_in(project, file, &text))
                });
                let found = || self.of_field(spot, places).unwrap_or_default();
                let found = if is_left_out {
                    FileUses::default()
                } else {
                    found()
                };
                (path, found)
            }
            Subject::Name {
                targets,
                others,
                declared,
                field,
            } => {
                let mut list = self.of_name(file, targets, others, declared);
                let mut unknown = 0;
                if let Some(field) = field {
                    let fields = self
                        .of_field(Spot::own(file), &[*field])
                        .unwrap_or_default();
                    list.extend(fields.list);
                    list = in_order(list);
                    unknown = fields.unknown;
                }
                (path, FileUses { list, unknown })
            }
        }
    }

    fn of_name(
        &self,
        file: FileId,
        targets: &[Targets],
        others: &[(Arc<str>, Targets)],
        declared: &[Place],
    ) -> Vec<Use> {
        let project = self.known.code.project;
        let view = View::new(project, file);
        let own = targets.iter().map(|targets| (None, targets));
        let others = others.iter().map(|(name, targets)| (Some(name), targets));
        let used = own.chain(others).flat_map(|(through, targets)| {
            let used = view.uses_of(targets).into_iter();
            used.map(move |one| Use {
                word: one.used.word(),
                is_declaration: false,
                is_sure: one.kind != LinkKind::CantTell,
                through: through.cloned(),
            })
        });
        let own = declared.iter().filter(|place| place.file == file);
        let own = own.map(|&place| Use {
            word: project.declared(place).word(),
            is_declaration: true,
            is_sure: true,
            through: None,
        });
        in_order(own.chain(used).collect())
    }

    fn of_field(&self, file: Spot, places: &[FieldPlace]) -> Option<FileUses> {
        let code = self.known.text(file)?;
        let types = self.known.project_of(file);
        let types = Arc::new(FileTypes::read_with(types, file.file, &code, &self.name));
        let follower = Follower::new(&self.known, Some((file, types.clone())));
        let word = |at: usize| at..at + self.name.len();
        let own = places.iter().filter(|place| place.file == file);
        let own = own.map(|place| Use {
            word: word(place.at),
            is_declaration: true,
            is_sure: true,
            through: None,
        });
        let mut list: Vec<Use> = own.collect();
        let mut unknown = HashSet::new();
        for used in &types.types.fields {
            let start = used.name.start();
            if code.get(start..used.name.end()) != Some(self.name.as_bytes()) {
                continue;
            }
            let found = follower.fields(file, &self.name, &used.of);
            if found.is_empty() && matches!(used.of, FieldOf::Value(_)) {
                unknown.insert(start);
            }
            let sure = found.iter().filter(|(place, _)| places.contains(place));
            if let Some(sure) = sure.map(|(_, sure)| *sure).min() {
                list.push(Use {
                    word: word(start),
                    is_declaration: false,
                    is_sure: sure != Sure::CantTell,
                    through: None,
                });
            }
        }
        let list = in_order(list);
        unknown.retain(|start| !list.iter().any(|one| one.word.start == *start));
        Some(FileUses {
            list,
            unknown: unknown.len(),
        })
    }
}

/// The same word can be there several times: a declaration, then what is sure, is the best.
fn in_order(mut found: Vec<Use>) -> Vec<Use> {
    found.sort_by_key(|one| (one.word.start, !one.is_declaration, !one.is_sure));
    found.dedup_by_key(|one| one.word.start);
    found
}
