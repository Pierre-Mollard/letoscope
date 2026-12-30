//! Compares each use that clang understands with our links.

use std::collections::{HashMap, HashSet};
use std::fmt;

use c_linker::{FileId, Kind, Link, LinkKind, Links, NameId, Place, Project, View};
use c_parser::{Condition, Includes};

use crate::facts::{Fact, FileNumber, Target, Through, Used};
use crate::texts::{Texts, word};

/// The result for one use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Outcome {
    /// Our only answer is the one of clang.
    Same,
    /// Clang's answer is one of ours.
    OneOfSeveral(LinkKind),
    /// We have several answers, but not the one of clang.
    NotOneOfSeveral,
    /// We say that nothing in the project has this name.
    Nothing,
    /// Our only answer is another one: this is the serious case.
    Different,
    /// Our parser doesn't see a use there.
    NotRead,
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Same => "same",
            Self::OneOfSeveral(LinkKind::DependsOnBuild) => {
                "clang's answer is one of ours, which depend on the build"
            }
            Self::OneOfSeveral(_) => "clang's answer is one of ours, and we can't tell which one",
            Self::NotOneOfSeveral => "we have several answers, but not clang's",
            Self::Nothing => "we find nothing in the project",
            Self::Different => "we are certain of another answer",
            Self::NotRead => "not a use for our parser",
        })
    }
}

/// A use that is not the same for clang and for us.
pub struct Difference {
    pub fact: Fact,
    pub outcome: Outcome,
    pub ours: String,
    /// `None` when it has to be looked at.
    pub why: Option<Why>,
}

/// The known reasons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Why {
    WordOfC,
    Guard,
    IncludeOfMacro,
    MacroArgument,
    NotRead,
    OnlyNamed,
    GivenOutside,
    IncludedInFunction,
    LocalVariable,
    InFunction,
    DefinedAgain,
    ReadTwice,
    SameTypedef,
    ManyDefinitions,
    NotDeclared,
    HeaderOfBuild,
    HeaderOfOption,
    HeaderOfMacro,
    OtherDeclaration,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::WordOfC => "a word of C that a macro defines, such as `bool`: we only see the word",
            Self::Guard => {
                "the test that protects a header, seen when the header is included a second time"
            }
            Self::IncludeOfMacro => "`#include NAME`: we don't read what the macro contains",
            Self::MacroArgument => {
                "argument of a macro that makes a text of it, or doesn't use it: we give nothing"
            }
            Self::NotRead => "our parser doesn't see a use there: c-parser-compare explains it",
            Self::OnlyNamed => {
                "a structure that clang never sees defined: we give its definition in another file, \
                 if there is one"
            }
            Self::GivenOutside => {
                "given by the system or by the build: our definitions are for the builds that don't"
            }
            Self::IncludedInFunction => "declared by a file that is included inside a function",
            Self::LocalVariable => "a local variable that a macro hides: we link it to nothing",
            Self::InFunction => "declared inside a function: we look in the rest of the project",
            Self::DefinedAgain => {
                "the file defines this macro, then includes a header that defines it again"
            }
            Self::SameTypedef => "the same `typedef` is written in both places",
            Self::ManyDefinitions => {
                "a macro that its file defines several times, for a header that it reads each time"
            }
            Self::HeaderOfBuild => {
                "clang reaches the definition through a header that the build makes: we don't have it"
            }
            Self::HeaderOfOption => {
                "clang reaches the definition through an option of the compiler, such as `-include`"
            }
            Self::OtherDeclaration => {
                "clang only sees a declaration, in a header that we don't see from there: we give the \
                 definition"
            }
            Self::HeaderOfMacro => "clang reaches the definition through an `#include NAME`",
            Self::NotDeclared => {
                "a declaration that a macro makes, and that our parser doesn't see: c-parser-compare \
                 explains it"
            }
            Self::ReadTwice => {
                "a test of a macro that the same file defines after it: the file is included twice"
            }
        })
    }
}

pub struct Comparison<'p> {
    pub project: &'p Project,
    /// Our number for each file of clang. `None` for those that we don't read.
    pub files: Vec<Option<FileId>>,
    pub texts: &'p Texts,
    pub through: HashMap<FileNumber, Through>,
    pub compiled: HashMap<FileNumber, FileNumber>,
}

/// The results of one file.
#[derive(Default)]
pub struct Results {
    pub counts: HashMap<Outcome, usize>,
    pub differences: Vec<Difference>,
}

impl Comparison<'_> {
    /// Compares all the facts of one file.
    pub fn compare(&self, facts: &[Fact]) -> Results {
        let mut results = Results::default();
        let Some(file) = facts
            .first()
            .and_then(|fact| self.files[fact.file as usize])
        else {
            return results;
        };
        let view = View::new(self.project, file);
        let text = self.texts.get(facts[0].file);
        for fact in facts {
            let uses = view.file().uses();
            let first = uses.partition_point(|used| used.start() < fact.offset as usize);
            let used = uses.get(first);
            let used = used.filter(|used| used.start() == fact.offset as usize);
            // Our parser leaves the local variables out.
            let is_local = matches!(fact.target, Target::Local { .. });
            if is_local && used.is_none_or(|used| used.is_local()) {
                continue;
            }
            // `EXPORT_SYMBOL(f)` declares `f` again, for us.
            let mut declared = view.file().declared().iter();
            if used.is_none() && declared.any(|one| one.start() == fact.offset as usize) {
                continue;
            }
            let links = used.and_then(|used| view.links(used));
            let links = links.as_deref();
            let outcome = match (used, links) {
                (None, _) => Outcome::NotRead,
                // We say that it is a local variable.
                (Some(_), None) => Outcome::Different,
                (Some(_), Some(links)) => self.outcome(fact, links),
            };
            *results.counts.entry(outcome).or_default() += 1;
            if matches!(outcome, Outcome::Same | Outcome::OneOfSeveral(_)) {
                continue;
            }
            results.differences.push(Difference {
                fact: *fact,
                outcome,
                ours: match (used, links) {
                    (None, _) => "nothing".into(),
                    (Some(_), None) => "a local variable".into(),
                    (Some(used), Some(links)) => {
                        format!("{:?}, {}", used.kind, self.describe(links))
                    }
                },
                why: match links {
                    Some(links) => used.and_then(|used| self.why(fact, used, links)),
                    None => Some(why_not_read(fact, &text)),
                },
            });
        }
        results
    }

    fn outcome(&self, fact: &Fact, links: &Links) -> Outcome {
        let list = links.list.iter().map(|link| link.place);
        // When we are certain of a macro, we say that the name isn't what is declared.
        let is_macro = |place: Place| self.project.declared(place).kind == Kind::Macro;
        let are_macros = links.kind == LinkKind::Certain && list.clone().all(is_macro);
        let declared = links.declared.iter().filter(|_| !are_macros);
        let mut places = list.chain(declared.copied());
        let is_there = match fact.target {
            Target::Outside => links.kind == LinkKind::Outside,
            Target::Project(file, offset) | Target::OnlyNamed(file, offset) => {
                places.any(|place| self.is_same(place, file, offset as usize))
            }
            Target::Local { .. } | Target::InFunction => false,
        };
        match (is_there, links.kind) {
            (true, LinkKind::Certain | LinkKind::Outside) => Outcome::Same,
            (true, kind) => Outcome::OneOfSeveral(kind),
            (false, LinkKind::Certain) => Outcome::Different,
            // When we are not certain, it can also come from outside the project.
            (false, kind) if fact.target == Target::Outside => Outcome::OneOfSeveral(kind),
            (false, LinkKind::Outside) => Outcome::Nothing,
            (false, _) => Outcome::NotOneOfSeveral,
        }
    }

    /// Whether our place is the one of clang.
    fn is_same(&self, place: Place, file: FileNumber, offset: usize) -> bool {
        if self.files[file as usize] != Some(place.file) {
            return false;
        }
        let declared = self.project.declared(place);
        // `#define a a` says that `a` exists.
        if self.is_named_like_itself(file, offset) && declared.kind != Kind::Macro {
            return true;
        }
        // For something that a macro declares, clang gives the place of the macro.
        if declared.start() == offset || declared.range().contains(&offset) {
            return true;
        }
        // `static int a;`, then `static int a = 1;` are the same variable.
        let is_shared = |kind| matches!(kind, Kind::Function | Kind::Variable);
        let same_name = self.project.declared_as(declared.name()).iter();
        let mut same_name = same_name.map(|&place| (place, self.project.declared(place)));
        is_shared(declared.kind)
            && same_name.any(|(other, found)| {
                let is_there = other.file == place.file && found.start() == offset;
                let condition = self.project.condition(other);
                let is_together =
                    *condition == Condition::Always || condition == self.project.condition(place);
                is_there && found.kind == declared.kind && is_together
            })
    }

    /// Whether all our links are definitions that other files can use, for this declaration.
    fn are_definitions_of(&self, place: Place, links: &Links) -> bool {
        let announced = self.project.declared(place);
        let mut list = links.list.iter();
        !announced.is_defined()
            && matches!(announced.kind, Kind::Function | Kind::Variable)
            && !links.list.is_empty()
            && list.all(|link| {
                let declared = self.project.declared(link.place);
                declared.kind == announced.kind && declared.is_defined() && !declared.is_static()
            })
    }

    /// Whether a file includes another one, for us.
    fn sees(&self, file: FileNumber, other: FileId) -> bool {
        let Some(file) = self.files[file as usize] else {
            return false;
        };
        file == other || seen_from(self.project, file).contains(&other)
    }

    /// `#define a a`
    fn is_named_like_itself(&self, file: FileNumber, offset: usize) -> bool {
        let text = self.texts.get(file);
        let line = text.get(offset..).unwrap_or_default();
        let line = line.split(|byte| *byte == b'\n').next();
        let line = String::from_utf8_lossy(line.unwrap_or_default()).into_owned();
        let mut words = line.split_ascii_whitespace();
        words.next().is_some_and(|name| words.next() == Some(name))
    }

    /// What our parser declares at a place of clang.
    fn declared_at(&self, name: NameId, file: FileNumber, offset: u32) -> Option<Place> {
        let mut places = self.project.declared_as(name).iter().copied();
        places.find(|place| {
            let declared = self.project.declared(*place);
            let offset = offset as usize;
            self.files[file as usize] == Some(place.file)
                && (declared.start() == offset || declared.range().contains(&offset))
        })
    }

    /// The code of a declaration, with only one space between the words.
    fn code(&self, place: Place) -> String {
        let number = self.files.iter().position(|file| *file == Some(place.file));
        let text = number.map(|number| self.texts.get(number as FileNumber));
        let range = self.project.declared(place).range();
        let code = text.as_ref().and_then(|text| text.get(range));
        let code = String::from_utf8_lossy(code.unwrap_or_default()).into_owned();
        code.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn describe(&self, links: &Links) -> String {
        const SHOWN: usize = 3;
        let kind = match links.kind {
            LinkKind::Certain => "certain",
            LinkKind::DependsOnBuild => "depends on the build",
            LinkKind::Possible => "possible",
            LinkKind::CantTell => "can't tell",
            LinkKind::Outside => "outside the project",
        };
        let mut text = kind.to_owned();
        for link in links.list.iter().take(SHOWN) {
            let path = self.project.file(link.place.file).path();
            let declared = self.project.declared(link.place);
            let kind = format!("{:?}", declared.kind).to_lowercase();
            text += &format!(", {kind} in {path}");
            if link.condition != Condition::Always {
                text += &format!(" when {}", link.condition);
            }
        }
        if links.list.len() > SHOWN {
            text += &format!(" and {} others", links.list.len() - SHOWN);
        }
        text
    }

    fn why(&self, fact: &Fact, used: &c_linker::Used, links: &Links) -> Option<Why> {
        let own_file = self.files[fact.file as usize];
        let is_own_macro = |place: Place| {
            Some(place.file) == own_file && self.project.declared(place).kind == Kind::Macro
        };
        // `#ifndef A`, `#define A` is always there for us, unless the build gives `A`.
        let is_conditional = |link: &Link| {
            link.condition != Condition::Always
                || *self.project.condition(link.place) != Condition::Always
        };
        let mut list = links.list.iter();
        match fact.target {
            Target::OnlyNamed(..) => Some(Why::OnlyNamed),
            Target::InFunction => Some(Why::InFunction),
            Target::Local { is_elsewhere: true } => Some(Why::IncludedInFunction),
            Target::Local { .. } if links.list.is_empty() => Some(Why::LocalVariable),
            Target::Outside if list.all(is_conditional) => Some(Why::GivenOutside),
            Target::Project(file, offset)
                if used.is_test() && file == fact.file && offset > fact.offset =>
            {
                Some(Why::ReadTwice)
            }
            Target::Project(file, _)
                if fact.used == Used::Macro
                    && file != fact.file
                    && list.any(|link| is_own_macro(link.place)) =>
            {
                Some(Why::DefinedAgain)
            }
            Target::Project(file, offset) => {
                let Some(place) = self.declared_at(used.name(), file, offset) else {
                    return Some(Why::NotDeclared);
                };
                let kind = self.project.declared(place).kind;
                let same_name = self.project.declared_as(used.name()).iter();
                let same_file = same_name.filter(|other| other.file == place.file);
                let is_macro = |other: &&Place| self.project.declared(**other).kind == Kind::Macro;
                if kind == Kind::Macro && same_file.filter(is_macro).count() > 1 {
                    Some(Why::ManyDefinitions)
                } else if kind == Kind::Typedef
                    && list.any(|link| self.code(link.place) == self.code(place))
                {
                    Some(Why::SameTypedef)
                } else if self.sees(fact.file, place.file) {
                    None
                } else if self.are_definitions_of(place, links) {
                    Some(Why::OtherDeclaration)
                } else if self.sees(self.compiled[&fact.file], place.file) {
                    // A header can use what the files that include it see.
                    None
                } else {
                    self.through.get(&file).map(|through| match through {
                        Through::Build => Why::HeaderOfBuild,
                        Through::Option => Why::HeaderOfOption,
                        Through::Name => Why::HeaderOfMacro,
                    })
                }
            }
            _ => None,
        }
    }
}

/// Why our parser doesn't see a use at a place.
fn why_not_read(fact: &Fact, text: &[u8]) -> Why {
    /// Words of C that some projects or the system define as macros.
    const WORDS: &[&str] = &[
        "alignas",
        "alignof",
        "asm",
        "bool",
        "const",
        "inline",
        "noreturn",
        "signed",
        "static_assert",
        "thread_local",
        "typeof",
        "volatile",
    ];
    let offset = fact.offset as usize;
    let name = word(text, offset);
    let line = text[..offset].rsplit(|byte| *byte == b'\n').next();
    let line = String::from_utf8_lossy(line.unwrap_or_default());
    let directive = line.trim_start().strip_prefix('#');
    let directive = directive.map(str::trim_start).unwrap_or_default();
    let is_defined_after = matches!(
        fact.target,
        Target::Project(file, place) if file == fact.file && place > fact.offset
    );
    if WORDS.contains(&name.trim_matches('_')) || name.starts_with("__has_") {
        Why::WordOfC
    } else if directive.starts_with("if") && is_defined_after {
        Why::Guard
    } else if directive.starts_with("include") {
        Why::IncludeOfMacro
    } else if fact.is_in_macro {
        Why::MacroArgument
    } else {
        Why::NotRead
    }
}

/// The files that a file includes, directly or not, itself included.
pub fn seen_from(project: &Project, file: FileId) -> HashSet<FileId> {
    let content = project.file(file);
    let includes = Includes {
        path: content.path().into(),
        list: content.includes().to_vec(),
        ..Includes::default()
    };
    let headers = project.headers();
    let seen = headers.seen_from(&includes);
    let seen = seen
        .iter()
        .filter_map(|header| project.find_file(headers.path(header)));
    seen.chain([file]).collect()
}
