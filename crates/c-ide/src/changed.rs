//! What is not the same in two versions of a file, and the other version of a function that somebody has forgotten.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use c_linker::Kind;
use c_parser::{CFile, Condition, DeclarationKind, DirectiveKind, Macros, Source, Token};

use crate::Code;
use crate::error::{Diagnostic, DiagnosticKind};

/// What a text declares and defines outside its functions.
#[derive(Debug, Default)]
pub struct Version {
    things: Vec<Thing>,
    /// The names that it uses, without the local ones.
    used: BTreeSet<Box<str>>,
}

/// A function, a type, a variable or a macro of a [`Version`].
#[derive(Clone, Debug)]
pub struct Thing {
    pub kind: Kind,
    pub name: String,
    pub word: Range<usize>,
    pub is_defined: bool,
    pub is_static: bool,
    pub when: Condition,
    /// Its lines, without the spaces nor the comments.
    lines: Vec<String>,
}

/// Something that isn't the same in two versions. One of them is `None` when it is only in the other one.
#[derive(Clone, Copy, Debug)]
pub struct Changed<'v> {
    pub old: Option<&'v Thing>,
    pub new: Option<&'v Thing>,
}

fn kind_of(kind: DeclarationKind) -> Option<Kind> {
    Some(match kind {
        DeclarationKind::Function => Kind::Function,
        DeclarationKind::Variable => Kind::Variable,
        DeclarationKind::Typedef => Kind::Typedef,
        DeclarationKind::Struct => Kind::Struct,
        DeclarationKind::Union => Kind::Union,
        DeclarationKind::Enum => Kind::Enum,
        // The enum has it, and nobody knows what a macro declares.
        DeclarationKind::EnumValue | DeclarationKind::MacroUse => return None,
    })
}

impl Version {
    /// `macros` are the ones of the project.
    pub fn read(path: &str, text: &[u8], macros: &Macros) -> Self {
        let source = Source::of_file(path, text);
        let file = CFile::read_with(&source, path, macros);
        let lines = |range: &Range<usize>| lines_of(&source, &file.tokens, range);
        let declared = file.declarations.list.iter().filter_map(|one| {
            let word = one.name.as_ref()?;
            let word = word.start()..word.end();
            Some(Thing {
                kind: kind_of(one.kind)?,
                name: String::from_utf8_lossy(text.get(word.clone())?).into_owned(),
                word,
                is_defined: one.defined,
                is_static: one.is_static,
                when: one.condition.clone(),
                lines: lines(&one.range),
            })
        });
        let macros = file.directives.list.iter().filter_map(|one| {
            let DirectiveKind::Define(defined) = &one.kind else {
                return None;
            };
            let word = defined.name.start()..defined.name.end();
            Some(Thing {
                kind: Kind::Macro,
                name: String::from_utf8_lossy(text.get(word.clone())?).into_owned(),
                word,
                is_defined: true,
                is_static: false,
                when: file.directives.condition_at(one.start),
                lines: lines(&(one.start..one.end)),
            })
        });
        let mut things: Vec<Thing> = declared.chain(macros).collect();
        things.sort_by_key(|one| one.word.start);
        let used = file.uses.list.iter().filter(|one| !one.is_local);
        let used = used.map(|one| match &one.full_name {
            Some(name) => name.clone(),
            None => String::from_utf8_lossy(&source.text(&one.name)).into(),
        });
        Self {
            things,
            used: used.collect(),
        }
    }

    pub fn things(&self) -> &[Thing] {
        &self.things
    }

    /// What changes in the next version, in its order, then what is not there any more. The spaces and the comments don't
    /// count.
    pub fn changes<'v>(&'v self, next: &'v Self) -> Vec<Changed<'v>> {
        let mut same: BTreeMap<_, (Vec<&Thing>, Vec<&Thing>)> = BTreeMap::new();
        let key = |one: &'v Thing| (one.kind, one.is_defined, &*one.name);
        for one in &self.things {
            same.entry(key(one)).or_default().0.push(one);
        }
        for one in &next.things {
            same.entry(key(one)).or_default().1.push(one);
        }
        let mut found = Vec::new();
        for (mut old, new) in same.into_values() {
            let mut left = Vec::new();
            let mut add = |old: &'v Thing, new: &'v Thing| {
                if old.when != new.when || !old.has_same_code(new) {
                    found.push(Changed {
                        old: Some(old),
                        new: Some(new),
                    });
                }
            };
            // The same condition first: the two sides of an `#if` have the same name.
            for one in new {
                match old.iter().position(|old| old.when == one.when) {
                    Some(at) => add(old.remove(at), one),
                    None => left.push(one),
                }
            }
            let count = old.len().min(left.len());
            for (old, new) in old.drain(..count).zip(left.drain(..count)) {
                add(old, new);
            }
            found.extend(old.into_iter().map(|one| Changed {
                old: Some(one),
                new: None,
            }));
            found.extend(left.into_iter().map(|one| Changed {
                old: None,
                new: Some(one),
            }));
        }
        found.sort_by_key(|one| {
            let start = |one: &Thing| one.word.start;
            (one.new.is_none(), one.new.or(one.old).map(start))
        });
        found
    }
}

/// The words of each line of a part of a file. The empty ones are left out.
fn lines_of(source: &Source, tokens: &[Token], range: &Range<usize>) -> Vec<String> {
    let first = tokens.partition_point(|token| token.start() < range.start);
    let own = tokens[first..].iter();
    let mut lines = vec![String::new()];
    for token in own.take_while(|token| token.start() < range.end) {
        if token.kind.is_significant() {
            let line = lines.last_mut().expect("there is always one");
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&String::from_utf8_lossy(&source.text(token)));
        } else if source.text(token).contains(&b'\n') {
            lines.push(String::new());
        }
    }
    lines.retain(|line| !line.is_empty());
    lines
}

/// `}`, `break ;` or `return 0 ;` can be anywhere, and say nothing.
fn says_something(line: &str) -> bool {
    const SHORTEST: usize = 12;
    line.len() >= SHORTEST
}

impl Thing {
    /// Where the lines end doesn't matter.
    fn has_same_code(&self, other: &Self) -> bool {
        let words = |one: &Self| one.lines.join(" ");
        self.lines == other.lines || words(self) == words(other)
    }

    /// Whether the two can never be there together, as far as the `#if`s say it.
    pub fn is_never_with(&self, other: &Self) -> bool {
        let both = Condition::all([self.when.clone(), other.when.clone()]);
        !c_linker::is_possible(&both)
    }

    /// Whether this version of a function still has the code that a change replaces in another one: the lines that are gone
    /// there, or the ones around those that are new.
    pub fn still_has(&self, old: &Self, new: &Self) -> bool {
        let mut count: HashMap<&str, isize> = HashMap::new();
        for line in &new.lines {
            *count.entry(line).or_default() += 1;
        }
        for line in &old.lines {
            *count.entry(line).or_default() -= 1;
        }
        let is_here = |line: &str| self.lines.iter().any(|one| one == line);
        let lines = |is_wanted: &dyn Fn(isize) -> bool| -> Vec<&str> {
            let all = count
                .iter()
                .filter(|(line, count)| is_wanted(**count) && says_something(line));
            all.map(|(line, _)| *line).collect()
        };
        let (gone, added) = (lines(&|count| count < 0), lines(&|count| count > 0));
        // The change makes it like this one.
        if !added.is_empty() && added.iter().all(|line| is_here(line)) {
            return false;
        }
        if !gone.is_empty() {
            let still = gone.iter().filter(|line| is_here(line)).count();
            return 2 * still >= gone.len();
        }
        // Between these two lines, something was added.
        let is_new = |line: &String| count.get(&**line).is_some_and(|count| *count > 0);
        let mut last: Option<&String> = None;
        let mut has_new = false;
        for line in &new.lines {
            if is_new(line) {
                has_new |= says_something(line);
                continue;
            }
            if let Some(last) =
                last.filter(|last| has_new && (says_something(last) || says_something(line)))
                && self
                    .lines
                    .windows(2)
                    .any(|pair| pair[0] == *last && pair[1] == *line)
            {
                return true;
            }
            (last, has_new) = (Some(line), false);
        }
        false
    }
}

/// A file before and after a change. A file that is new, or not there any more, has an empty version.
#[derive(Debug)]
pub struct FileVersions {
    pub path: String,
    pub old: Version,
    pub new: Version,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum How {
    Changed,
    New,
    Gone,
}

/// Something that a change touches.
#[derive(Clone, Debug)]
pub struct Touched {
    pub how: How,
    /// Where it is, or where it was when it is gone.
    pub path: String,
    pub thing: Thing,
}

/// What a change does to several files, in their order. What only goes to another file is left out, and so is the declaration
/// of something whose definition is there.
pub fn touched(files: &[FileVersions]) -> Vec<Touched> {
    let changes = files.iter().flat_map(|file| {
        let changes = file.old.changes(&file.new).into_iter();
        changes.map(move |one| (&*file.path, one))
    });
    let (mut found, mut new, mut gone) = (Vec::new(), Vec::new(), Vec::new());
    let mut add = |how: How, path: &str, thing: &Thing| {
        found.push(Touched {
            how,
            path: path.to_owned(),
            thing: thing.clone(),
        });
    };
    for (path, one) in changes {
        match (one.old, one.new) {
            (Some(_), Some(thing)) => add(How::Changed, path, thing),
            (None, Some(thing)) => new.push((path, thing)),
            (Some(thing), None) => gone.push((path, thing)),
            (None, None) => {}
        }
    }
    for (path, thing) in new {
        let is_it = |(_, old): &(&str, &Thing)| {
            old.kind == thing.kind && old.is_defined == thing.is_defined && old.name == thing.name
        };
        match gone.iter().position(is_it) {
            Some(at) => {
                let (_, old) = gone.remove(at);
                if !old.has_same_code(thing) {
                    add(How::Changed, path, thing);
                }
            }
            None => add(How::New, path, thing),
        }
    }
    for (path, thing) in gone {
        add(How::Gone, path, thing);
    }
    let defined = found.iter().filter(|one| one.thing.is_defined);
    let defined: BTreeSet<String> = defined.map(|one| one.thing.name.clone()).collect();
    found.retain(|one| one.thing.is_defined || !defined.contains(&one.thing.name));
    // `extern int a;` in several headers.
    let mut seen = BTreeSet::new();
    found.retain(|one| one.thing.is_defined || seen.insert(one.thing.name.clone()));
    found.sort_by_key(|one| {
        let number = files.iter().position(|file| file.path == one.path);
        (number, one.how == How::Gone, one.thing.word.start)
    });
    found
}

/// The names that some of these files used, and that none of them uses any more.
pub fn names_left(files: &[FileVersions]) -> Vec<&str> {
    let old = files.iter().flat_map(|file| &file.old.used);
    let is_used = |name: &str| files.iter().any(|file| file.new.used.contains(name));
    let left: BTreeSet<&str> = old
        .map(|name| &**name)
        .filter(|name| !is_used(name))
        .collect();
    left.into_iter().collect()
}

/// The functions that changed since a commit, while another version of them still has the code that was changed there: the one of
/// another side of an `#if`, or of another file. No compiler can see it. `old` is the text of the commit.
pub fn forgotten(code: &Code, path: &str, old: &[u8], text: &[u8]) -> Vec<Diagnostic> {
    /// With more files than this, it is the start of several programs: `main`, or the function that each plugin has.
    const MOST_FILES: usize = 4;
    let project = code.project;
    if old == text || project.find_file(path).is_none() {
        return Vec::new();
    }
    let macros = project.macros();
    let (old, new) = (
        Version::read(path, old, macros),
        Version::read(path, text, macros),
    );
    let is_code = |one: &Thing| one.kind == Kind::Function && one.is_defined;
    let mut found = Vec::new();
    for changed in old.changes(&new) {
        let (Some(before), Some(after)) = (changed.old, changed.new) else {
            continue;
        };
        if !is_code(after) {
            continue;
        }
        let is_twin =
            |one: &&Thing| is_code(one) && one.name == after.name && one.still_has(before, after);
        let mut own = new.things.iter().filter(is_twin);
        let place = |path: &str, text: &[u8], word: &Range<usize>| {
            let line = text[..word.start]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count()
                + 1;
            format!("{path}:{line}")
        };
        let own = own.find(|one| one.is_never_with(after));
        let (place, other) = match own {
            Some(one) => (place(path, text, &one.word), Some(one.word.clone())),
            None => {
                let places = project
                    .find_name(&after.name)
                    .map_or(&[][..], |name| project.declared_as(name));
                let places = places.iter().filter(|&&place| {
                    let one = project.declared(place);
                    one.kind == Kind::Function && one.is_defined() && !one.is_static()
                });
                let mut files: Vec<_> = places.map(|place| place.file).collect();
                files.dedup();
                if after.is_static || files.len() > MOST_FILES {
                    continue;
                }
                let paths = files.into_iter().map(|file| project.file(file).path());
                let found = paths.filter(|other| *other != path).find_map(|path| {
                    let text = (code.read)(path)?;
                    let version = Version::read(path, &text, macros);
                    let twin = version.things.iter().find(is_twin)?;
                    Some(place(path, &text, &twin.word))
                });
                let Some(found) = found else {
                    continue;
                };
                (found, None)
            }
        };
        found.push(Diagnostic {
            range: after.word.clone(),
            kind: DiagnosticKind::ForgottenTwin,
            message: format!(
                "another version of `{}` still has the code that changed here: {place}",
                after.name
            ),
            is_always: true,
            other: other.map(|word| (word, "this one".into())),
            fix: None,
        });
    }
    found
}
