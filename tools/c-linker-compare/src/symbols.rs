//! Compares our links with the symbol tables of a build: they say which object defines each
//! function or variable that another object needs.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;
use std::process::Command as Program;
use std::{fs, io};

use c_linker::{FileId, LinkKind, Place, Project, View};

use crate::clang::Command;
use crate::load::in_parallel;
use crate::uses::seen_from;

/// The symbols of an object file.
#[derive(Default)]
struct Symbols {
    /// Those that other objects can use. True when another definition can replace it.
    defined: HashMap<String, bool>,
    needed: Vec<String>,
    /// The names of the sources, for a program.
    sources: HashSet<String>,
}

/// An object, and the source that it comes from.
pub struct Object {
    source: FileId,
    /// The name of the source, without its folder: a program only knows this.
    name: String,
    symbols: Symbols,
}

/// The objects that are linked together.
pub type Together = Vec<usize>;

/// The result for one symbol that an object needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Outcome {
    /// Our only answer is in the source of the right object.
    Same,
    /// One of our answers is in the source of the right object.
    OneOfSeveral(LinkKind),
    /// We have several answers, but not the right one.
    NotOneOfSeveral,
    /// We say that nothing in the project has this name.
    Nothing,
    /// Our only answer is another one: this is the serious case.
    Different,
    /// The source doesn't use this name, and nothing that it includes does.
    NotUsed,
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Same => "same",
            Self::OneOfSeveral(LinkKind::DependsOnBuild) => {
                "the right one is one of ours, which depend on the build"
            }
            Self::OneOfSeveral(_) => "the right one is one of ours, and we can't tell which one",
            Self::NotOneOfSeveral => "we have several answers, but not the right one",
            Self::Nothing => "we find nothing in the project",
            Self::Different => "we are certain of another answer",
            Self::NotUsed => "not used in the code, for us",
        })
    }
}

/// The known reasons for a difference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Why {
    FromCompiler,
    BuiltByMacro,
    NotDeclared,
    IncludeOfMacro,
    HeaderOfBuild,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::FromCompiler => {
                "called by the compiler itself, such as `memcpy` to copy a struct"
            }
            Self::BuiltByMacro => "a name that a macro makes with `##`: it is written nowhere",
            Self::NotDeclared => {
                "defined by a macro or in assembly: our parser doesn't see the definition"
            }
            Self::IncludeOfMacro => "the source has an `#include NAME`: we don't read the header",
            Self::HeaderOfBuild => {
                "used in a header that the source doesn't include, for us: another one that the \
                 build makes includes it"
            }
        })
    }
}

/// A symbol that is not found where the linker finds it.
pub struct Difference {
    pub user: FileId,
    pub name: String,
    pub outcome: Outcome,
    pub right: Vec<FileId>,
    pub ours: Vec<Place>,
}

#[derive(Default)]
pub struct Results {
    pub counts: HashMap<Outcome, usize>,
    /// The symbols that no object of the build defines: they come from the system or from
    /// assembly.
    pub outside: usize,
    pub differences: Vec<Difference>,
}

/// The symbols of a file, with `nm`.
fn read(path: &Path) -> Result<Symbols, String> {
    let output = Program::new("nm").args(["-a", "-P"]).arg(path).output();
    let output = output.map_err(|error| format!("nm: {error}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("nm: {}", error.trim()));
    }
    let mut symbols = Symbols::default();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut words = line.split_ascii_whitespace();
        let (Some(name), Some(kind)) = (words.next(), words.next()) else {
            continue;
        };
        match kind {
            "U" | "w" | "v" => symbols.needed.push(name.into()),
            "a" => _ = symbols.sources.insert(name.into()),
            "W" | "V" => _ = symbols.defined.insert(name.into(), true),
            // `u` and `i` are shared too.
            _ if kind
                .starts_with(|kind: char| kind.is_ascii_uppercase() || "ui".contains(kind)) =>
            {
                symbols.defined.insert(name.into(), false);
            }
            _ => {}
        }
    }
    Ok(symbols)
}

/// The object that a command makes. `None` when it isn't there, or when we don't read its source.
pub fn object(
    project: &Project,
    folder: &Path,
    command: &Command,
) -> Result<Option<Object>, String> {
    let directory = Path::new(&command.directory);
    let mut arguments = command
        .arguments
        .iter()
        .skip_while(|argument| *argument != "-o");
    let Some(path) = arguments.nth(1).map(|path| directory.join(path)) else {
        return Ok(None);
    };
    let source = directory.join(&command.file);
    let source = source.canonicalize().unwrap_or(source);
    let source = source.strip_prefix(folder).ok();
    let source = source.and_then(|path| project.find_file(&path.to_string_lossy()));
    let Some(source) = source.filter(|_| path.metadata().is_ok_and(|file| file.len() > 0)) else {
        return Ok(None);
    };
    let name = Path::new(&command.file).file_name().unwrap_or_default();
    Ok(Some(Object {
        source,
        name: name.to_string_lossy().into_owned(),
        symbols: read(&path)?,
    }))
}

/// The objects that are in a program.
pub fn together(objects: &[Object], program: &Path) -> Result<Together, String> {
    let program = read(program)?;
    let is_inside = |&at: &usize| program.sources.contains(&objects[at].name);
    Ok((0..objects.len()).filter(is_inside).collect())
}

/// What a file sees, and what we said about the names used there.
struct Reader<'p> {
    view: View<'p>,
    known: RefCell<HashMap<String, Answer>>,
}

/// The definitions that a name can be, and how sure it is. `None` when the name isn't used.
type Answer = Option<(LinkKind, Vec<Place>)>;

impl<'p> Reader<'p> {
    fn new(project: &'p Project, file: FileId) -> Self {
        Self {
            view: View::new(project, file),
            known: RefCell::default(),
        }
    }

    fn answer(&self, project: &Project, name: &str) -> Answer {
        if let Some(known) = self.known.borrow().get(name) {
            return known.clone();
        }
        let id = project.find_name(name)?;
        let uses = self.view.file().uses().iter();
        let links = uses.filter(|used| used.name() == id && !used.is_test());
        let links = links.filter_map(|used| self.view.links(used));
        let mut answer: Answer = None;
        for links in links {
            let (kind, places) = answer.get_or_insert((links.kind, Vec::new()));
            *kind = links.kind.max(*kind);
            for link in &links.list {
                if !places.contains(&link.place) {
                    places.push(link.place);
                }
            }
        }
        let mut known = self.known.borrow_mut();
        known.insert(name.into(), answer.clone());
        answer
    }
}

/// Checks all the symbols that one object needs. `definers` gives the objects that define each
/// symbol, for each group of objects that contains this one.
pub fn compare(
    project: &Project,
    objects: &[Object],
    number: usize,
    definers: &[&HashMap<&str, Vec<usize>>],
) -> Results {
    let object = &objects[number];
    let seen = seen_from(project, object.source);
    let own = Reader::new(project, object.source);
    let mut headers: HashMap<FileId, Reader> = HashMap::new();
    let mut results = Results::default();
    for name in &object.symbols.needed {
        let right = definers
            .iter()
            .filter_map(|definers| definers.get(name.as_str()));
        let mut right: Vec<_> = right.flatten().map(|&at| objects[at].source).collect();
        right.sort();
        right.dedup();
        if right.is_empty() {
            results.outside += 1;
            continue;
        }
        let is_right = |place: &Place| {
            right.iter().any(|&source| {
                source == place.file || seen_from(project, source).contains(&place.file)
            })
        };
        let mut from_headers = || {
            let id = project.find_name(name)?;
            let users = project
                .used_in(id)
                .iter()
                .filter(|user| seen.contains(user));
            let mut all: Answer = None;
            for &user in users {
                let reader = headers
                    .entry(user)
                    .or_insert_with(|| Reader::new(project, user));
                if let Some((kind, places)) = reader.answer(project, name) {
                    let all = all.get_or_insert((kind, Vec::new()));
                    all.0 = kind.max(all.0);
                    all.1.extend(places);
                }
            }
            all
        };
        let has_right = |answer: &Answer| {
            let places = answer.iter().flat_map(|(_, places)| places);
            places.into_iter().any(is_right)
        };
        // A function or a macro of a header can be the one that needs it.
        let mut answer = own.answer(project, name);
        if !has_right(&answer) {
            let other = from_headers();
            if answer.is_none() || has_right(&other) {
                answer = other;
            }
        }
        let outcome = match &answer {
            None => Outcome::NotUsed,
            Some((LinkKind::Outside, _)) => Outcome::Nothing,
            Some((kind, places)) => match (places.iter().any(is_right), kind) {
                (true, LinkKind::Certain) => Outcome::Same,
                (true, kind) => Outcome::OneOfSeveral(*kind),
                (false, LinkKind::Certain) => Outcome::Different,
                (false, _) => Outcome::NotOneOfSeveral,
            },
        };
        *results.counts.entry(outcome).or_default() += 1;
        if !matches!(outcome, Outcome::Same | Outcome::OneOfSeveral(_)) {
            results.differences.push(Difference {
                user: object.source,
                name: name.clone(),
                outcome,
                right,
                ours: answer.map(|(_, places)| places).unwrap_or_default(),
            });
        }
    }
    results
}

/// For a group of objects, those that define each symbol. A definition that can be replaced only
/// counts when there is no other one.
pub fn definers<'o>(objects: &'o [Object], together: &Together) -> HashMap<&'o str, Vec<usize>> {
    let mut found: HashMap<&str, Vec<usize>> = HashMap::new();
    for want_weak in [false, true] {
        let mut added: HashMap<&str, Vec<usize>> = HashMap::new();
        for &at in together {
            for (name, &is_weak) in &objects[at].symbols.defined {
                if is_weak == want_weak && !found.contains_key(name.as_str()) {
                    added.entry(name).or_default().push(at);
                }
            }
        }
        found.extend(added);
    }
    found
}

/// The files where each of these names is written.
pub type Written = HashMap<String, HashSet<FileId>>;

/// Looks for the names in all the files of the project.
pub fn written(project: &Project, folder: &Path, names: &HashSet<&str>) -> io::Result<Written> {
    let files: Vec<_> = project.files().collect();
    let found = in_parallel(&files, |&file| {
        let text = fs::read(folder.join(project.file(file).path()))?;
        let is_end = |byte: &u8| !byte.is_ascii_alphanumeric() && *byte != b'_';
        let words = text
            .split(is_end)
            .filter_map(|word| str::from_utf8(word).ok());
        let words: HashSet<String> = words
            .filter(|word| names.contains(word))
            .map(String::from)
            .collect();
        Ok(words)
    })?;
    let mut written = Written::new();
    for (words, file) in found.into_iter().zip(files) {
        for word in words {
            written.entry(word).or_default().insert(file);
        }
    }
    Ok(written)
}

/// Why a symbol is not found. `None` when there is no known reason.
pub fn why(project: &Project, folder: &Path, one: &Difference, written: &Written) -> Option<Why> {
    /// Clang and GCC call these functions even when the code doesn't.
    const FROM_COMPILER: &[&str] = &[
        "__stack_chk_fail",
        "bcmp",
        "memcmp",
        "memcpy",
        "memmove",
        "memset",
        "strlen",
    ];
    let is_declared = || {
        let id = project.find_name(&one.name);
        let places = id.map_or(&[][..], |id| project.declared_as(id));
        places.iter().any(|place| one.right.contains(&place.file))
    };
    if one.outcome != Outcome::NotUsed {
        return (!is_declared()).then_some(Why::NotDeclared);
    }
    if FROM_COMPILER.contains(&one.name.as_str()) {
        return Some(Why::FromCompiler);
    }
    let Some(files) = written.get(&one.name) else {
        return Some(Why::BuiltByMacro);
    };
    if !files.is_disjoint(&seen_from(project, one.user)) {
        return None;
    }
    // Our parser leaves these ones out.
    let text = fs::read(folder.join(project.file(one.user).path())).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let mut includes = text.lines().filter_map(|line| {
        let line = line.trim_start().strip_prefix('#')?;
        line.trim_start().strip_prefix("include")
    });
    if includes.any(|path| !path.contains(['"', '<'])) {
        Some(Why::IncludeOfMacro)
    } else {
        Some(Why::HeaderOfBuild)
    }
}
