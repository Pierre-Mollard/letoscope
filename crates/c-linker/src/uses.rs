//! Where things are used: the links, seen from the definitions.

use std::collections::{HashMap, HashSet};

use c_parser::UseKind;

use crate::file::{Kind, Used};
use crate::names::NameId;
use crate::project::{FileId, Place, Project};
use crate::view::{LinkKind, View};

/// The things whose uses are looked for.
#[derive(Debug, Default)]
pub struct Targets {
    /// For each name, its definitions and declarations. None for a name outside the project.
    places: HashMap<NameId, Vec<Place>>,
    /// The name whose uses are all wanted, whatever they refer to.
    everywhere: Option<NameId>,
}

/// A use of one of the targets.
#[derive(Clone, Debug)]
pub struct Reference {
    pub file: FileId,
    pub used: Used,
    /// How sure the link is.
    pub kind: LinkKind,
    /// The target. `None` when it is outside the project.
    pub to: Option<Place>,
    /// The field where it is stored: `read` in `a->read = f` or in `.read = f`.
    pub field: Option<NameId>,
    /// The function, macro, variable or type that contains it.
    pub inside: Option<Place>,
}

/// What a file uses in another one, or the opposite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileUse {
    pub file: FileId,
    /// The most certain of the links between them.
    pub kind: LinkKind,
    /// How many different names it defines, among those that are used.
    pub defined: usize,
    /// How many names it only declares, among those that are used.
    pub declared: usize,
}

/// The names that a file gives to another one.
struct Given {
    kind: LinkKind,
    defined: HashSet<NameId>,
    declared: HashSet<NameId>,
}

impl Targets {
    pub fn new(project: &Project, places: impl IntoIterator<Item = Place>) -> Self {
        let mut targets = Self::default();
        targets.add(project, places);
        targets
    }

    pub fn add(&mut self, project: &Project, places: impl IntoIterator<Item = Place>) {
        for place in places {
            let name = project.declared(place).name();
            self.places.entry(name).or_default().push(place);
        }
    }

    /// A name that nothing defines in the project, such as `printf`.
    pub fn outside(name: NameId) -> Self {
        Self {
            places: HashMap::from([(name, Vec::new())]),
            everywhere: None,
        }
    }

    /// Everything that has a name, in the project or outside.
    pub fn named(project: &Project, name: NameId) -> Self {
        let places = project.declared_as(name).to_vec();
        Self {
            places: HashMap::from([(name, places)]),
            everywhere: Some(name),
        }
    }

    /// The macros that are only another name for one of these functions, variables or types: `#define s_malloc zmalloc`.
    /// Then those that are another name for these macros. A constant isn't followed: `#define QUEUE_SIZE MAX_CLIENTS` is
    /// often something else.
    pub fn other_names(&self, project: &Project) -> Vec<Place> {
        let is_followed = |place: &Place| {
            use Kind::*;
            let kind = project.declared(*place).kind;
            matches!(kind, Function | Variable | Typedef | Struct | Union | Enum)
        };
        let places = self.places.values().flatten();
        let first = Self::new(project, places.copied().filter(is_followed));
        let mut found: Vec<Place> = Vec::new();
        let mut next = first;
        while !next.places.is_empty() {
            let mut others = Vec::new();
            for file in next.files(project) {
                let uses = project.file(file).uses().iter();
                let is_there = |used: &Used| next.places.contains_key(&used.name());
                let mut uses = uses.filter(|used| used.is_whole_value() && is_there(used));
                let Some(first) = uses.next() else {
                    continue;
                };
                let view = View::new(project, file);
                for used in std::iter::once(first).chain(uses) {
                    let links = view.links(used);
                    let is_right = links.is_some_and(|links| {
                        let list = links.list.iter().map(|link| link.place);
                        let mut all = list.chain(links.declared.iter().copied());
                        let places = &next.places[&used.name()];
                        // Going further from a doubtful link would give a lot of wrong answers.
                        links.kind != LinkKind::CantTell && all.any(|place| places.contains(&place))
                    });
                    let own = view.around_use(used).filter(|_| is_right);
                    // `#define push push` changes nothing.
                    let is_new = |own: &Place| {
                        !found.contains(own) && !project.declared(*own).is_same_name()
                    };
                    others.extend(own.filter(is_new));
                }
            }
            found.extend(&others);
            next = Self::new(project, others);
        }
        found
    }

    /// The files where they can be used: [`View::uses_of`] has to look at them.
    pub fn files(&self, project: &Project) -> Vec<FileId> {
        let files = self.places.keys().flat_map(|&name| project.used_in(name));
        let mut files: Vec<_> = files.copied().collect();
        files.sort();
        files.dedup();
        files
    }
}

impl Reference {
    pub fn is_call(&self) -> bool {
        self.used.kind == UseKind::Call
    }
}

impl View<'_> {
    /// The uses of some things in this file. The calls through a field are left out: they can be
    /// nearly anything.
    pub fn uses_of(&self, targets: &Targets) -> Vec<Reference> {
        let file = self.file();
        let mut found = Vec::new();
        for (number, used) in (0..).zip(file.uses()) {
            let Some(places) = targets.places.get(&used.name()) else {
                continue;
            };
            if used.kind == UseKind::FieldCall {
                continue;
            }
            let Some(links) = self.links(used) else {
                continue;
            };
            let list = links.list.iter().map(|link| link.place);
            let mut all = list.chain(links.declared.iter().copied());
            let to = all.find(|place| places.contains(place));
            let is_outside = places.is_empty() && links.is_not_in_c();
            let is_everywhere = targets.everywhere == Some(used.name());
            if to.is_some() || is_outside || is_everywhere {
                found.push(Reference {
                    file: self.id(),
                    used: used.clone(),
                    kind: links.kind,
                    to,
                    field: file.field_of(number),
                    inside: self.around_use(used),
                });
            }
        }
        found
    }

    /// The function, macro, variable or type that contains a use.
    pub fn around_use(&self, used: &Used) -> Option<Place> {
        let declared = self.file().declared().iter().zip(0..);
        let around = declared.filter(|(one, _)| {
            one.range().contains(&used.start()) && (one.kind == Kind::Macro) == used.is_in_macro()
        });
        // A macro can make a function and a variable: the function is the one that uses names.
        let (_, number) = around.min_by_key(|(one, _)| (one.range().len(), one.kind))?;
        Some(Place {
            file: self.id(),
            number,
        })
    }

    /// The other files that this one really uses, whatever it includes. The most certain links
    /// come first, then the files that give the most names.
    pub fn files_used(&self) -> Vec<FileUse> {
        let mut files: HashMap<FileId, Given> = HashMap::new();
        for used in self.file().uses() {
            let Some(links) = self.links(used) else {
                continue;
            };
            // By its name alone, a field can be nearly anything.
            if used.kind == UseKind::FieldCall && links.kind != LinkKind::Possible {
                continue;
            }
            let list = links.list.iter().map(|link| (link.place.file, true));
            let declared = links.declared.iter().map(|place| (place.file, false));
            for (file, is_defined) in list.chain(declared) {
                if file == self.id() {
                    continue;
                }
                let given = files.entry(file).or_insert_with(|| Given::new(links.kind));
                given.add(used.name(), links.kind, is_defined);
            }
        }
        in_order(files)
    }
}

/// The files that contain these uses, in the same order as [`View::files_used`].
pub fn files_using(project: &Project, targets: &Targets, uses: &[Reference]) -> Vec<FileUse> {
    let mut files: HashMap<FileId, Given> = HashMap::new();
    for one in uses {
        let name = one.used.name();
        let mut places = targets.places.get(&name).into_iter().flatten();
        let is_defined = places.any(|place| project.declared(*place).is_defined());
        let given = files
            .entry(one.file)
            .or_insert_with(|| Given::new(one.kind));
        given.add(name, one.kind, is_defined);
    }
    in_order(files)
}

impl Given {
    fn new(kind: LinkKind) -> Self {
        Self {
            kind,
            defined: HashSet::new(),
            declared: HashSet::new(),
        }
    }

    fn add(&mut self, name: NameId, kind: LinkKind, is_defined: bool) {
        self.kind = self.kind.min(kind);
        if is_defined {
            self.defined.insert(name);
        } else {
            self.declared.insert(name);
        }
    }
}

fn in_order(files: HashMap<FileId, Given>) -> Vec<FileUse> {
    let files = files.into_iter().map(|(file, given)| FileUse {
        file,
        kind: given.kind,
        defined: given.defined.len(),
        declared: given.declared.difference(&given.defined).count(),
    });
    let mut files: Vec<_> = files.collect();
    files.sort_by_key(|one| {
        let count = std::cmp::Reverse((one.defined, one.declared));
        (one.kind, count, one.file)
    });
    files
}
