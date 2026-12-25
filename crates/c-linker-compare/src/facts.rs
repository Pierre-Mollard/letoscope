//! What each name of the project refers to, for clang.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::clang::{Cursor, FileId, Kind, Next, Place, Unit};

/// A file of the project, by its number in `Shared`.
pub type FileNumber = u32;

/// What a name refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    /// Something that only exists inside a function.
    Local {
        /// Its declaration is in a file that is included inside the function.
        is_elsewhere: bool,
    },
    /// A header of the system, a file made by the build, or the compiler itself.
    Outside,
    /// The offset where clang sees it declared. When a macro declares it, it is the place where the
    /// macro is used.
    Project(FileNumber, u32),
    /// The same for a structure when clang never sees its content: `struct a;`.
    OnlyNamed(FileNumber, u32),
    /// `extern int a;` inside a function.
    InFunction,
}

/// What kind of name is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Used {
    Function,
    Variable,
    EnumValue,
    Type,
    /// `struct a`, `union a` or `enum a`.
    Tag,
    Macro,
}

/// One name, at one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fact {
    pub file: FileNumber,
    pub offset: u32,
    pub used: Used,
    pub target: Target,
    /// Whether it is an argument of a macro.
    pub is_in_macro: bool,
}

/// How clang reaches a file, when the code of the project isn't enough to know it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Through {
    /// A header that the build makes includes it.
    Build,
    /// An option of the compiler, such as `-include`.
    Option,
    /// `#include NAME`
    Name,
}

/// What the threads have in common.
#[derive(Default)]
pub struct Shared {
    files: Mutex<Known>,
    /// The headers that were already looked at.
    known: Mutex<HashSet<(FileNumber, Skipped)>>,
    through: Mutex<HashMap<FileNumber, Through>>,
    /// For each file, the first compiled file that includes it.
    compiled: Mutex<HashMap<FileNumber, FileNumber>>,
}

/// What is known of the files, by their numbers.
pub struct Files {
    pub paths: Vec<String>,
    /// How clang reaches some of them.
    pub through: HashMap<FileNumber, Through>,
    /// The first compiled file that includes each one.
    pub compiled: HashMap<FileNumber, FileNumber>,
}

#[derive(Default)]
struct Known {
    numbers: HashMap<String, FileNumber>,
    all: Vec<(String, Arc<Vec<u8>>)>,
}

/// The parts of a file that were not compiled, because of an `#if`.
type Skipped = Vec<(usize, usize)>;

const NO_CRASH: &str = "no thread stops here";

impl Shared {
    fn add(&self, path: String) -> (FileNumber, Arc<Vec<u8>>) {
        let mut files = self.files.lock().expect(NO_CRASH);
        if let Some(&number) = files.numbers.get(&path) {
            return (number, files.all[number as usize].1.clone());
        }
        let number = files.all.len() as FileNumber;
        let text = Arc::new(fs::read(&path).unwrap_or_default());
        files.numbers.insert(path.clone(), number);
        files.all.push((path, text.clone()));
        (number, text)
    }

    /// Whether nobody looked at this header with the same choices for each `#if`. Doing it again
    /// for each file that includes it would take hours on a big project.
    fn is_new(&self, file: FileNumber, skipped: Skipped) -> bool {
        self.known.lock().expect(NO_CRASH).insert((file, skipped))
    }

    /// The end of the work: nothing is shared any more.
    pub fn into_files(self) -> Files {
        let files = self.files.into_inner().expect(NO_CRASH);
        Files {
            paths: files.all.into_iter().map(|(path, _)| path).collect(),
            through: self.through.into_inner().expect(NO_CRASH),
            compiled: self.compiled.into_inner().expect(NO_CRASH),
        }
    }
}

struct Collector<'u> {
    unit: &'u Unit<'u>,
    project: &'u Path,
    shared: &'u Shared,
    /// `None` for the files outside the project.
    files: HashMap<FileId<'u>, Option<File>>,
    found: HashSet<Fact>,
}

struct File {
    number: FileNumber,
    text: Arc<Vec<u8>>,
    is_new: bool,
    /// Where the macros are used.
    macros: HashSet<usize>,
    /// Those that are not in the arguments of another one, with the end of their arguments.
    outer_macros: BTreeMap<usize, usize>,
}

impl File {
    fn is_in_macro(&self, offset: usize) -> bool {
        let before = self.outer_macros.range(..offset).next_back();
        before.is_some_and(|(_, &end)| offset < end)
    }
}

/// Finds what each name written in the project refers to.
pub fn collect(unit: &Unit, project: &Path, shared: &Shared) -> HashSet<Fact> {
    let mut collector = Collector {
        unit,
        project,
        shared,
        files: HashMap::new(),
        found: HashSet::new(),
    };
    let files = unit.files();
    let main = files.iter().find(|(_, is_main)| **is_main);
    let main = main.and_then(|(&id, _)| Some(collector.file(id)?.number));
    for (id, is_main) in files {
        let skipped = unit.skipped(id);
        if let Some(file) = collector.file(id) {
            // The main file can include others inside its functions: it is always read.
            file.is_new = shared.is_new(file.number, skipped) || is_main;
            let mut compiled = shared.compiled.lock().expect(NO_CRASH);
            compiled
                .entry(file.number)
                .or_insert(main.unwrap_or(file.number));
        }
    }
    for (id, stack) in unit.inclusions() {
        let through = stack.into_iter().find_map(|place| collector.through(place));
        if let (Some(through), Some(file)) = (through, collector.file(id)) {
            let mut known = shared.through.lock().expect(NO_CRASH);
            known.insert(file.number, through);
        }
    }
    unit.cursor().visit(&mut |cursor| collector.look(cursor));
    collector.found
}

impl<'u> Collector<'u> {
    fn file(&mut self, id: FileId<'u>) -> Option<&mut File> {
        let (unit, project, shared) = (self.unit, self.project, self.shared);
        let file = self.files.entry(id).or_insert_with(|| {
            let path = unit.path(id);
            Path::new(&path).starts_with(project).then(|| {
                let (number, text) = shared.add(path);
                File {
                    number,
                    text,
                    is_new: true,
                    macros: HashSet::new(),
                    outer_macros: BTreeMap::new(),
                }
            })
        });
        file.as_mut()
    }

    /// Whether an `#include` is one that the code of the project doesn't show.
    fn through(&mut self, include: Option<Place<'u>>) -> Option<Through> {
        let Some(include) = include else {
            return Some(Through::Option);
        };
        let Some(file) = self.file(include.file) else {
            return Some(Through::Build);
        };
        let (before, after) = file.text.split_at(include.offset.min(file.text.len()));
        let is_end = |byte: &u8| *byte == b'\n';
        let line = before.rsplit(is_end).next().into_iter();
        let mut line = line.chain(after.split(is_end).next()).flatten();
        let has_path = line.any(|byte| matches!(byte, b'"' | b'<'));
        (!has_path).then_some(Through::Name)
    }

    fn look(&mut self, cursor: Cursor<'u>) -> Next {
        let Some(place) = cursor.place() else {
            return Next::Enter;
        };
        let Some(file) = self.file(place.file) else {
            return Next::Skip;
        };
        if !file.is_new {
            return Next::Skip;
        }
        if cursor.kind() == Kind::MacroUse {
            // Clang gives all the macros before the rest, in the order of the code.
            file.macros.insert(place.offset);
            if !file.is_in_macro(place.offset) {
                let end = cursor.end().unwrap_or_default();
                // A file can be included several times, with other macros.
                let known = file.outer_macros.entry(place.offset).or_default();
                *known = end.max(*known);
            }
        }
        if let Some((used, target)) = self.target(cursor) {
            self.add(cursor.name(), place, used, target);
        }
        Next::Enter
    }

    /// What a cursor refers to, when it is the use of a name.
    fn target(&mut self, cursor: Cursor<'u>) -> Option<(Used, Target)> {
        if !matches!(
            cursor.kind(),
            Kind::MacroUse | Kind::TypeUse | Kind::NameUse
        ) {
            return None;
        }
        let mut referenced = cursor.referenced();
        let used = match referenced.kind() {
            Kind::MacroDefinition => Used::Macro,
            Kind::Function => Used::Function,
            Kind::Variable | Kind::Parameter => Used::Variable,
            Kind::EnumValue => Used::EnumValue,
            Kind::Typedef => Used::Type,
            Kind::Struct | Kind::Union | Kind::Enum => Used::Tag,
            // The compiler defines `__LINE__`.
            _ if cursor.kind() == Kind::MacroUse => return Some((Used::Macro, Target::Outside)),
            _ => return None,
        };
        let is_local = match used {
            Used::Variable => referenced.has_no_linkage(),
            Used::EnumValue | Used::Type | Used::Tag => referenced.is_in_function(),
            _ => false,
        };
        if is_local {
            let file = |cursor: Cursor<'u>| cursor.place().map(|place| place.file);
            let is_elsewhere = file(referenced) != file(cursor);
            return Some((used, Target::Local { is_elsewhere }));
        }
        let mut is_only_named = false;
        if used == Used::Tag {
            match referenced.definition() {
                Some(definition) => referenced = definition,
                None => is_only_named = true,
            }
        }
        let Some(place) = referenced.place() else {
            return Some((used, Target::Outside));
        };
        if used == Used::Function && is_from_compiler(&cursor.name()) {
            return Some((used, Target::Outside));
        }
        let target = match self.file(place.file) {
            Some(_) if referenced.is_in_function() => Target::InFunction,
            Some(file) if is_only_named => Target::OnlyNamed(file.number, place.offset as u32),
            Some(file) => Target::Project(file.number, place.offset as u32),
            None => Target::Outside,
        };
        Some((used, target))
    }

    /// Adds a name, unless it is not written there: it then comes from the definition of a macro.
    fn add(&mut self, name: String, place: Place<'u>, used: Used, target: Target) {
        let Some(file) = self.file(place.file) else {
            return;
        };
        // `lock(a)` can be a macro that calls `lock`: the macro is what is written.
        if used != Used::Macro && file.macros.contains(&place.offset) {
            return;
        }
        let text = file.text.get(place.offset..).unwrap_or_default();
        let is_letter = |byte: &&u8| byte.is_ascii_alphanumeric() || **byte == b'_';
        let length = text.iter().take_while(is_letter).count();
        if name.is_empty() || text[..length] != *name.as_bytes() {
            return;
        }
        let fact = Fact {
            file: file.number,
            offset: place.offset as u32,
            used,
            target,
            is_in_macro: file.is_in_macro(place.offset),
        };
        self.found.insert(fact);
    }
}

/// `__builtin_expect`, `__sync_fetch_and_add`...
fn is_from_compiler(name: &str) -> bool {
    let starts = ["__builtin_", "__sync_", "__atomic_"];
    starts.iter().any(|start| name.starts_with(start))
}

/// Clang declares itself other functions of the compiler, such as `__rdtsc`, where they are used
/// first: they are not in the project. In the arguments of a macro, such as `EXPORT_SYMBOL(f)`, the
/// same name is a real declaration.
pub fn without_builtins(facts: &mut [Fact]) {
    let is_own_place = |fact: &&Fact| {
        let is_own_place = fact.target == Target::Project(fact.file, fact.offset);
        fact.used == Used::Function && is_own_place && !fact.is_in_macro
    };
    let builtins = facts.iter().filter(is_own_place).map(|fact| fact.target);
    let builtins: HashSet<_> = builtins.collect();
    for fact in facts {
        if builtins.contains(&fact.target) {
            fact.target = Target::Outside;
        }
    }
}
