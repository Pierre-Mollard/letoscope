//! One build, among all those that the project can have: what is in it, what isn't, and what nobody can tell.
//!
//! The index doesn't change: a build only gives a value to the tests of the conditions. A value that isn't sure stays unknown,
//! since saying that some code is left out when the build compiles it is the worst mistake here.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use c_parser::{Condition, Source, TokenKind};

use crate::expression::{Context, Expression};
use crate::file::Kind;
use crate::logic::{OPTION, has_test};
use crate::names::NameId;
use crate::project::{FileId, Files, Place, Project};
use crate::view::{Link, LinkKind, Links};

/// Macros with their values. A value that isn't known is empty.
pub type Values = HashMap<Box<str>, Box<str>>;

/// What is known of a build. The caller finds it: this crate knows no build tool.
#[derive(Clone, Debug, Default)]
pub struct GivenBuild {
    /// The macros that every file gets, with their values.
    pub macros: Values,
    /// All the macros that start like this are known: those that are not in `macros` are not defined. `CONFIG_`
    pub complete: Vec<Box<str>>,
    /// Those that start like this and that nobody knows, with the options of the same names.
    pub unclear: HashSet<Box<str>>,
    /// The macros that say whether another one is defined, and what can be added to its name: `IS_ENABLED(CONFIG_A)` is for
    /// `CONFIG_A` or `CONFIG_A_MODULE`.
    pub enabled: Vec<(Box<str>, Vec<Box<str>>)>,
    /// The options of the build files. Those that start like one of `complete` and are not there have no value.
    pub options: Values,
    /// Whether each file is compiled, from its path. The others are not known.
    pub files: HashMap<Box<str>, bool>,
    /// The macros that some files get alone, from their paths.
    pub own: HashMap<Box<str>, Values>,
    /// The macros that the build files or the compiler can give, and that no file gets in this build.
    pub not_given: HashSet<Box<str>>,
    /// The whole command of each file is known: a macro that isn't in it is not given.
    pub has_commands: bool,
    /// The folders that this build never reads: those of the other processors.
    pub outside: Vec<Box<str>>,
    /// Those of the processor: 32 or 64. `None` when nothing says it.
    pub bits: Option<u8>,
}

/// The project, as one build sees it.
pub struct Selected<'p> {
    project: &'p Project,
    given: Arc<GivenBuild>,
    /// Gives the text of a file, for the values of the macros.
    read: &'p dyn Fn(&str) -> Option<Arc<[u8]>>,
    /// Whether the headers of the system have a name.
    is_system: &'p dyn Fn(&str) -> bool,
    known: RefCell<HashMap<(NameId, FileId, FileId), Macro>>,
    /// What each file reads in this build.
    read_by: RefCell<HashMap<FileId, Rc<ReadFiles>>>,
    /// The macros whose definition is being searched.
    busy: RefCell<Vec<NameId>>,
    left: Cell<usize>,
}

/// The files that a file includes, directly or not.
struct ReadFiles {
    surely: Files,
    /// With those that nobody can tell.
    maybe: Files,
}

/// Some code, in a file that the compiler reads for another one.
#[derive(Clone, Copy)]
struct At {
    /// The file that is compiled. It gives its macros to the headers that it includes.
    unit: FileId,
    file: FileId,
    offset: usize,
}

/// What a macro is, at some place.
#[derive(Clone, Debug, Default)]
pub(crate) struct Macro {
    pub is_defined: Option<bool>,
    /// `None` when it isn't sure.
    pub value: Option<Arc<Body>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Body {
    pub parameters: Option<Vec<String>>,
    pub text: String,
}

/// The macros that can be looked at to answer one question.
const MOST: usize = 5000;
/// How many macros can be inside each other.
const DEEPEST: usize = 24;

impl Macro {
    const NOWHERE: Self = Self {
        is_defined: Some(false),
        value: None,
    };

    fn of_text(text: &str) -> Self {
        Self {
            is_defined: Some(true),
            value: Some(Arc::new(Body {
                parameters: None,
                text: text.to_owned(),
            })),
        }
    }
}

/// `false` when one of them is, `None` when one of them isn't known.
pub(crate) fn all_of(parts: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut is_known = true;
    for part in parts {
        match part {
            Some(false) => return Some(false),
            Some(true) => {}
            None => is_known = false,
        }
    }
    is_known.then_some(true)
}

impl<'p> Selected<'p> {
    pub fn new(
        project: &'p Project,
        given: Arc<GivenBuild>,
        read: &'p dyn Fn(&str) -> Option<Arc<[u8]>>,
        is_system: &'p dyn Fn(&str) -> bool,
    ) -> Self {
        Self {
            project,
            given,
            read,
            is_system,
            known: RefCell::default(),
            read_by: RefCell::default(),
            busy: RefCell::default(),
            left: Cell::new(MOST),
        }
    }

    /// Whether this build compiles a file, or can read it when it is a header.
    pub fn has_file(&self, file: FileId) -> Option<bool> {
        let path = self.project.file(file).path();
        if let Some(known) = self.given.files.get(path) {
            // `a.c` can include `b.c`, that nobody compiles alone.
            let is_included = !self.project.included_by(file).is_empty();
            return Some(*known).filter(|is_there| *is_there || !is_included);
        }
        if self
            .given
            .outside
            .iter()
            .any(|folder| path.starts_with(&**folder))
        {
            return Some(false);
        }
        let compiled = self.project.compiled(file)?;
        self.of_build_files(&compiled.condition)
    }

    /// Whether the code at an offset of a file is compiled.
    pub fn has_code(&self, file: FileId, offset: usize) -> Option<bool> {
        all_of([self.of_file(file), self.is_true_at(file, offset)])
    }

    /// For a header, nobody has to say that it is read: what is in it is there each time it is.
    fn of_file(&self, file: FileId) -> Option<bool> {
        let is_code = self.project.is_code(file);
        self.has_file(file).or((!is_code).then_some(true))
    }

    /// Whether something is defined, or declared, in this build.
    pub fn has(&self, place: Place) -> Option<bool> {
        self.has_code(place.file, self.project.declared(place).range().start)
    }

    /// Whether a name can refer to this in this build.
    pub fn has_link(&self, link: &Link) -> Option<bool> {
        all_of([self.has(link.place), self.of_build(&link.condition)])
    }

    /// Whether a file, in any language, is for something else than this build, such as another processor.
    pub fn is_outside(&self, path: &str) -> bool {
        let mut folders = self.given.outside.iter();
        folders.any(|folder| path.starts_with(&**folder))
    }

    /// What a name refers to in this build: the definitions that it leaves out are not there any more.
    pub fn links(&self, links: &Links) -> Links {
        let mut list = links.list.clone();
        list.retain(|link| self.has_link(link) != Some(false));
        let mut elsewhere = links.elsewhere.clone();
        elsewhere.retain(|&place| {
            let (path, _) = self.project.other_name(place);
            !self
                .given
                .outside
                .iter()
                .any(|folder| path.starts_with(&**folder))
        });
        let is_sure = match (&list[..], elsewhere.len()) {
            ([link], 0) => self.has_link(link) == Some(true),
            ([], 1) => true,
            _ => false,
        };
        let kind = match links.kind {
            LinkKind::DependsOnBuild | LinkKind::CantTell if is_sure => LinkKind::Certain,
            kind => kind,
        };
        let mut declared = links.declared.clone();
        declared.retain(|&place| self.has(place) != Some(false));
        Links {
            kind,
            list,
            elsewhere,
            declared,
            is_given: links.is_given,
        }
    }

    /// Whether the condition of the code at an offset is true.
    pub fn is_true_at(&self, file: FileId, offset: usize) -> Option<bool> {
        self.is_true(self.project.condition_at(file, offset), file, offset)
    }

    /// The same, for a condition that is around an offset of a file.
    pub fn is_true(&self, condition: &Condition, file: FileId, offset: usize) -> Option<bool> {
        if self.busy.borrow().is_empty() {
            self.left.set(MOST);
        }
        self.value(
            condition,
            condition,
            At {
                unit: file,
                file,
                offset,
            },
        )
    }

    fn value(&self, condition: &Condition, whole: &Condition, at: At) -> Option<bool> {
        match condition {
            Condition::Always => Some(true),
            Condition::Never => Some(false),
            Condition::Not(inner) => Some(!self.value(inner, whole, at)?),
            Condition::All(parts) => all_of(parts.iter().map(|part| self.value(part, whole, at))),
            Condition::Any(parts) => {
                let not = |part| self.value(part, whole, at).map(|value| !value);
                all_of(parts.iter().map(not)).map(|value| !value)
            }
            Condition::Defined(name) => self.macro_at(name, whole, at).is_defined,
            Condition::Test(text) => {
                let place = Around {
                    selected: self,
                    whole,
                    at,
                };
                let found = Expression::value(text, &place, DEEPEST)?;
                Some(found != 0)
            }
        }
    }

    /// What a macro is, for the code that has the condition `whole`.
    fn macro_at(&self, name: &str, whole: &Condition, at: At) -> Macro {
        let At { unit, file, .. } = at;
        // They are only defined for assembly or C++. A header can be read for both.
        if matches!(name, "__ASSEMBLY__" | "__ASSEMBLER__" | "__cplusplus") {
            return match self.project.is_code(unit) {
                true => Macro::NOWHERE,
                false => Macro::default(),
            };
        }
        let project = self.project;
        let own = self.given.own.get(project.file(unit).path());
        if let Some(text) = own
            .and_then(|own| own.get(name))
            .or_else(|| self.given.macros.get(name))
        {
            return Macro::of_text(text);
        }
        let is_complete = self.is_complete(name) || self.is_not_given(name);
        let Some(name) = project.find_name(name) else {
            return if is_complete {
                Macro::NOWHERE
            } else {
                Macro::default()
            };
        };
        let mut all = project.declared_as(name).iter();
        if !all.any(|&place| project.declared(place).kind == Kind::Macro) {
            return if is_complete {
                Macro::NOWHERE
            } else {
                Macro::default()
            };
        }
        if self.busy.borrow().contains(&name) || self.left.get() == 0 {
            return Macro::default();
        }
        self.left.set(self.left.get() - 1);
        let is_here = project.macros_in(file, name).next().is_some();
        if !is_here && let Some(known) = self.known.borrow().get(&(name, unit, file)) {
            return known.clone();
        }
        self.busy.borrow_mut().push(name);
        let found = self.defined_macro(name, is_complete, whole, at);
        self.busy.borrow_mut().pop();
        // Inside another one, it can be unknown only because of it.
        if !is_here && self.busy.borrow().is_empty() {
            self.known
                .borrow_mut()
                .insert((name, unit, file), found.clone());
        }
        found
    }

    fn is_complete(&self, name: &str) -> bool {
        let mut complete = self.given.complete.iter();
        complete.any(|start| name.starts_with(&**start)) && !self.given.unclear.contains(name)
    }

    /// Whether nothing but the `#define`s of the project can define a macro.
    fn is_not_given(&self, name: &str) -> bool {
        // The compiler has many macros that start like this.
        let is_known = self.given.has_commands && !name.starts_with('_') && !(self.is_system)(name);
        is_known || self.given.not_given.contains(name)
    }

    /// From the `#define`s that the file sees.
    fn defined_macro(&self, name: NameId, is_complete: bool, whole: &Condition, at: At) -> Macro {
        let At { unit, file, offset } = at;
        let project = self.project;
        let text = project.name(name);
        let is_removed = project.undefined_in(name).iter();
        let is_removed = is_removed.copied().any(|other| project.sees(unit, other));
        // The build can give it, `-DUSE_JEMALLOC`, or the compiler, or the system.
        let is_free = !is_complete
            && (text.starts_with('_')
                || (self.is_system)(text)
                || project.is_given(name, unit)
                || project.is_from_build(name));
        let is_macro = |place: &&Place| project.declared(**place).kind == Kind::Macro;
        let all = project.declared_as(name).iter().filter(is_macro);
        let mut found: Vec<Place> = Vec::new();
        let mut is_known = !is_removed;
        // `#ifndef A`: when something else defines it, it has another value.
        let mut is_guarded = false;
        for &place in all {
            let declared = project.declared(place);
            if place.file == file {
                let condition = project.condition_at(file, declared.start());
                // `#ifndef A`, `#define A`: what is inside this `#if` was chosen before.
                if declared.start() >= offset || is_around(condition, whole, text) {
                    continue;
                }
            } else if !project.sees(file, place.file) {
                // Another header, or what includes this one, can define it before.
                let is_elsewhere = project.is_code(unit) && !project.sees(unit, place.file);
                is_known &= is_elsewhere || self.has(place) == Some(false);
                continue;
            }
            let inside = At {
                unit,
                file: place.file,
                offset: declared.start(),
            };
            // `#undef HAVE_A` in a template: the build decides.
            if declared.is_from_build() {
                is_known = false;
                continue;
            }
            let condition = project.condition_at(place.file, declared.start());
            let is_there = all_of([
                self.is_read_by(unit, place.file),
                // The question is about what this file sees when it is compiled.
                if place.file == unit {
                    Some(true)
                } else {
                    self.of_file(place.file)
                },
                // `#ifndef A`, `#define A`: it is defined after this, in both cases.
                self.value_without(condition, text, inside),
            ]);
            is_guarded |= has_test(condition, &|test| test == text);
            match is_there {
                Some(true) => found.push(place),
                Some(false) => {}
                None => is_known = false,
            }
        }
        if found.is_empty() {
            return match is_known && !is_free {
                true => Macro::NOWHERE,
                false => Macro::default(),
            };
        }
        if is_removed {
            return Macro::default();
        }
        let mut bodies = found.iter().map(|&place| self.body(place));
        let first = bodies.next().flatten();
        // Another one can replace it, or the build with `#ifndef`.
        let is_only = is_known && !(is_free && is_guarded) && bodies.all(|body| body == first);
        Macro {
            is_defined: Some(true),
            value: first.filter(|_| is_only).map(Arc::new),
        }
    }

    /// Whether a file includes another one in this build, directly or not.
    fn is_read_by(&self, file: FileId, other: FileId) -> Option<bool> {
        if file == other {
            return Some(true);
        }
        let known = self.read_by.borrow().get(&file).cloned();
        let known = known.unwrap_or_else(|| {
            let found = Rc::new(self.read_files(file));
            self.read_by.borrow_mut().insert(file, found.clone());
            found
        });
        match known.surely.contains(other) {
            true => Some(true),
            false if known.maybe.contains(other) => None,
            false => Some(false),
        }
    }

    fn read_files(&self, file: FileId) -> ReadFiles {
        let project = self.project;
        let mut found = ReadFiles {
            surely: project.no_files(),
            maybe: project.no_files(),
        };
        found.surely.insert(file);
        found.maybe.insert(file);
        let mut left = vec![(file, true)];
        let is_code = project.is_code(file);
        while let Some((from, is_sure)) = left.pop() {
            for (number, one) in project.file(from).included.iter().enumerate() {
                let condition = project.get_condition(one.condition);
                // Only what the build gives: the macros of the code need this list.
                let is_there = self.with_given(condition, &|_| None);
                let is_for_c = !is_code || project.is_for_c(one.condition);
                if is_there == Some(false) || !is_for_c {
                    continue;
                }
                let headers = one.possible.headers.iter();
                let files = headers.filter_map(|&header| project.file_of(header));
                let mut files: Vec<FileId> = files.collect();
                files.retain(|&file| self.has_file(file) != Some(false));
                let choice = (files.len() > 1 || one.possible.can_be_missing)
                    .then(|| project.choice(file, from, number))
                    .flatten();
                let is_only = files.len() == 1 && !one.possible.can_be_missing;
                for file in files {
                    let is_it = match &choice {
                        Some(choice) => {
                            let header = project.header_of(file);
                            let when = header.and_then(|header| choice.when(header));
                            when.map_or(Some(false), |when| self.of_build_files(when))
                        }
                        None => is_only.then_some(true),
                    };
                    if is_it == Some(false) {
                        continue;
                    }
                    let is_sure = is_sure && is_there == Some(true) && is_it == Some(true);
                    let is_new = found.maybe.insert(file);
                    if is_sure && found.surely.insert(file) || is_new {
                        left.push((file, is_sure));
                    }
                }
            }
        }
        found
    }

    /// A condition, when nothing is known of a macro that is not defined yet.
    fn value_without(&self, condition: &Condition, name: &str, at: At) -> Option<bool> {
        let parts = match condition {
            Condition::All(parts) => &parts[..],
            one => std::slice::from_ref(one),
        };
        let is_guard = |part: &Condition| match part {
            Condition::Not(inner) => **inner == Condition::Defined(name.to_owned()),
            _ => false,
        };
        let parts = parts.iter().filter(|part| !is_guard(part));
        all_of(parts.map(|part| self.value(part, condition, at)))
    }

    fn body(&self, place: Place) -> Option<Body> {
        let declared = self.project.declared(place);
        let text = (self.read)(self.project.file(place.file).path())?;
        let text = text.get(declared.start()..declared.range().end)?;
        let source = Source::new(text);
        let tokens = source.tokens();
        let mut tokens = tokens.iter().skip(1).peekable();
        let mut body = Body::default();
        // The parenthesis of the parameters touches the name.
        if tokens
            .peek()
            .is_some_and(|token| *source.text(token) == *b"(")
        {
            tokens.next();
            let mut parameters = Vec::new();
            for token in tokens.by_ref() {
                match &*source.text(token) {
                    b")" => break,
                    _ if token.kind == TokenKind::Word => {
                        parameters.push(String::from_utf8_lossy(&source.text(token)).into_owned());
                    }
                    b"..." => return None,
                    _ => {}
                }
            }
            body.parameters = Some(parameters);
        }
        for token in tokens.filter(|token| token.kind.is_significant()) {
            body.text += &String::from_utf8_lossy(&source.text(token));
            body.text.push(' ');
        }
        Some(body)
    }

    /// `IS_ENABLED(CONFIG_A)`
    pub(crate) fn is_enabled(&self, name: &str, about: &str) -> Option<bool> {
        let mut enabled = self.given.enabled.iter();
        let (_, ends) = enabled.find(|(known, _)| **known == *name)?;
        let is_on = |end: &str| {
            let about = format!("{about}{end}");
            match self.given.macros.get(&*about) {
                Some(value) => Some(&**value == "1"),
                None => {
                    let is_known = self.is_complete(&about) || self.is_not_given(&about);
                    is_known.then_some(false)
                }
            }
        };
        all_of(ends.iter().map(|end| is_on(end).map(|value| !value))).map(|value| !value)
    }

    /// A condition of a link: what it says of the macros of another file isn't used.
    fn of_build(&self, condition: &Condition) -> Option<bool> {
        self.with_given(condition, &|text| self.shown_option(text))
    }

    /// A condition of the build files.
    fn of_build_files(&self, condition: &Condition) -> Option<bool> {
        self.with_given(condition, &|text| {
            let text = text.strip_prefix(OPTION)?;
            let text = text.split_once(OPTION).map_or(text, |(_, text)| text);
            self.shown_option(text)
        })
    }

    /// `CHIP = esp32`, `CHIP is empty`
    fn shown_option(&self, text: &str) -> Option<bool> {
        let value = |name: &str| match self.given.options.get(name) {
            Some(value) => Some(&**value),
            None => self.is_complete(name).then_some(""),
        };
        if let Some(name) = text.strip_suffix(" is on") {
            // Without any value, only the project says what it is.
            return self.given.options.get(name).map(|value| is_on(value));
        }
        if let Some((name, expected)) = text.split_once(" = ") {
            return Some(value(name)? == expected);
        }
        if let Some((name, expected)) = text.split_once(" != ") {
            return Some(value(name)? != expected);
        }
        if let Some(name) = text.strip_suffix(" is empty") {
            return Some(value(name)?.is_empty());
        }
        Some(!value(text.strip_suffix(" is not empty")?)?.is_empty())
    }

    fn with_given(
        &self,
        condition: &Condition,
        option: &dyn Fn(&str) -> Option<bool>,
    ) -> Option<bool> {
        match condition {
            Condition::Always => Some(true),
            Condition::Never => Some(false),
            Condition::Not(inner) => Some(!self.with_given(inner, option)?),
            Condition::All(parts) => all_of(parts.iter().map(|part| self.with_given(part, option))),
            Condition::Any(parts) => {
                let not = |part| self.with_given(part, option).map(|value| !value);
                all_of(parts.iter().map(not)).map(|value| !value)
            }
            Condition::Defined(name) => self.given_macro(name).is_defined,
            Condition::Test(text) => option(text).or_else(|| {
                let found = Expression::value(text, &OnlyGiven(self), DEEPEST)?;
                Some(found != 0)
            }),
        }
    }

    fn given_macro(&self, name: &str) -> Macro {
        if let Some(text) = self.given.macros.get(name) {
            return Macro::of_text(text);
        }
        let is_macro = |name: NameId| {
            let mut all = self.project.declared_as(name).iter();
            all.any(|&place| self.project.declared(place).kind == Kind::Macro)
        };
        match self.is_complete(name) && !self.project.find_name(name).is_some_and(is_macro) {
            true => Macro::NOWHERE,
            false => Macro::default(),
        }
    }
}

/// What CMake thinks of a value.
fn is_on(value: &str) -> bool {
    let value = value.to_ascii_uppercase();
    let is_off = matches!(
        &*value,
        "" | "0" | "OFF" | "NO" | "FALSE" | "N" | "IGNORE" | "NOTFOUND"
    );
    !is_off && !value.ends_with("-NOTFOUND")
}

/// Whether some code is inside the `#if` of a `#define` that tests its own name.
fn is_around(condition: &Condition, whole: &Condition, name: &str) -> bool {
    let parts = |condition: &'_ Condition| -> Vec<Condition> {
        match condition {
            Condition::All(parts) => parts.clone(),
            one => vec![one.clone()],
        }
    };
    let whole = parts(whole);
    has_test(condition, &|test| test == name)
        && parts(condition).iter().all(|part| whole.contains(part))
}

/// The macros that some code sees.
struct Around<'s, 'p> {
    selected: &'s Selected<'p>,
    whole: &'s Condition,
    at: At,
}

impl Context for Around<'_, '_> {
    fn get(&self, name: &str) -> Macro {
        self.selected.macro_at(name, self.whole, self.at)
    }

    fn is_enabled(&self, name: &str, about: &str) -> Option<bool> {
        self.selected.is_enabled(name, about)
    }
}

struct OnlyGiven<'s, 'p>(&'s Selected<'p>);

impl Context for OnlyGiven<'_, '_> {
    fn get(&self, name: &str) -> Macro {
        self.0.given_macro(name)
    }

    fn is_enabled(&self, name: &str, about: &str) -> Option<bool> {
        self.0.is_enabled(name, about)
    }
}
