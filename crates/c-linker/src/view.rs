//! What the names of one file refer to.
//!
//! A name is looked for in this order, until what is found covers all the builds:
//!
//! 1. in the file itself, except when a macro of its headers has the same name;
//! 2. in the headers that it always includes, directly or not, then in those that it may include;
//! 3. in the other files, for what they share: functions, variables, and the content of a type
//!    that is only announced. A definition usually sees the header that announces it: without it,
//!    it is for another program;
//! 4. in the files that include this one: some headers only work after another one. What these
//!    files always include comes first too;
//! 5. in the rest of the project, when a header is missing: it is then only a guess.
//!
//! What is found first hides the rest: a function is only used when no macro has the same name.
//! When an `#include` can be several headers, what is in one of them hides nothing from the others.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use c_parser::{Always, Condition, HeaderId, Includes, Seen, UseKind};

use crate::condition::ConditionId;
use crate::elsewhere::OtherPlace;
use crate::file::{Declared, File, Kind, Missing, Used};
use crate::folders::Choice;
use crate::logic::{
    BUILD, CHOICE, MARK, OPTION, any_of, any_text, are_opposite, build_options, can_be_true, cover,
    has_test, replace_test, replace_tests, tests, without_test,
};
use crate::names::NameId;
use crate::order::{Active, Changing, active_at, is_default};
use crate::programs::{AroundHeader, Candidate, Chosen};
use crate::project::{FileId, Files, Place, Project};

/// How sure a link is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinkKind {
    /// Only one definition is possible.
    Certain,
    /// There is one definition for each build, and their conditions are known.
    DependsOnBuild,
    /// A call through a pointer: these functions are stored in the field that it calls. Only once the project has
    /// [`PointerLinks`](crate::pointers::PointerLinks).
    Possible,
    /// Several definitions are possible, or the code doesn't say where to look.
    CantTell,
    /// Nothing in the project defines it.
    Outside,
}

/// A definition that a name can refer to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub place: Place,
    /// When the name refers to it, as far as the `#if` say it.
    pub condition: Condition,
}

/// What a name refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Links {
    pub kind: LinkKind,
    /// The closest files first.
    pub list: Vec<Link>,
    /// The definitions in other languages, such as assembly.
    pub elsewhere: Vec<OtherPlace>,
    /// Where the file sees it announced, without its definition.
    pub declared: Vec<Place>,
    /// In some builds, it is a macro that the build gives: `-DUSE_JEMALLOC`.
    pub is_given: bool,
}

impl Links {
    /// Whether the C code doesn't define it: it comes from another language, or from outside.
    pub fn is_not_in_c(&self) -> bool {
        self.list.is_empty() && (self.kind == LinkKind::Outside || !self.elsewhere.is_empty())
    }
}

/// The project, as one file sees it.
#[derive(Debug)]
pub struct View<'p> {
    project: &'p Project,
    id: FileId,
    file: &'p File,
    seen: &'p Seen,
    missing: OnceCell<Option<Missing>>,
    /// The headers of the project that have the name of a system header that this file includes.
    system_headers: OnceCell<Vec<FileId>>,
    always: OnceCell<Always<'p>>,
    /// See [`View::choice`].
    choices: RefCell<HashMap<(FileId, usize), KnownChoice>>,
    /// Whether the file always includes each other one.
    is_always: RefCell<HashMap<FileId, bool>>,
    /// The `#include`s of the file, grouped by condition. What it always includes comes first.
    own_includes: OnceCell<Vec<SameCondition>>,
    /// When the file really includes each other one.
    reached: RefCell<HashMap<FileId, Rc<Condition>>>,
    /// Those that are always read through some headers that an `#include` can be, and only in some
    /// builds through others: these others.
    sometimes: RefCell<HashMap<FileId, Vec<FileId>>>,
    /// Those that it sees, except through an `#include` that can be another header. `None` when
    /// there is no such `#include`.
    sure: OnceCell<Option<Files>>,
    /// The same, with those of an `#include` when the build says which header it is.
    known_for_build: OnceCell<Files>,
    /// Some of the files that include this one.
    around: OnceCell<Vec<View<'p>>>,
    /// The macros that the file defines or removes.
    own_macros: OnceCell<HashSet<NameId>>,
    /// The macros that the build always gives to the file.
    given: OnceCell<Condition>,
    known: RefCell<HashMap<Question, Rc<Links>>>,
}

/// See [`View::choice`].
type KnownChoice = Option<Arc<Choice>>;

/// See [`View::doubt`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Doubt {
    None,
    /// The build says when it is this one.
    Build,
    Unknown,
}

/// The `#include`s of a file that have the same condition.
#[derive(Debug)]
struct SameCondition {
    condition: ConditionId,
    includes: Includes,
    /// All that they lead to.
    seen: OnceCell<Seen>,
}

/// A name means the same thing under the same condition, from one `#include` to the next one,
/// unless the file defines it as a macro.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Question {
    name: NameId,
    kind: UseKind,
    around: ConditionId,
    is_in_macro: bool,
    is_test: bool,
    /// How many `#include`s there are before.
    included: usize,
    /// The offset of the use, for a macro of the file.
    place: Option<usize>,
}

/// More definitions than this are not compared with each other.
const MAX_COMPARED: usize = 40;

/// With more definitions than this, their conditions are too long to be useful.
const MAX_HIDING: usize = 8;

/// With more files than this that define a macro, their order is not looked at: it is slow.
const MAX_ORDERED: usize = 4;

/// How many headers in a row, that include the next one without a condition, are looked at to know
/// when the last one is read.
const MAX_PATH: usize = 4;

/// How many definitions of a macro before another one, in the same file, are looked at.
const MAX_BEFORE: usize = 4;

/// How many of the files that include a header are looked at. They nearly all see the same.
const MAX_AROUND: usize = 8;

/// The definitions of one name that were found.
struct Search<'v, 'p> {
    view: &'v View<'p>,
    name: NameId,
    /// The condition of the code that uses the name.
    around: Condition,
    /// Whether a C compiler can read this code.
    is_for_c: bool,
    is_test: bool,
    found: Vec<Link>,
    /// How many of them, from the first, hide what is found next. What is in a header that is
    /// only one of those that an `#include` can be says nothing about the other ones.
    hiding: usize,
    /// The macros of the headers that this file only sees in some builds, when nothing says in
    /// which order they are read. They hide nothing.
    unordered: Vec<Link>,
    /// Those that are never compiled together with the code that uses the name.
    impossible: Vec<Link>,
    /// Whether the order of the lines that change the macro is known.
    is_order_known: bool,
    /// What is looked at is not in the file, nor in its headers.
    is_around: bool,
}

/// How to know which definitions of a macro are still there at a place.
enum Order {
    /// The headers define it, then the file.
    Usual,
    Unknown,
    /// Also the definitions of the headers that are not read before this place, at least in some
    /// builds.
    Known(Active, Vec<Place>),
}

impl<'p> View<'p> {
    pub fn new(project: &'p Project, id: FileId) -> Self {
        let file = project.file(id);
        Self {
            project,
            id,
            file,
            seen: project.seen_from(id),
            missing: OnceCell::new(),
            system_headers: OnceCell::new(),
            always: OnceCell::new(),
            choices: RefCell::default(),
            is_always: RefCell::default(),
            own_includes: OnceCell::new(),
            reached: RefCell::default(),
            sometimes: RefCell::default(),
            sure: OnceCell::new(),
            known_for_build: OnceCell::new(),
            around: OnceCell::new(),
            own_macros: OnceCell::new(),
            given: OnceCell::new(),
            known: RefCell::default(),
        }
    }

    pub fn project(&self) -> &'p Project {
        self.project
    }

    pub fn id(&self) -> FileId {
        self.id
    }

    pub fn file(&self) -> &'p File {
        self.file
    }

    /// What a name used in this file refers to. `None` for a local variable.
    pub fn links(&self, used: &Used) -> Option<Rc<Links>> {
        if used.is_local() {
            return None;
        }
        if let Some(found) = self.possible(used) {
            return Some(Rc::new(found));
        }
        let includes = &self.file.includes.list;
        let question = Question {
            included: includes.partition_point(|path| path.start < used.start()),
            name: used.name,
            kind: used.kind,
            around: self.file.condition_at(used.start()),
            is_in_macro: used.is_in_macro(),
            is_test: used.is_test(),
            place: self.is_own_macro(used.name).then(|| used.start()),
        };
        if let Some(known) = self.known.borrow().get(&question) {
            return Some(known.clone());
        }
        let links = if used.kind == UseKind::FieldCall {
            self.stored_in(used.name)
        } else {
            let offset = (!used.is_in_macro()).then(|| used.start());
            let ways: &[Accept] = if used.is_test() {
                &[Accept::Test]
            } else {
                &[Accept::Usual, Accept::Anything]
            };
            self.find(used.name, used.kind, ways, offset, question.around)
        };
        let links = Rc::new(links);
        self.known.borrow_mut().insert(question, links.clone());
        Some(links)
    }

    fn is_own_macro(&self, name: NameId) -> bool {
        let own_macros = self.own_macros.get_or_init(|| {
            let macros = self.file.declared.iter();
            let macros = macros.filter(|one| one.kind == Kind::Macro);
            let undefined = self.file.undefined.iter().map(|&(name, _)| name);
            macros.map(|one| one.name).chain(undefined).collect()
        });
        own_macros.contains(&name)
    }

    /// The definitions of something that is declared or defined in this file.
    pub fn links_of(&self, declared: &Declared) -> Links {
        let kind = match declared.kind {
            Kind::Function | Kind::Variable | Kind::EnumValue => UseKind::Value,
            Kind::Macro => UseKind::Macro,
            Kind::Typedef => UseKind::Type,
            Kind::Struct => UseKind::Struct,
            Kind::Union => UseKind::Union,
            Kind::Enum => UseKind::Enum,
        };
        let end = declared.range().end;
        let ways = &[Accept::Usual, Accept::Anything];
        self.find(declared.name, kind, ways, Some(end), declared.condition)
    }

    /// What a name would refer to, if it was used at the end of this file.
    pub fn links_to(&self, name: NameId, kind: UseKind) -> Links {
        let ways = &[Accept::Usual, Accept::Anything];
        self.find(name, kind, ways, Some(usize::MAX), ConditionId::ALWAYS)
    }

    /// Whether the file defines or removes this name itself: what it is then depends on the place.
    pub fn changes(&self, name: NameId) -> bool {
        let mut undefined = self.file.undefined.iter();
        let mut defined = self.project.declared_as(name).iter();
        undefined.any(|&(one, _)| one == name) || defined.any(|place| place.file == self.id)
    }

    /// The same for some code at an offset, when the file changes this macro. Otherwise, it is as at the end.
    pub fn links_at(&self, name: NameId, kind: UseKind, offset: usize) -> Links {
        let mut undefined = self.file.undefined.iter();
        let mut defined = self.project.declared_as(name).iter();
        let is_later =
            |place: &Place| place.file == self.id && self.project.declared(*place).start() > offset;
        if !undefined.any(|&(one, _)| one == name) && !defined.any(is_later) {
            return self.links_to(name, kind);
        }
        let ways = &[Accept::Usual, Accept::Anything];
        self.find(name, kind, ways, Some(offset), ConditionId::ALWAYS)
    }

    /// The headers that the `#include` at this offset can be, each with what the build files say of its folder.
    pub fn include_at(&self, offset: usize) -> Option<(LinkKind, Vec<(FileId, Condition)>)> {
        let list = &self.file.includes.list;
        let mut lines = list.iter();
        let number = lines.position(|one| one.start == offset && !one.is_given)?;
        let possible = &self.file.included[number].possible;
        let choice = self.choice(self.id, number);
        let is_inside = !possible.can_be_missing || is_inside(&choice);
        let headers = possible.headers.iter().filter_map(|&header| {
            let when = match &choice {
                // `None` when another folder always has it first.
                Some(choice) => Project::without_marks(choice.when(header)?),
                None => Condition::Always,
            };
            Some((header, when))
        });
        let headers: Vec<_> = headers.collect();
        let kind = match headers.len() {
            0 => LinkKind::Outside,
            1 if is_inside => LinkKind::Certain,
            _ if choice.is_some() => LinkKind::DependsOnBuild,
            _ => LinkKind::CantTell,
        };
        let files = headers.into_iter();
        let files = files.filter_map(|(header, when)| Some((self.project.file_of(header)?, when)));
        Some((kind, files.collect()))
    }

    /// Which header an `#include` of `from` is in each build, for the folders of this file. `None` when there is
    /// only one, or when nothing says it.
    fn choice(&self, from: FileId, number: usize) -> KnownChoice {
        if !self.project.has_folder_conditions() {
            return None;
        }
        let possible = &self.project.file(from).included[number].possible;
        if possible.headers.len() < 2 && !possible.can_be_missing || possible.headers.is_empty() {
            return None;
        }
        let known = self.choices.borrow().get(&(from, number)).cloned();
        known.unwrap_or_else(|| {
            let found = self.project.choice(self.id, from, number);
            let mut choices = self.choices.borrow_mut();
            choices.insert((from, number), found.clone());
            found
        })
    }

    /// Whether this file includes another one, directly or not.
    pub(crate) fn sees(&self, file: FileId) -> bool {
        let header = self.project.header_of(file);
        header.is_some_and(|header| self.seen.contains(header))
    }

    /// Whether this file includes another one, whatever each `#include` on the way really is.
    fn always_sees(&self, file: FileId) -> bool {
        *self.is_always.borrow_mut().entry(file).or_insert_with(|| {
            let headers = self.project.headers();
            let always = self
                .always
                .get_or_init(|| headers.always(&self.file.includes));
            let header = self.project.header_of(file);
            file == self.id || header.is_some_and(|header| always.includes(header))
        })
    }

    /// Whether it was already found that this file always includes another one.
    fn is_known_always(&self, file: FileId) -> bool {
        file == self.id || self.is_always.borrow().get(&file) == Some(&true)
    }

    /// The same for at least one of these headers, without looking for another way. `in_all_builds`
    /// is to leave out the `#include`s that have a condition.
    fn always_sees_one(&self, headers: &[FileId], in_all_builds: bool) -> bool {
        let project = self.project;
        let mut found = project.no_files();
        let mut left = headers.to_vec();
        for &header in headers {
            found.insert(header);
        }
        while let Some(file) = left.pop() {
            for &(from, number) in project.included_by(file) {
                if found.contains(from) || from != self.id && !self.sees(from) {
                    continue;
                }
                let include = &project.file(from).included[number as usize];
                if in_all_builds && include.condition != ConditionId::ALWAYS {
                    continue;
                }
                let possible = &include.possible;
                let seen = possible.headers.iter();
                let mut seen = seen.filter(|&&header| self.seen.contains(header));
                let leads = |&header: &HeaderId| {
                    let file = project.file_of(header);
                    file.is_some_and(|file| found.contains(file))
                };
                if !possible.can_be_missing && seen.all(leads) {
                    if from == self.id {
                        return true;
                    }
                    found.insert(from);
                    left.push(from);
                }
            }
        }
        false
    }

    /// Whether this file includes another one in all the builds.
    fn sees_in_all_builds(&self, file: FileId) -> bool {
        self.project.always_includers(file).contains(self.id)
    }

    /// The same, except maybe when an `#include` is one of the headers returned: these ones only
    /// read it in some builds. `None` when it is not there for another reason.
    fn always_reads(&self, file: FileId) -> Option<Vec<FileId>> {
        if self.sees_in_all_builds(file) {
            return Some(Vec::new());
        }
        if !self.sees(file) || *self.reached(file) != Condition::Always {
            return None;
        }
        let sometimes = self.sometimes.borrow().get(&file).cloned();
        let sometimes = sometimes.unwrap_or_default();
        let headers = [&[file], &sometimes[..]].concat();
        self.always_sees_one(&headers, true).then_some(sometimes)
    }

    /// Whether an `#include` before an offset leads to another file, in all the builds where the
    /// code `around` is compiled.
    fn is_read_before(&self, file: FileId, offset: usize, around: &Condition) -> bool {
        let project = self.project;
        let leading = project.always_includers(file);
        let includes = self.file.includes.list.iter().zip(&self.file.included);
        let mut before = includes.take_while(|(path, _)| path.start < offset);
        before.any(|(_, one)| {
            let mut headers = one.possible.headers.iter();
            let leads = |&header: &HeaderId| {
                let file = project.file_of(header);
                file.is_some_and(|file| leading.contains(file))
            };
            let is_sure = !one.possible.headers.is_empty() && !one.possible.can_be_missing;
            is_sure && headers.all(leads) && {
                let condition = project.global_condition(one.condition, self.id);
                cover(around, &[&condition])
            }
        })
    }

    /// How this file sees another one, when an `#include` on the way can be another header.
    fn doubt(&self, file: FileId) -> Doubt {
        let sure = self.sure.get_or_init(|| {
            let mut all = self.project.doubtful().iter();
            let is_there = all.any(|&file| file == self.id || self.sees(file));
            is_there.then(|| self.seen_through(is_inside))
        });
        let is_sure = |sure: &Files| sure.contains(file) || !self.sees(file);
        if sure.as_ref().is_none_or(is_sure) {
            return Doubt::None;
        }
        let known = self
            .known_for_build
            .get_or_init(|| self.seen_through(Option::is_some));
        match known.contains(file) {
            true => Doubt::Build,
            false => Doubt::Unknown,
        }
    }

    /// Whether the build files say when each of these files is read: their conditions then say when what is in them is
    /// not there.
    fn are_known(&self, places: &[Place]) -> bool {
        let is_known = |place: &Place| {
            let reached = self.reached(place.file);
            any_text(&reached, &|text| text.starts_with(OPTION))
                && !any_text(&reached, &|text| text.starts_with(CHOICE))
                && self.doubt(place.file) != Doubt::Unknown
        };
        !places.is_empty() && places.iter().all(is_known)
    }

    /// The files that it sees through the `#include`s that can't be missing, and those that are accepted for what the
    /// build says of them.
    fn seen_through(&self, accepts: impl Fn(&KnownChoice) -> bool) -> Files {
        let project = self.project;
        let mut found = project.no_files();
        found.insert(self.id);
        let mut left = vec![self.id];
        while let Some(from) = left.pop() {
            for (number, one) in project.file(from).included.iter().enumerate() {
                if one.possible.can_be_missing && !accepts(&self.choice(from, number)) {
                    continue;
                }
                let headers = one.possible.headers.iter();
                let files = headers.filter_map(|&header| project.file_of(header));
                left.extend(files.filter(|&file| found.insert(file)));
            }
        }
        found
    }

    /// Some `.c` files that include this one, directly or not: the closest ones, from all the
    /// folders. Each compilation starts from such a file.
    fn around(&self) -> &[View<'p>] {
        self.around.get_or_init(|| {
            let mut found = Vec::new();
            let mut known = HashSet::from([self.id]);
            let mut left = VecDeque::from([self.id]);
            while let Some(file) = left.pop_front() {
                let includers = self.project.included_by(file).iter();
                let includers = includers.map(|&(from, _)| from);
                let (headers, sources): (Vec<_>, Vec<_>) = includers
                    .filter(|&from| known.insert(from))
                    .partition(|&from| self.project.header_of(from).is_some());
                left.extend(headers);
                let step = sources.len().div_ceil(MAX_AROUND - found.len()).max(1);
                let sources = sources.into_iter().step_by(step);
                found.extend(sources.map(|from| View::new(self.project, from)));
                if found.len() == MAX_AROUND {
                    break;
                }
            }
            found
        })
    }

    /// What this file includes, directly or not, that is not in the project.
    fn missing(&self) -> Option<Missing> {
        *self.missing.get_or_init(|| {
            let mut most = self.project.missing(self.id);
            for header in self.seen.iter() {
                if most == Some(Missing::Other) {
                    break;
                }
                let file = self.project.file_of(header);
                most = most.max(file.and_then(|file| self.project.missing(file)));
            }
            most
        })
    }

    /// The headers of the project that have the name of a missing system header: `<stdint.h>` can
    /// be one of them, but usually isn't. In order.
    fn system_headers(&self) -> &[FileId] {
        self.system_headers.get_or_init(|| {
            let all = self.project.system_headers().iter();
            let seen = all.filter(|(file, _)| *file == self.id || self.sees(*file));
            let mut files: Vec<_> = seen.flat_map(|(_, same_name)| same_name).copied().collect();
            files.sort();
            files.dedup();
            files
        })
    }

    /// Whether the file gets the header of the system instead of this one, which has the same name.
    fn has_system_one(&self, header: FileId) -> bool {
        let headers = self.project.headers();
        if !headers.has_search_path(&self.file.includes) {
            return false;
        }
        let mut all = self.project.replaced_headers().iter();
        all.any(|one| {
            let from = &self.project.file(one.file).includes;
            one.same_name.binary_search(&header).is_ok()
                && (one.file == self.id || self.sees_in_all_builds(one.file))
                && headers.is_outside(&self.file.includes, from, &one.include)
        })
    }

    /// When the file really includes another one that it sees. Only the first and the last
    /// `#include` with a condition of each path to it are looked at: without one of each, nothing
    /// reaches it.
    fn reached(&self, file: FileId) -> Rc<Condition> {
        if let Some(known) = self.reached.borrow().get(&file) {
            return known.clone();
        }
        let last = self.last_includes(file, &mut vec![file]);
        let condition = match last {
            Condition::Never => Condition::Never,
            last => Condition::all([last, self.starts_to(file)]),
        };
        let condition = Rc::new(condition);
        let mut reached = self.reached.borrow_mut();
        reached.insert(file, condition.clone());
        condition
    }

    /// When one of the last `#include`s that lead to a file is read. `path` is the headers that
    /// lead from it to the file that is looked for, all without a condition.
    fn last_includes(&self, file: FileId, path: &mut Vec<FileId>) -> Condition {
        let includes = self.project.included_by(file).iter();
        let includes = includes.filter(|&&(from, _)| from == self.id || self.sees(from));
        // Usually, one of them is always read, and the others change nothing.
        let is_choice = |from| from != self.id && self.always_sees(file) && !self.always_sees(from);
        let mut sure = includes.clone().filter(|&&(from, number)| {
            let include = &self.project.file(from).included[number as usize];
            let is_only_this_one = include.possible.headers.len() == 1;
            include.condition == ConditionId::ALWAYS
                && is_only_this_one
                && self.choice(from, number as usize).is_none()
                && (from == self.id || self.sees_in_all_builds(from))
        });
        if sure.clone().any(|&(from, _)| self.is_known_always(from))
            || sure.any(|&(from, _)| !is_choice(from))
        {
            return Condition::Always;
        }
        let mut is_included = false;
        let conditions = includes.filter_map(|&(from, number)| {
            is_included = true;
            let include = &self.project.file(from).included[number as usize];
            let is_for_c = self.project.is_for_c(include.condition);
            is_for_c.then(|| {
                let mut condition = self.project.global_condition(include.condition, from);
                if let Some(choice) = self.choice(from, number as usize) {
                    let header = self.project.header_of(file);
                    let when = header.and_then(|header| choice.when(header));
                    // Never this one, with the folders of this file.
                    let when = when.cloned().unwrap_or(Condition::Never);
                    condition = Condition::all([condition, when]);
                }
                (from, condition)
            })
        });
        let mut all = Vec::new();
        // The conditions of the `#include`s that are only there when another one is some header.
        let mut choices = Vec::new();
        let mut choices_from = Vec::new();
        // The headers of the choices that have a condition.
        let mut sometimes = Vec::new();
        for (from, mut condition) in conditions {
            let is_sure = from == self.id || self.sees_in_all_builds(from);
            if condition == Condition::Always && !is_sure && path.len() < MAX_PATH {
                // The header with the `#include` can itself be left out.
                if path.contains(&from) {
                    continue;
                }
                path.push(from);
                condition = self.last_includes(from, path);
                path.pop();
            }
            if condition == Condition::Never {
                continue;
            }
            if self.always_sees(file) && !self.always_sees(from) {
                // One of them is always there: which one says nothing.
                condition = without_test(&condition, &|text| text.starts_with(OPTION));
            }
            let is_always = condition == Condition::Always;
            if self.always_sees(file) && !self.always_sees(from) {
                if !is_always {
                    sometimes.push(from);
                }
                choices.push(condition);
                choices_from.push(from);
                continue;
            }
            all.push(condition);
            if is_always {
                choices.clear();
                break;
            }
        }
        if all.is_empty()
            || choices.is_empty()
            || self.sees_in_all_builds(file)
            || self.always_sees_one(&choices_from, false)
        {
            // All the headers that it can be lead there. Another way changes nothing.
            let always = choices.iter().position(|one| *one == Condition::Always);
            all.extend(match always {
                Some(at) => {
                    let first = path[0];
                    let mut all = self.sometimes.borrow_mut();
                    all.entry(first).or_default().extend(sometimes);
                    vec![choices.swap_remove(at)]
                }
                None => choices,
            });
        } else {
            all.push(Condition::Defined(format!("{CHOICE}{}", file.index())));
        }
        match (all.is_empty(), is_included) {
            // Only C++ or assembly reads these `#include`s, or nothing does.
            (true, true) => Condition::Never,
            (true, false) => Condition::Always,
            (false, _) => any_of(all),
        }
    }

    /// When at least one `#include` of this file leads to another one.
    fn starts_to(&self, file: FileId) -> Condition {
        let Some(header) = self.project.header_of(file) else {
            return Condition::Always;
        };
        let groups = self.own_includes.get_or_init(|| self.group_includes());
        if groups
            .iter()
            .all(|group| group.condition == ConditionId::ALWAYS)
        {
            return Condition::Always;
        }
        let mut all = Vec::new();
        let mut is_seen = false;
        for group in groups {
            let headers = self.project.headers();
            let seen = group
                .seen
                .get_or_init(|| headers.seen_from(&group.includes));
            if !seen.contains(header) {
                continue;
            }
            if group.condition == ConditionId::ALWAYS {
                return Condition::Always;
            }
            is_seen = true;
            if self.project.is_for_c(group.condition) {
                all.push(self.project.global_condition(group.condition, self.id));
            }
        }
        if is_seen {
            Condition::any(all)
        } else {
            Condition::Always
        }
    }

    fn group_includes(&self) -> Vec<SameCondition> {
        let mut groups: Vec<SameCondition> = Vec::new();
        for (path, included) in self.file.includes.list.iter().zip(&self.file.included) {
            let mut known = groups.iter_mut();
            if let Some(group) = known.find(|group| group.condition == included.condition) {
                group.includes.list.push(path.clone());
                continue;
            }
            groups.push(SameCondition {
                condition: included.condition,
                includes: Includes {
                    path: self.file.includes.path.clone(),
                    list: vec![path.clone()],
                    ..Includes::default()
                },
                seen: OnceCell::new(),
            });
        }
        groups.sort_by_key(|group| group.condition != ConditionId::ALWAYS);
        groups
    }

    /// `around` is the condition of the code that uses the name.
    fn find(
        &self,
        name: NameId,
        kind: UseKind,
        ways: &[Accept],
        offset: Option<usize>,
        around: ConditionId,
    ) -> Links {
        let project = self.project;
        let all = project.declared_as(name);
        let (second, first): (Vec<Place>, Vec<Place>) = match project.is_second(self.id) {
            // For such a file, all of them are the same.
            true => Default::default(),
            false => all.iter().partition(|place| project.is_second(place.file)),
        };
        if second.is_empty() {
            return self.find_among(all, name, kind, ways, offset, around);
        }
        let links = self.find_among(&first, name, kind, ways, offset, around);
        let is_found = !links.list.is_empty() || !links.elsewhere.is_empty();
        // What the file includes says more than a guess.
        let is_seen = || second.iter().any(|place| self.sees(place.file));
        if is_found && (links.kind != LinkKind::CantTell || !is_seen()) {
            return links;
        }
        let mut with_second = self.find_among(all, name, kind, ways, offset, around);
        if with_second.kind == LinkKind::CantTell {
            // A macro or a type of a header that the file doesn't include is only noise.
            let is_possible = |place: Place| {
                let kind = project.declared(place).kind;
                matches!(kind, Kind::Function | Kind::Variable) || self.sees(place.file)
            };
            let is_kept =
                |link: &Link| !project.is_second(link.place.file) || is_possible(link.place);
            with_second.list.retain(is_kept);
        }
        match with_second.list.is_empty() {
            true => links,
            false => with_second,
        }
    }

    /// The same when the name can only be one of these places, in the order of the files.
    fn find_among(
        &self,
        places: &[Place],
        name: NameId,
        kind: UseKind,
        ways: &[Accept],
        offset: Option<usize>,
        around: ConditionId,
    ) -> Links {
        let is_for_c = self.project.is_for_c(around);
        let mut around = self.project.global_condition(around, self.id);
        let given = || self.project.always_given(self.id);
        let given = self.given.get_or_init(given);
        if *given != Condition::Always && can_be_true(&[&around, given], &[]) {
            around = Condition::all([around, given.clone()]);
        }
        let mut last = None;
        for &way in ways {
            let accepted = places.iter().copied().filter(|&place| {
                let declared = self.project.declared(place);
                accepts(kind, declared, way)
            });
            let accepted: Vec<_> = accepted.collect();
            let mut search = Search {
                view: self,
                name,
                around: around.clone(),
                is_for_c,
                is_test: way == Accept::Test,
                found: Vec::new(),
                hiding: 0,
                unordered: Vec::new(),
                impossible: Vec::new(),
                is_order_known: true,
                is_around: false,
            };
            let links = search.run(&accepted, offset);
            if !links.list.is_empty() {
                return self.with_elsewhere(links, name, kind);
            }
            last = last.or(Some(links));
        }
        let links = last.expect("there is at least one way");
        self.with_elsewhere(links, name, kind)
    }

    /// Adds the definitions of the other languages. Two files of a program never define the same name: with several
    /// definitions, the build chooses.
    fn with_elsewhere(&self, mut links: Links, name: NameId, kind: UseKind) -> Links {
        let can_be_symbol = matches!(
            kind,
            UseKind::Call | UseKind::Value | UseKind::PointerCall | UseKind::ValueOrType
        );
        if !can_be_symbol {
            return links;
        }
        let project = self.project;
        let text = project.name(name);
        if project.elsewhere(text).is_empty() {
            return links;
        }
        let is_symbol = |place: Place| {
            let one = project.declared(place);
            one.is_symbol() && !one.is_static()
        };
        let own = links.list.iter().map(|link| link.place);
        let mut is_own = own.clone().filter(|&place| is_symbol(place));
        if is_own.any(|place| place.file == self.id && !project.declared(place).is_weak()) {
            return links;
        }
        // A macro in some builds, and a function in the others.
        let mut all = own.clone();
        let is_macro = all.all(|place| project.declared(place).kind == Kind::Macro);
        let declared = links.declared.iter().any(|&place| is_symbol(place));
        if !links.list.is_empty() && !own.clone().any(is_symbol) && !(is_macro && declared) {
            return links;
        }
        links.elsewhere = project.symbols_for(text, self.file.path(), !links.list.is_empty());
        links.kind = match (links.kind, links.elsewhere.len()) {
            (kind, 0) => kind,
            (LinkKind::Outside, 1) => LinkKind::Certain,
            (LinkKind::Outside | LinkKind::Certain, _) => LinkKind::DependsOnBuild,
            (kind, _) => kind,
        };
        links
    }

    /// The definitions that are linked with this file. `None` when the programs don't say it.
    fn chosen(&self, places: impl IntoIterator<Item = Place>) -> Option<Arc<Chosen>> {
        let candidates = self.candidates(places);
        // A definition in the file itself is found before, but another file can replace a weak one.
        let is_hidden = |one: &Candidate| one.place.file == self.id && !one.is_weak;
        if candidates.len() < 2 || candidates.iter().any(is_hidden) {
            return None;
        }
        let programs = &self.project.programs;
        match self.programs_around() {
            Some(header) => programs.choose_for(header, candidates),
            None => programs.choose(self.id, candidates),
        }
    }

    /// The programs of the files that include this one, when it is a header.
    fn programs_around(&self) -> Option<&'p AroundHeader> {
        let project = self.project;
        let is_header = project.header_of(self.id).is_some() && !project.is_code(self.id);
        is_header.then(|| project.programs_around(self.id))
    }

    /// The definitions that can be linked with this file.
    fn candidates(&self, places: impl IntoIterator<Item = Place>) -> Vec<Candidate> {
        let project = self.project;
        if project.programs.is_empty() {
            return Vec::new();
        }
        let candidates = places.into_iter().filter_map(|place| {
            let declared = project.declared(place);
            let is_linked = matches!(declared.kind, Kind::Function | Kind::Variable)
                && !declared.is_static()
                && project.is_code(place.file)
                && !project.are_apart(self.id, place.file);
            is_linked.then(|| Candidate {
                place,
                is_weak: declared.is_weak(),
                is_always: declared.condition == ConditionId::ALWAYS,
            })
        });
        candidates.collect()
    }

    /// Only the definitions of the programs of this file, when they are known. They don't say anything of the types.
    fn in_programs(&self, mut places: Vec<Place>) -> Vec<Place> {
        if let Some(chosen) = self.chosen(places.iter().copied()) {
            places.retain(|place| chosen.can_be(*place));
        }
        places
    }

    /// A definition usually sees the header that announces it. When some of these ones do, the
    /// others are for other programs. In a header, it can be the file that includes both that sees
    /// it.
    fn of_same_program(&self, places: Vec<Place>, headers: &[FileId]) -> Vec<Place> {
        let chosen = self.chosen(places.iter().copied());
        let chosen = chosen.unwrap_or_default();
        let is_together = |place: &Place| !self.project.are_apart(self.id, place.file);
        let is_any_together = places.iter().any(is_together);
        let is_possible =
            |place: &Place| chosen.can_be(*place) && (!is_any_together || is_together(place));
        let places: Vec<_> = places.into_iter().filter(is_possible).collect();
        let sees = |place: &Place| {
            let is_header = self.project.header_of(place.file).is_some();
            let are_together = |&header: &FileId| self.project.are_together(place.file, header);
            self.sees_any(place.file, headers) || is_header && headers.iter().any(are_together)
        };
        let (kept, others): (Vec<_>, Vec<_>) = places.iter().copied().partition(sees);
        if kept.is_empty() || others.is_empty() {
            return places;
        }
        // This is only a guess: the programs know better.
        let of_others = self.candidates(others);
        let (programs, header) = (&self.project.programs, self.programs_around());
        let of_kept = self.candidates(kept.iter().copied());
        match of_others.is_empty() || programs.are_enough(self.id, header, of_kept, of_others) {
            true => kept,
            false => places,
        }
    }

    /// Whether another file includes one of these headers.
    fn sees_any(&self, file: FileId, headers: &[FileId]) -> bool {
        let seen = self.project.seen_from(file);
        headers.iter().any(|&header| {
            let header = self.project.header_of(header);
            header.is_some_and(|header| seen.contains(header))
        })
    }

    /// The functions that a call through a field can reach, when the types were followed.
    fn possible(&self, used: &Used) -> Option<Links> {
        let pointers = self.project.pointers()?;
        let called = (used.kind == UseKind::FieldCall)
            .then(|| pointers.called(self.project, self.id, used))??;
        let links = called.functions.iter().map(|&place| Link {
            place,
            condition: self.project.condition(place).into_owned(),
        });
        let mut list: Vec<Link> = links.collect();
        self.sort(&mut list);
        Some(Links {
            kind: LinkKind::Possible,
            list,
            elsewhere: Vec::new(),
            declared: Vec::new(),
            is_given: false,
        })
    }

    /// The functions stored in a field with this name, anywhere in the project.
    fn stored_in(&self, field: NameId) -> Links {
        let project = self.project;
        let found = project.stored_functions(field, || find_stored(project, field));
        let mut list = found.to_vec();
        self.sort(&mut list);
        Links {
            kind: LinkKind::CantTell,
            list,
            elsewhere: Vec::new(),
            declared: Vec::new(),
            is_given: false,
        }
    }

    fn sort(&self, list: &mut [Link]) {
        list.sort_by_cached_key(|link| {
            let closeness = self.project.closeness(self.id, link.place.file);
            (std::cmp::Reverse(closeness), link.place)
        });
    }
}

/// What a name can mean.
#[derive(Clone, Copy, PartialEq)]
enum Accept {
    /// Something that is usually written like this.
    Usual,
    /// When there is nothing usual.
    Anything,
    /// In an `#if`, only a macro.
    Test,
}

/// Whether a use can be a use of this.
fn accepts(kind: UseKind, declared: &Declared, way: Accept) -> bool {
    use Kind::*;
    let found = declared.kind;
    let is_strict = way == Accept::Usual;
    let is_value = matches!(found, Function | Variable | EnumValue);
    match kind {
        // `struct NAME a;`, with a macro that gives the name.
        UseKind::Struct | UseKind::Union | UseKind::Enum if found == Macro => {
            !(declared.has_parameters() || is_strict && declared.is_same_name())
        }
        UseKind::Struct => found == Struct || (!is_strict && declared.is_tag()),
        UseKind::Union => found == Union || (!is_strict && declared.is_tag()),
        UseKind::Enum => found == Enum || (!is_strict && declared.is_tag()),
        _ if declared.is_tag() => false,
        _ if way == Accept::Test => found == Macro,
        _ if !is_strict => true,
        _ if declared.is_same_name() => false,
        UseKind::Call => matches!(found, Function | Variable | Macro),
        UseKind::Value | UseKind::PointerCall | UseKind::FieldCall => {
            is_value || (found == Macro && !declared.has_parameters())
        }
        UseKind::Type => found == Typedef || (found == Macro && !declared.has_parameters()),
        UseKind::Macro => found == Macro,
        UseKind::ValueOrType => {
            is_value || found == Typedef || (found == Macro && !declared.has_parameters())
        }
    }
}

impl<'p> Search<'_, 'p> {
    /// `places` is everything that can be the name, in the order of the files.
    fn run(&mut self, places: &[Place], offset: Option<usize>) -> Links {
        let view = self.view;
        let project = view.project;
        let get = |place: &Place| project.declared(*place);
        let is_macro = |place: &&Place| get(place).kind == Kind::Macro;
        let is_code = |place: &&Place| get(place).is_defined() && get(place).kind != Kind::Macro;
        let (own, others): (Vec<_>, Vec<_>) =
            places.iter().partition(|place| place.file == view.id);
        let (mut seen, others): (Vec<Place>, Vec<Place>) = others
            .into_iter()
            .partition(|place: &Place| view.sees(place.file));
        // Nothing is a function and a variable at the same time. When a header defines the variable,
        // it is a field: the header is included inside a struct.
        if seen.iter().any(|place| get(place).kind == Kind::Function) {
            let is_field =
                |one: &Declared| one.kind == Kind::Variable && one.is_defined() && !one.is_static();
            seen.retain(|place| !is_field(get(place)));
        }

        let declared = own.iter().chain(&seen);
        let declared = declared.filter(|place| !get(place).is_defined());
        let mut declared: Vec<_> = declared.copied().collect();

        // 1. The file.
        let macros: Vec<_> = own.iter().filter(is_macro).copied().collect();
        // The macros of the headers that are included after the use.
        let mut late = Vec::new();
        let (macros, are_removed) = match self.order(&macros, &seen, offset) {
            Order::Usual => self.active_macros(view.id, &macros, offset),
            Order::Unknown => {
                self.is_order_known = false;
                self.active_macros(view.id, &macros, offset)
            }
            Order::Known(active, after) => {
                self.is_order_known = active.is_sure;
                late = after;
                let found = active.macros.into_iter();
                let found = found.map(|(place, condition)| Link { place, condition });
                self.found.extend(found);
                // The macros of the headers are already there.
                (Vec::new(), true)
            }
        };
        let own_code = || own.iter().filter(is_code).copied();
        // A macro of a header can give another name to a function of the file.
        let has_macros = !are_removed && seen.iter().any(|place| is_macro(&place));
        if self.add(macros, None) {
            return self.links(declared, true);
        }
        if !has_macros {
            let replacing = self.replacing(&own, &others);
            if self.add(own_code(), None) && replacing.is_empty() {
                return self.links(declared, true);
            }
            if !replacing.is_empty() {
                let files: Vec<_> = seen.iter().map(|place| place.file).collect();
                self.hiding = 0;
                self.is_around = true;
                self.add(view.of_same_program(replacing, &files), None);
                self.is_around = false;
                return self.links(declared, true);
            }
        }
        // 2. Its headers.
        let are_in_one_file = seen.windows(2).all(|pair| pair[0].file == pair[1].file);
        let (always, possible): (Vec<_>, Vec<_>) = seen
            .iter()
            .partition(|place| !are_in_one_file && view.always_sees(place.file));
        let is_order_unknown = !are_removed && !self.is_order_known;
        if is_order_unknown {
            // Each macro can be the last one that is read: none hides the others.
            self.hiding = 0;
            self.add_macros(&always);
            let (hiding, first) = (self.hiding, self.found.len());
            self.hiding = 0;
            self.add_macros(&possible);
            self.unordered = self.found.split_off(first);
            self.hiding = hiding;
        }
        // `#undef A`, then `enum { A };`: the macro hides nothing when it can be removed.
        let mut removed_in = project.undefined_in(self.name).iter();
        let can_be_removed =
            is_order_unknown && removed_in.any(|&file| file == view.id || view.sees(file));
        for (seen, are_always_there) in [(&always, true), (&possible, false)] {
            let hiding = self.hiding;
            let are_sure = are_always_there || are_in_one_file || view.are_known(seen);
            if !are_removed && !is_order_unknown {
                self.add_macros(seen);
            }
            if are_always_there != are_in_one_file {
                self.add(own_code(), None);
            }
            if can_be_removed {
                self.hiding = 0;
            }
            if !are_sure {
                self.hiding = hiding;
            }
            if self.is_covered() {
                return self.links(declared, true);
            }
            let is_covered = self.add(seen.iter().filter(is_code).copied(), None);
            if are_always_there {
                self.keep_possible(|file| view.always_reads(file));
            }
            if are_sure && is_covered {
                return self.links(declared, true);
            }
            if !are_sure {
                self.hiding = hiding;
            }
        }
        // 3. What the other files share.
        let is_shared = |place: &&Place| {
            let one = get(place);
            let is_shared = matches!(one.kind, Kind::Function | Kind::Variable) && !one.is_static();
            one.is_defined() && (is_shared || one.is_tag())
        };
        // Also what this file only reads in some builds: another one can read it in the others.
        let mut again = seen.clone();
        again.retain(|place| !cover(&self.around, &[&view.reached(place.file)]));
        let shared = || others.iter().chain(&again).filter(is_shared).copied();
        if !declared.is_empty() {
            let condition = self.condition_of_any(&declared);
            let always = always.iter().filter(|place| !get(place).is_defined());
            let mut files: Vec<_> = always.map(|place| place.file).collect();
            if files.is_empty() {
                files = declared.iter().map(|place| place.file).collect();
            }
            let shared = view.of_same_program(shared().collect(), &files);
            self.impossible.retain(|link| !shared.contains(&link.place));
            self.is_around = true;
            self.add(shared, Some(&condition));
            self.is_around = false;
        }
        self.hiding = self.found.len();
        let is_included = !project.included_by(view.id).is_empty();
        let is_late = is_included && !late.is_empty();
        if self.is_covered() && !is_late || self.has_found() && !is_included {
            return self.links(declared, true);
        }
        // 4. The files that include this one, and what they see.
        let is_found_before = self.has_found();
        // They can also read before it a header that it only includes after the use.
        self.is_order_known &= late.is_empty();
        self.is_around = true;
        if is_included {
            let same_default = self.default_value();
            let is_same = |place: &&Place| {
                let is_default = || is_default(project, place.file, self.name);
                is_macro(place) && Some(get(place).value) == same_default && is_default()
            };
            let others = others.iter().filter(|place| !is_same(place));
            let around = others.chain(&late).chain(&again).copied();
            let around = around.filter(|place| project.are_together(view.id, place.file));
            let is_always_there = |file: FileId| {
                let mut views = view.around().iter();
                views.all(|view| view.sees_in_all_builds(file))
            };
            let (always, possible): (Vec<Place>, Vec<_>) =
                around.partition(|place| is_always_there(place.file));
            let are_always_there = !always.is_empty();
            self.forget(&again, &always);
            let mut announced = Vec::new();
            // What is always there can have a condition: the rest is for the other builds.
            for around in [always, possible] {
                let (defined, others): (Vec<_>, Vec<_>) = around
                    .into_iter()
                    .partition(|place| get(place).is_defined());
                let mut first = 0;
                if is_late {
                    // Another file can read them first: what is found here doesn't hide them.
                    first = self.found.len();
                    self.hiding = 0;
                }
                self.add(defined, None);
                self.keep_possible(|file| {
                    let views = view.around().iter();
                    let all: Option<Vec<_>> = views.map(|view| view.always_reads(file)).collect();
                    all.map(|all| all.concat())
                });
                announced.extend(others);
                if self.is_covered_from(first) || !announced.is_empty() {
                    break;
                }
            }
            if !announced.is_empty() {
                let files: Vec<_> = announced.iter().map(|place| place.file).collect();
                declared.extend(announced);
                let shared = view.of_same_program(shared().collect(), &files);
                self.add(shared, None);
            }
            if self.has_found() {
                // When only some of these files define a macro, the others see `#ifdef` without it,
                // or `IS_ENABLED(CONFIG_A)` where the build gives it.
                let can_be_missing = || self.is_test || self.can_be_from_build();
                let is_sure = is_found_before || are_always_there || !can_be_missing();
                return self.links(declared, is_sure);
            }
        }
        // The project has its own `stdint.h`, but the file gets `<stdint.h>` from the system: a name
        // of the first one comes from the second one.
        let is_from_system = |file: FileId| {
            let mut around = view.around().iter();
            view.has_system_one(file)
                || is_included && around.len() > 0 && around.all(|view| view.has_system_one(file))
        };
        let mut defined = others.iter().filter(|place| get(place).is_defined());
        if !self.has_found() && defined.any(|place| is_from_system(place.file)) {
            return self.links(declared, true);
        }
        // 5. The rest of the project. A guess hides nothing.
        self.add(view.in_programs(shared().collect()), None);
        self.hiding = 0;
        let is_in = |place: &&Place, headers: &[FileId]| {
            get(place).is_defined() && headers.binary_search(&place.file).is_ok()
        };
        let own_headers = others
            .iter()
            .filter(|place| is_in(place, view.system_headers()));
        self.add(own_headers.copied(), None);
        self.hiding = 0;
        if view.missing() == Some(Missing::Other) {
            let from_headers = others
                .iter()
                .filter(|place| get(place).is_defined() && project.header_of(place.file).is_some());
            self.add(from_headers.copied(), None);
        }
        self.links(declared, view.missing().is_none())
    }

    /// The definitions that can replace the ones of the file, when these are weak. Between two weak ones, the first one
    /// that is linked stays.
    fn replacing(&self, own: &[Place], others: &[Place]) -> Vec<Place> {
        let project = self.view.project;
        let is_code = |place: &&Place| {
            let kind = project.declared(**place).kind;
            matches!(kind, Kind::Function | Kind::Variable)
                && project.declared(**place).is_defined()
        };
        let mut own = own.iter().filter(is_code).peekable();
        if own.peek().is_none() || !own.all(|place| project.declared(*place).is_weak()) {
            return Vec::new();
        }
        let others = others.iter().filter(is_code).filter(|place| {
            let declared = project.declared(**place);
            !declared.is_static() && project.is_code(place.file)
        });
        others.copied().collect()
    }

    /// Whether a file that includes this one never sees the macros that were found, and the build
    /// can give them to it: other files use them without any definition.
    fn can_be_from_build(&self) -> bool {
        let (view, project) = (self.view, self.view.project);
        let found = || self.found.iter().map(|link| link.place);
        let mut around = view.around().iter();
        found().all(|place| project.declared(place).kind == Kind::Macro)
            && project.is_from_build(self.name)
            && around.any(|view| {
                let mut files = found().map(|place| place.file);
                files.all(|file| file != view.id && !view.sees(file))
            })
    }

    /// The value that the headers of the file give to the macro in all the builds, when they only
    /// give a default one. The same default value in another header then changes nothing.
    fn default_value(&self) -> Option<u32> {
        let project = self.view.project;
        let mut values = self.found.iter().map(|link| {
            let declared = project.declared(link.place);
            let is_macro = declared.kind == Kind::Macro;
            let is_default = is_macro && is_default(project, link.place.file, self.name);
            is_default.then_some(declared.value)
        });
        let value = values.next()??;
        if values.any(|other| other != Some(value)) {
            return None;
        }
        let conditions = self.found.iter().map(|link| {
            let is_name = |text: &str| self.is_name(text);
            replace_tests(&link.condition, &is_name, &Condition::Never)
        });
        let conditions: Vec<_> = conditions.collect();
        cover(&self.around, &conditions.iter().collect::<Vec<_>>()).then_some(value)
    }

    /// Before looking again for what was only found in some builds: `always` is there in all of
    /// them, and the rest was maybe left out.
    fn forget(&mut self, places: &[Place], always: &[Place]) {
        self.impossible.retain(|link| !places.contains(&link.place));
        let is_again = |place: &Place| places.contains(place) && always.contains(place);
        self.found.retain(|link| !is_again(&link.place));
        self.unordered.retain(|link| !is_again(&link.place));
        self.hiding = self.hiding.min(self.found.len());
    }

    /// Adds the macros that these headers define.
    fn add_macros(&mut self, places: &[Place]) {
        let project = self.view.project;
        let macros = places.iter().copied();
        let macros = macros.filter(|&place| project.declared(place).kind == Kind::Macro);
        let macros: Vec<_> = macros.collect();
        let by_file = macros.chunk_by(|one, other| one.file == other.file);
        let active = by_file.flat_map(|macros| {
            let (active, _) = self.active_macros(macros[0].file, macros, None);
            active
        });
        let active: Vec<_> = active.collect();
        self.add(active, None);
    }

    /// Adds the definitions that can be compiled together with the use. `around` is what they
    /// need in addition. True when all the builds are covered.
    fn add(&mut self, places: impl IntoIterator<Item = Place>, around: Option<&Condition>) -> bool {
        let project = self.view.project;
        // What was found before hides the rest.
        let hidden = (1..MAX_HIDING).contains(&self.hiding).then(|| {
            let found = self.found[..self.hiding]
                .iter()
                .map(|link| link.condition.clone());
            Condition::any(found).negated()
        });
        for place in places {
            if self.is_known(place) {
                continue;
            }
            let own = project.declared(place).condition;
            let is_read = project.is_for_c(own) || !self.is_for_c;
            let mut condition = self.condition_of(place);
            if self.is_around {
                // `#ifndef A`: nothing says which of the files is read first.
                let name = project.name(self.name);
                let mark = Condition::Defined(format!("{name}{MARK}{}", place.file.index()));
                condition = replace_tests(&condition, &|text| self.is_name(text), &mark);
            }
            let mut parts = vec![condition];
            parts.extend(around.cloned());
            parts.extend(hidden.clone());
            // The files that include this one can read it for another reason.
            if !self.is_around && self.view.sees(place.file) && place.file != self.view.id {
                let reached = self.view.reached(place.file);
                // C++ code can use what C never reads.
                if self.is_for_c || *reached != Condition::Never {
                    parts.push((*reached).clone());
                }
            }
            if !self.is_around && self.is_replaced(place) {
                parts.push(Condition::Defined(format!(
                    "{CHOICE}{}",
                    place.file.index()
                )));
            }
            let link = Link {
                place,
                condition: Condition::all(parts),
            };
            let is_always = link.condition == Condition::Always;
            if is_always || is_read && can_be_true(&[&self.around, &link.condition], &[]) {
                self.found.push(link);
            } else {
                self.impossible.push(link);
            }
        }
        self.hiding = self.found.len();
        self.is_covered()
    }

    /// Whether a header that a doubtful `#include` can be gives the name in another way, itself or
    /// with what it includes, and only includes this file in the other builds.
    fn is_replaced(&self, place: Place) -> bool {
        let (view, project) = (self.view, self.view.project);
        let sometimes = view.sometimes.borrow();
        let Some(headers) = sometimes.get(&place.file).filter(|all| !all.is_empty()) else {
            return false;
        };
        let mut others = project.declared_as(self.name).iter().filter(|other| {
            other.file != place.file
                && view.sees(other.file)
                && project.declared(**other).is_defined()
        });
        others.any(|other| {
            let mut headers = headers.iter();
            headers.any(|&header| header == other.file || view.sees_any(header, &[other.file]))
        })
    }

    /// `int a;` then `int a = 1;` are the same variable, and a macro can give the same function
    /// several times. The last one is kept, but it is better when it isn't only another name.
    fn is_known(&mut self, place: Place) -> bool {
        let project = self.view.project;
        let new = project.declared(place);
        let known = self.found.iter_mut().chain(&mut self.unordered);
        for link in known.chain(&mut self.impossible) {
            if link.place == place {
                return true;
            }
            if link.place.file != place.file {
                continue;
            }
            let known = project.declared(link.place);
            let is_same = known.kind == new.kind
                && (known.start() == new.start()
                    || (new.kind == Kind::Variable && known.condition == new.condition));
            if is_same {
                if known.is_alias() || !new.is_alias() {
                    link.place = place;
                }
                return true;
            }
        }
        false
    }

    /// When a type or a function is always there, a second one would be an error. So the others
    /// are never compiled with it, even if their conditions don't say it. Only a macro can hide it.
    ///
    /// `always_reads` is [`View::always_reads`]. What the headers that it returns lead to can replace
    /// the type: `asm/types.h` often includes one header or another one.
    fn keep_possible(&mut self, always_reads: impl Fn(FileId) -> Option<Vec<FileId>>) {
        let project = self.view.project;
        let is_macro = |link: &Link| project.declared(link.place).kind == Kind::Macro;
        let can_be_sure = |link: &Link| !is_macro(link) && link.condition == Condition::Always;
        if self.found.len() > 1 {
            let mut files: Vec<_> = self.found.iter().filter(|link| can_be_sure(link)).collect();
            files.dedup_by_key(|link| link.place.file);
            let files = files.iter().map(|link| link.place.file);
            let sure = files.filter_map(|file| Some((file, always_reads(file)?)));
            let sure: Vec<_> = sure.collect();
            if !sure.is_empty() {
                let is_sure = |link: &Link| {
                    let mut sure = sure.iter();
                    can_be_sure(link) && sure.any(|(file, _)| *file == link.place.file)
                };
                let can_replace = |link: &Link| {
                    let mut headers = sure.iter().flat_map(|(_, headers)| headers);
                    let file = link.place.file;
                    headers.any(|&header| header == file || self.view.sees_any(header, &[file]))
                };
                self.found
                    .retain(|link| is_macro(link) || is_sure(link) || can_replace(link));
            }
        }
        self.hiding = self.found.len();
    }

    fn has_found(&self) -> bool {
        !(self.found.is_empty() && self.unordered.is_empty())
    }

    fn is_covered(&self) -> bool {
        self.is_covered_from(0)
    }

    /// The same, only with what was found after the first ones.
    fn is_covered_from(&self, first: usize) -> bool {
        let hiding = self.found[..self.hiding].iter().skip(first);
        let conditions: Vec<_> = hiding.map(|link| &link.condition).collect();
        cover(&self.around, &conditions)
    }

    /// When a definition is compiled. After a `#define A`, what is under `#ifndef A` is not there.
    fn condition_of(&self, place: Place) -> Condition {
        let project = self.view.project;
        let declared = project.declared(place);
        let condition = project.global_condition(declared.condition, place.file);
        let name = &project.marked(self.name, place.file);
        if declared.kind != Kind::Macro || !tests(&condition, name) {
            return condition;
        }
        let file = project.file(place.file);
        let is_removed = file.undefined.iter().any(|&(name, _)| name == self.name);
        let before = project.declared_as(self.name).iter().filter(|other| {
            let is_before = other.file == place.file && other.number < place.number;
            is_before && project.declared(**other).kind == Kind::Macro
        });
        let before: Vec<_> = before.copied().collect();
        if is_removed || before.len() > MAX_BEFORE {
            return condition;
        }
        let before = before.into_iter().map(|place| self.condition_of(place));
        // The mark says that it is before this file: the code can test the macro after it.
        let is_defined = Condition::any(
            [Condition::Defined(format!("{name}{MARK}"))]
                .into_iter()
                .chain(before),
        );
        replace_test(&condition, name, &is_defined)
    }

    /// `own` are the definitions of the macro in the file, and `seen` everything with this name in
    /// its headers.
    fn order(&self, own: &[Place], seen: &[Place], offset: Option<usize>) -> Order {
        let (view, project) = (self.view, self.view.project);
        let is_macro = |place: &&Place| project.declared(**place).kind == Kind::Macro;
        let mut files: Vec<_> = seen.iter().filter(is_macro).map(|one| one.file).collect();
        let removed_in = project.undefined_in(self.name).iter();
        let removed_in = removed_in.filter(|&&file| file != view.id && view.sees(file));
        let removed_in: Vec<_> = removed_in.copied().collect();
        if files.is_empty() && (own.is_empty() || removed_in.is_empty()) {
            return Order::Usual;
        }
        let Some(offset) = offset else {
            // In a `#define`, the name is only replaced where the macro is used.
            return if removed_in.is_empty() {
                Order::Usual
            } else {
                Order::Unknown
            };
        };
        let undefined = view.file.undefined.iter();
        let undefined = undefined.filter(|(name, _)| *name == self.name);
        let undefined = undefined.map(|&(_, start)| start as usize);
        let defined = own.iter().map(|&place| project.declared(place).start());
        let first = undefined.chain(defined).chain([offset]).min();
        let first = first.expect("there is the offset");
        let includes = view.file.includes.list.iter().zip(&view.file.included);
        let includes = || includes.clone().rev();
        let is_after = |start: usize| {
            includes()
                .next()
                .is_some_and(|(last, _)| last.start > start)
        };
        files.sort();
        files.dedup();
        // With several definitions, the last one that is read stays, or the first one with
        // `#ifndef A`. Many of them are nearly always for different builds.
        let is_choice = !removed_in.is_empty() || (2..=MAX_ORDERED).contains(&files.len());
        if !is_choice && !is_after(first) {
            return Order::Usual;
        }
        files.extend(&removed_in);
        files.sort();
        files.dedup();
        let changing = files.iter().map(|&file| Changing {
            file,
            leading: project.includers(file),
            is_default: is_default(project, file, self.name),
            is_left_out: false,
        });
        let changing: Vec<_> = changing.collect();
        let leads_after = |start: usize| {
            let mut after = includes().take_while(|(path, _)| path.start > start);
            after.any(|(_, one)| {
                let headers = one.possible.headers.iter();
                let mut files = headers.filter_map(|&header| project.file_of(header));
                files.any(|file| changing.iter().any(|one| one.leading.contains(file)))
            })
        };
        if !is_choice && !leads_after(first) {
            return Order::Usual;
        }
        // A header can be read again after what it includes.
        let is_header = project.header_of(view.id).is_some();
        let is_read_again = is_header && view.file.can_be_read_again && leads_after(offset);
        if first == offset
            && !is_read_again
            && let Some(order) = self.order_without_reading(&changing, offset)
        {
            return order;
        }
        let around = (&self.around, self.is_for_c);
        let active = |offset| active_at(project, (view.id, offset), self.name, around, &changing);
        let Some(found) = active(offset) else {
            return Order::Unknown;
        };
        if is_read_again {
            let is_same = active(usize::MAX).is_some_and(|last| last.macros == found.macros);
            if !is_same {
                return Order::Unknown;
            }
        }
        if !is_header {
            return Order::Known(found, Vec::new());
        }
        let before = includes().filter(|(path, _)| path.start < offset);
        let before: Vec<_> = before.flat_map(|(_, one)| &one.possible.headers).collect();
        let is_before = |file: FileId| {
            let leading = project.includers(file);
            let mut files = before.iter().filter_map(|&&header| project.file_of(header));
            files.any(|file| leading.contains(file))
        };
        // Another file can have read before this one what is not there in all the builds.
        let is_active = |place: &Place| found.macros.iter().any(|(active, _)| active == place);
        let conditions: Vec<_> = found.macros.iter().map(|(_, when)| when).collect();
        let is_covered = cover(&self.around, &conditions);
        let late = seen.iter().filter(is_macro);
        let late = late
            .filter(|place| !is_before(place.file) || !is_covered && !is_active(place))
            .copied()
            .collect();
        Order::Known(found, late)
    }

    /// Reading the lines in order is slow, and most of the time it is not needed.
    fn order_without_reading(&self, changing: &[Changing<'p>], offset: usize) -> Option<Order> {
        let (view, project) = (self.view, self.view.project);
        let real: Vec<_> = changing.iter().filter(|one| !one.is_default).collect();
        // What a header gives by itself, when it defines the macro in all the builds.
        let alone = |one: &Changing| {
            let around = (&self.around, self.is_for_c);
            let found = active_at(project, (one.file, usize::MAX), self.name, around, &[])?;
            let conditions: Vec<_> = found.macros.iter().map(|(_, when)| when).collect();
            cover(&self.around, &conditions).then_some(found)
        };
        // Only one header really gives a value, and it is read for sure: a default value before it
        // is replaced, and a default value after it does nothing.
        if let [one] = real[..]
            && view.is_read_before(one.file, offset, &self.around)
            && let Some(found) = alone(one)
        {
            return Some(Order::Known(found, Vec::new()));
        }
        // Never in the same build.
        let is_removed = |one: &Changing| project.undefined_in(self.name).contains(&one.file);
        if changing.len() > 1 && !changing.iter().any(is_removed) {
            let conditions = changing.iter().map(|one| {
                let macros = project.macros_in(one.file, self.name);
                let macros = macros.map(|place| {
                    let condition = project.declared(place).condition;
                    project.global_condition(condition, place.file)
                });
                Condition::all([Condition::any(macros), (*view.reached(one.file)).clone()])
            });
            if are_all_opposite(&conditions.collect::<Vec<_>>()) {
                return Some(Order::Usual);
            }
        }
        // Some depend on which header an `#include` is: `<asm/page.h>`, which every architecture
        // has. The order doesn't say it, unless another header replaces them all.
        let mut included = view.file.includes.list.iter().zip(&view.file.included);
        let is_one_before = included.any(|(path, one)| {
            let headers = one.possible.headers.iter();
            let mut files = headers.filter_map(|&header| project.file_of(header));
            let leads = |file| changing.iter().any(|one| one.leading.contains(file));
            path.start < offset && files.any(leads)
        });
        let real = real.into_iter();
        let (sure, choices): (Vec<_>, Vec<_>) = real.partition(|one| view.always_sees(one.file));
        let is_unknown =
            is_one_before && !choices.is_empty() && sure.iter().all(|one| alone(one).is_none());
        is_unknown.then_some(Order::Unknown)
    }

    /// Among the definitions of the macro in one file, those that are still there at an offset,
    /// or at its end. Also whether nothing before this file matters, because of them or of an
    /// `#undef`.
    fn active_macros(
        &self,
        file: FileId,
        macros: &[Place],
        offset: Option<usize>,
    ) -> (Vec<Place>, bool) {
        let project = self.view.project;
        let content = project.file(file);
        // In a `#define`, the name is only replaced where the macro is used.
        let is_in_macro = file == self.view.id && offset.is_none();
        if is_in_macro {
            return (macros.to_vec(), false);
        }
        let undefined = content.undefined.iter();
        let undefined = undefined.filter(|(name, _)| *name == self.name);
        let undefined = undefined.map(|&(_, start)| (start as usize, None));
        let defined = macros.iter();
        let defined = defined.map(|&place| (project.declared(place).start(), Some(place)));
        let mut changes: Vec<_> = undefined.chain(defined).collect();
        changes.retain(|(start, _)| offset.is_none_or(|offset| *start < offset));
        changes.sort();
        let mut conditions: Vec<Condition> = Vec::new();
        let mut active = Vec::new();
        for (start, place) in changes.into_iter().rev() {
            conditions.push(match place {
                Some(place) => self.condition_of(place),
                None => project.global_condition(content.condition_at(start), file),
            });
            active.extend(place);
            if cover(&self.around, &conditions.iter().collect::<Vec<_>>()) {
                return (active, true);
            }
        }
        (active, false)
    }

    /// When at least one of these declarations is there.
    fn condition_of_any(&self, places: &[Place]) -> Condition {
        let mut all = Vec::new();
        for place in places {
            let project = self.view.project;
            let own = project.global_condition(project.declared(*place).condition, place.file);
            let condition = if place.file == self.view.id {
                own
            } else {
                Condition::all([own, (*self.view.reached(place.file)).clone()])
            };
            if condition == Condition::Always {
                return condition;
            }
            all.push(condition);
        }
        any_of(all)
    }

    /// Whether this is a macro or a `static` function, and another function or a variable is
    /// declared in the builds that don't have it.
    fn is_declared_without(&self, link: &Link, declared: &[Place]) -> bool {
        let project = self.view.project;
        let found = project.declared(link.place);
        let is_other = |place: &&Place| {
            let declared = project.declared(**place);
            matches!(declared.kind, Kind::Function | Kind::Variable) && !declared.is_static()
        };
        (found.kind == Kind::Macro || found.is_static())
            && link.condition != Condition::Always
            && declared.iter().filter(is_other).any(|&place| {
                let condition = self.condition_of_any(&[place]);
                can_be_true(&[&self.around, &condition], &[&link.condition])
            })
    }

    /// Whether this is the name, maybe with the mark of a file.
    fn is_name(&self, text: &str) -> bool {
        let rest = text.strip_prefix(self.view.project.name(self.name));
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(MARK))
    }

    /// Two projects can have their own `./configure`, that decide the same name: the conditions then
    /// say which one it is.
    fn name_templates(&self, list: &mut [Link]) {
        let mut options = Vec::new();
        for link in &*list {
            build_options(&link.condition, &mut options);
        }
        let name = |option: &str| option.split(MARK).next().map(str::to_owned);
        let is_repeated = |option: &&str| {
            let mut same = options.iter().filter(|other| name(other) == name(option));
            same.nth(1).is_some()
        };
        let repeated = options.iter().copied().filter(is_repeated);
        let repeated: Vec<_> = repeated.map(str::to_owned).collect();
        for option in repeated {
            let shown = self.view.project.with_template(&option);
            for link in &mut *list {
                link.condition = replace_test(&link.condition, &option, &shown);
            }
        }
    }

    /// Adds when the file of each definition is compiled, except what is already true for the file that uses it.
    fn add_files(&self, list: &mut [Link]) {
        let (view, project) = (self.view, self.view.project);
        let own = project.compiled(view.id).map(|own| &own.condition);
        for link in list.iter_mut().filter(|link| link.place.file != view.id) {
            let Some(compiled) = project.compiled(link.place.file) else {
                continue;
            };
            let known = own.into_iter().chain([&link.condition]).cloned();
            let when = when_known(&compiled.condition, &Condition::all(known));
            if when != Condition::Always {
                let condition = when_known(&link.condition, &compiled.condition);
                link.condition = Condition::all([condition, when]);
            }
        }
    }

    /// Says in which programs each definition is used, when they don't all take the same one.
    fn add_programs(&self, list: &mut [Link], chosen: &Chosen) {
        /// How many of them are named.
        const SHOWN: usize = 3;
        let mut all = chosen.taken.iter().map(|(_, programs)| programs);
        let first = all.next();
        if !chosen.is_complete || all.all(|programs| Some(programs) == first) {
            return;
        }
        for link in list {
            let Some(programs) = chosen.programs(link.place) else {
                continue;
            };
            let names = programs.iter();
            let names = names.map(|&program| self.view.project.programs.name(program));
            let mut names: Vec<_> = names.collect();
            // The same one can be made in two ways.
            names.sort();
            names.dedup();
            let more = names.len().saturating_sub(SHOWN);
            names.truncate(SHOWN);
            let mut text = format!("{OPTION}in {}", names.join(", "));
            if more > 0 {
                text += &format!(" and {more} other{}", if more > 1 { "s" } else { "" });
            }
            link.condition = Condition::all([link.condition.clone(), Condition::Test(text)]);
        }
    }

    fn links(&mut self, declared: Vec<Place>, is_sure: bool) -> Links {
        let mut list = std::mem::take(&mut self.found);
        list.append(&mut self.unordered);
        let name = self.view.project.name(self.name);
        let are_in_one_file = |list: &[Link]| {
            let mut files = list.iter().map(|link| link.place.file);
            files.all(|file| file == list[0].place.file)
        };
        if !are_in_one_file(&list) {
            // `#ifndef A` around several `#define A`: the first one that is read decides, not the
            // build.
            for link in &mut list {
                link.condition = without_test(&link.condition, &|text| self.is_name(text));
            }
        }
        // What is never built with this file is for other builds.
        let project = self.view.project;
        let is_together = |link: &Link| !project.are_apart(self.view.id, link.place.file);
        if list.len() > 1 && list.iter().any(is_together) {
            list.retain(is_together);
        }
        if list.len() > 1 {
            self.add_files(&mut list);
        }
        let chosen = self.view.chosen(list.iter().map(|link| link.place));
        let chosen = chosen.unwrap_or_default();
        list.retain(|link| chosen.can_be(link.place));
        // The programs say nothing more when each definition already has its own condition.
        if !have_opposite_conditions(project, &list, &Chosen::default()) {
            self.add_programs(&mut list, &chosen);
        }
        let have_opposite = |list: &[Link]| have_opposite_conditions(project, list, &chosen);
        let has_choice = without_choices(&mut list);
        // Which header an `#include` is changes nothing for definitions that are never together.
        let is_sure = is_sure && !(has_choice && list.len() > 1 && !have_opposite(&list));
        // `strlcpy` can come from the project, or from the system when it has one.
        let can_be_outside = declared.is_empty()
            && matches!(&list[..], [link] if !cover(&self.around, &[&link.condition]))
            && self.view.missing().is_some()
            && self.view.project.is_outside(self.name);
        let doubts = list.iter().map(|link| self.view.doubt(link.place.file));
        let doubts: Vec<_> = doubts.collect();
        let is_sure = is_sure && self.is_order_known && !doubts.contains(&Doubt::Unknown);
        let is_possible = !list.is_empty();
        if !is_possible {
            list = std::mem::take(&mut self.impossible);
            without_choices(&mut list);
        }
        let mut kind = match &list[..] {
            [] => LinkKind::Outside,
            _ if !is_sure || !is_possible => LinkKind::CantTell,
            [_] if !can_be_outside => LinkKind::Certain,
            list if have_opposite(list) => LinkKind::DependsOnBuild,
            _ => LinkKind::CantTell,
        };
        if kind == LinkKind::Certain {
            // `./configure` decides: `#undef A` or `#if @A@` in a template.
            let is_from_build = |text: &str| {
                text.starts_with(BUILD) || text.contains('@') && !text.starts_with(OPTION)
            };
            if doubts.contains(&Doubt::Build)
                || any_text(&list[0].condition, &is_from_build)
                || self.is_declared_without(&list[0], &declared)
            {
                kind = LinkKind::DependsOnBuild;
            }
        }
        // Without `-DUSE_JEMALLOC`, it is what is found here, or nothing.
        let is_given = self.view.project.is_given(self.name, self.view.id)
            && !matches!(&list[..], [link] if self.is_always_defined(link));
        if is_given && matches!(kind, LinkKind::Certain | LinkKind::Outside) {
            kind = LinkKind::DependsOnBuild;
        }
        self.view.sort(&mut list);
        let are_in_one_file = are_in_one_file(&list);
        self.name_templates(&mut list);
        for link in &mut list {
            link.condition = Project::without_marks(&link.condition);
            // `A || !A`, when a header is included on both sides of an `#ifdef`.
            if matches!(link.condition, Condition::Any(_))
                && cover(&Condition::Always, &[&link.condition])
            {
                link.condition = Condition::Always;
            }
            // `#ifndef A` around `#define A` says nothing when no other file defines it.
            if are_in_one_file && tests(&link.condition, name) {
                let condition = replace_test(&link.condition, name, &Condition::Never);
                // `#ifdef A` around it: something else defines it first.
                if condition != Condition::Never && !is_given {
                    link.condition = condition;
                }
            }
        }
        Links {
            kind,
            list,
            elsewhere: Vec::new(),
            declared,
            is_given,
        }
    }

    /// Whether this is a macro that replaces the one of the build, if there is one.
    fn is_always_defined(&self, link: &Link) -> bool {
        self.view.project.declared(link.place).kind == Kind::Macro
            && link.condition == Condition::Always
    }
}

fn find_stored(project: &Project, field: NameId) -> Vec<Link> {
    let mut views: HashMap<FileId, View> = HashMap::new();
    let mut list: Vec<Link> = Vec::new();
    for &(file, number) in project.stored_in(field) {
        let view = views
            .entry(file)
            .or_insert_with(|| View::new(project, file));
        let links = view.links(&view.file.uses[number as usize]);
        for link in links.iter().flat_map(|links| &links.list) {
            let is_function = project.declared(link.place).kind == Kind::Function;
            if is_function && !list.iter().any(|known| known.place == link.place) {
                list.push(link.clone());
            }
        }
    }
    list
}

/// The same condition where another one is `known` to be true, without what it already says: `!A` for `!(A && B)` when
/// `B` is known.
fn when_known(condition: &Condition, known: &Condition) -> Condition {
    let list = |parts: &[Condition]| {
        let parts = parts.iter().map(|part| when_known(part, known));
        parts.collect::<Vec<_>>()
    };
    match condition {
        condition if cover(known, &[condition]) => Condition::Always,
        condition if are_opposite(known, condition) => Condition::Never,
        Condition::Not(inner) => when_known(inner, known).negated(),
        Condition::All(parts) => Condition::all(list(parts)),
        Condition::Any(parts) => Condition::any(list(parts)),
        other => other.clone(),
    }
}

/// Whether the build files say that it is a header of the project in all the builds.
fn is_inside(choice: &KnownChoice) -> bool {
    choice.as_ref().is_some_and(|choice| choice.is_inside())
}

/// Removes the tests whose result is which header an `#include` is: nothing says it. Returns whether
/// there was one.
fn without_choices(list: &mut [Link]) -> bool {
    let is_choice = |text: &str| text.starts_with(CHOICE);
    let mut has_choice = false;
    for link in list {
        if has_test(&link.condition, &is_choice) {
            link.condition = without_test(&link.condition, &is_choice);
            has_choice = true;
        }
    }
    has_choice
}

/// Whether two of these definitions are never in the same build: their conditions say it, or their
/// files are never compiled together, or linked together.
fn have_opposite_conditions(project: &Project, list: &[Link], chosen: &Chosen) -> bool {
    list.len() <= MAX_COMPARED
        && list.iter().enumerate().all(|(at, one)| {
            let mut others = list[at + 1..].iter();
            others.all(|other| {
                are_opposite(&one.condition, &other.condition)
                    || project.are_apart(one.place.file, other.place.file)
                    || chosen.are_apart(one.place, other.place)
            })
        })
}

/// Whether two of these conditions are never true together.
fn are_all_opposite(list: &[Condition]) -> bool {
    list.iter().enumerate().all(|(at, one)| {
        let mut others = list[at + 1..].iter();
        others.all(|other| are_opposite(one, other))
    })
}
