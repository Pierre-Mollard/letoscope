//! What clang knows about the files of the project, each name at its place.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::clang::{Cursor, FileId, Kind, Next, Place, Unit};

/// What a name is, for clang.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fact {
    Function {
        defined: bool,
        is_static: bool,
    },
    Variable {
        defined: bool,
        is_static: bool,
    },
    Typedef,
    Struct {
        defined: bool,
    },
    Union {
        defined: bool,
    },
    Enum {
        defined: bool,
    },
    EnumValue,

    Call,
    /// Through a global variable.
    PointerCall,
    LocalCall,
    FieldCall,
    /// A global variable, a function that is not called, or a value of an enum.
    ValueUse,
    TypeUse,
    StructUse,
    UnionUse,
    EnumUse,
    /// `a->b`, without a call.
    Field,
    /// Declared inside a function.
    Local {
        /// Its declaration is written by a macro.
        by_macro: bool,
        /// Its function, or its declaration, is in another file: one of them includes the other.
        is_elsewhere: bool,
    },
    Macro,
}

/// One file, seen from all the files that include it.
#[derive(Default)]
pub struct Seen {
    pub facts: BTreeMap<usize, Vec<Fact>>,
    /// From the name of each macro to the end of its arguments.
    pub macros: BTreeMap<usize, usize>,
    /// The functions and variables whose name is made by a macro, at the place of this macro.
    pub made: BTreeMap<usize, Vec<(String, Fact)>>,
    /// For each time it was read, the parts that were not compiled.
    pub skipped: Vec<Skipped>,
}

pub type Files = HashMap<String, Seen>;

impl Seen {
    fn add(&mut self, offset: usize, fact: Fact) {
        let facts = self.facts.entry(offset).or_default();
        if !facts.contains(&fact) {
            facts.push(fact);
        }
    }

    fn make(&mut self, offset: usize, name: String, fact: Fact) {
        let made = self.made.entry(offset).or_default();
        if !made.iter().any(|known| known.0 == name && known.1 == fact) {
            made.push((name, fact));
        }
    }

    /// Whether clang compiled this place at least once.
    pub fn is_compiled(&self, offset: usize) -> bool {
        let is_skipped = |&(start, end): &(usize, usize)| (start..end).contains(&offset);
        self.skipped
            .iter()
            .any(|skipped| !skipped.iter().any(is_skipped))
    }

    /// Whether a place is in the arguments of a macro.
    pub fn is_in_macro(&self, offset: usize) -> bool {
        // The arguments of a macro can contain other macros: only the outermost one counts, and
        // nobody writes this many macros side by side in the same arguments.
        let before = self.macros.range(..offset).rev().take(2000);
        before.into_iter().any(|(_, &end)| offset < end)
    }

    pub fn merge(&mut self, other: Self) {
        for (offset, facts) in other.facts {
            for fact in facts {
                self.add(offset, fact);
            }
        }
        for (offset, names) in other.made {
            for (name, fact) in names {
                self.make(offset, name, fact);
            }
        }
        for (start, end) in other.macros {
            let known = self.macros.entry(start).or_default();
            *known = end.max(*known);
        }
        for skipped in other.skipped {
            if !self.skipped.contains(&skipped) {
                self.skipped.push(skipped);
            }
        }
    }
}

/// The files of the project, for all the threads.
#[derive(Default)]
pub struct Shared {
    texts: Mutex<HashMap<String, Arc<Vec<u8>>>>,
    /// The headers that were already looked at.
    known: Mutex<HashSet<(String, Skipped)>>,
}

/// The parts of a file that were not compiled, because of an `#if`.
type Skipped = Vec<(usize, usize)>;

impl Shared {
    /// The content of a file.
    pub fn text(&self, path: &str) -> Arc<Vec<u8>> {
        let mut texts = self.texts.lock().expect("no thread stops while reading");
        let text = texts
            .entry(path.into())
            .or_insert_with(|| Arc::new(fs::read(path).unwrap_or_default()));
        text.clone()
    }

    /// Whether nobody looked at this header with the same choices for each `#if`. Doing it again
    /// for each file that includes it would take hours on a big project.
    fn is_new(&self, path: &str, skipped: &[(usize, usize)]) -> bool {
        let mut known = self.known.lock().expect("no thread stops while looking");
        known.insert((path.into(), skipped.into()))
    }
}

/// Collects the facts of the files that are in the folder of the project.
pub fn collect(unit: &Unit, project: &Path, shared: &Shared) -> Files {
    let mut collector = Collector {
        unit,
        project,
        shared,
        files: HashMap::new(),
        macros_with_arguments: HashSet::new(),
        renamed_macros: HashMap::new(),
    };
    for (id, is_main) in unit.files() {
        let skipped = unit.skipped(id);
        if let Some(file) = collector.file(id) {
            // The main file can include others inside its functions: it is always read.
            file.is_new = shared.is_new(&file.path, &skipped) || is_main;
            file.seen.skipped.push(skipped);
        }
    }
    unit.cursor().visit(&mut |cursor| collector.look(cursor));
    let files = collector.files.into_values().flatten();
    files.map(|file| (file.path, file.seen)).collect()
}

struct Collector<'u> {
    unit: &'u Unit<'u>,
    project: &'u Path,
    shared: &'u Shared,
    /// `None` for the files outside the project.
    files: HashMap<FileId<'u>, Option<File>>,
    macros_with_arguments: HashSet<String>,
    /// For each macro without arguments, its definition when it is only one word.
    renamed_macros: HashMap<String, String>,
}

struct File {
    path: String,
    text: Arc<Vec<u8>>,
    seen: Seen,
    is_new: bool,
}

impl<'u> Collector<'u> {
    fn file(&mut self, id: FileId<'u>) -> Option<&mut File> {
        let (unit, project, shared) = (self.unit, self.project, self.shared);
        let file = self.files.entry(id).or_insert_with(|| {
            let path = unit.path(id);
            Path::new(&path).starts_with(project).then(|| File {
                text: shared.text(&path),
                path,
                seen: Seen::default(),
                is_new: true,
            })
        });
        file.as_mut()
    }

    fn look(&mut self, cursor: Cursor<'u>) -> Next {
        let Some(place) = cursor.place() else {
            return Next::Enter;
        };
        let Some(file) = self.file(place.file) else {
            return Next::Skip;
        };
        let is_new = file.is_new;
        if cursor.kind() == Kind::MacroDefinition {
            self.define(cursor, place);
        }
        if !is_new {
            return Next::Skip;
        }
        match cursor.kind() {
            Kind::Call => {
                if let Some(callee) = callee(cursor) {
                    self.add(callee, call(callee));
                }
            }
            Kind::MacroUse => {
                self.add(cursor, Fact::Macro);
                let gives_name = self
                    .renamed_macros
                    .get(&cursor.name())
                    .is_some_and(|other| self.macros_with_arguments.contains(other));
                if let Some(end) = cursor.end()
                    && let Some(file) = self.file(place.file)
                {
                    let end = if gives_name {
                        arguments_end(&file.text, end)
                    } else {
                        end
                    };
                    // A file can be included several times, with other macros.
                    let known = file.seen.macros.entry(place.offset).or_default();
                    *known = end.max(*known);
                }
            }
            _ => {
                if let Some(fact) = fact(cursor) {
                    self.add(cursor, fact);
                }
            }
        }
        Next::Enter
    }

    /// With `#define a b`, the arguments after `a` go to the macro `b`.
    fn define(&mut self, cursor: Cursor<'u>, place: Place<'u>) {
        let name = cursor.name();
        if cursor.is_function_like() {
            self.macros_with_arguments.insert(name);
        } else if let Some(end) = cursor.end()
            && let Some(file) = self.file(place.file)
            && let Some(text) = file.text.get(place.offset + name.len()..end)
        {
            let body = String::from_utf8_lossy(text).trim().to_owned();
            if !body.is_empty() && !body.contains(|letter: char| !is_letter(letter)) {
                self.renamed_macros.insert(name, body);
            }
        }
    }

    /// Adds a fact, unless the name is not written there: it then comes from a macro.
    fn add(&mut self, cursor: Cursor<'u>, mut fact: Fact) {
        if let Fact::Local {
            by_macro,
            is_elsewhere,
        } = &mut fact
        {
            let declared = cursor.referenced();
            *by_macro = !self.is_written(declared) || self.is_in_macro(declared);
            let file = |cursor: Cursor<'u>| cursor.place().map(|place| place.file);
            *is_elsewhere = file(declared) != file(cursor)
                || declared
                    .function()
                    .is_some_and(|function| file(function) != file(cursor));
        }
        let is_written = self.is_written(cursor);
        if let Some(place) = cursor.place()
            && let Some(file) = self.file(place.file)
        {
            if is_written {
                file.seen.add(place.offset, fact);
            } else if matches!(fact, Fact::Function { .. } | Fact::Variable { .. }) {
                file.seen.make(place.offset, cursor.name(), fact);
            }
        }
    }

    fn is_in_macro(&mut self, cursor: Cursor<'u>) -> bool {
        cursor.place().is_some_and(|place| {
            self.file(place.file)
                .is_some_and(|file| file.seen.is_in_macro(place.offset))
        })
    }

    fn is_written(&mut self, cursor: Cursor<'u>) -> bool {
        let Some(place) = cursor.place() else {
            return false;
        };
        let name = cursor.name();
        let Some(file) = self.file(place.file) else {
            return false;
        };
        let text = file.text.get(place.offset..).unwrap_or_default();
        let length = text
            .iter()
            .take_while(|&&byte| is_letter(byte.into()) || !byte.is_ascii())
            .count();
        // Clang gives the letter for `\u00E9`.
        if text[length..].starts_with(b"\\") && !name.is_empty() {
            return name.as_bytes().starts_with(&text[..length]);
        }
        !name.is_empty() && text[..length] == *name.as_bytes()
    }
}

fn is_letter(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || letter == '_'
}

/// The end of the parentheses that open at a place, if there are some.
fn arguments_end(text: &[u8], start: usize) -> usize {
    let mut depth = 0;
    for (at, byte) in text.iter().enumerate().skip(start) {
        match byte {
            b'(' => depth += 1,
            b')' if depth > 1 => depth -= 1,
            b')' if depth == 1 => return at + 1,
            _ if depth == 0 && !byte.is_ascii_whitespace() => return start,
            _ => {}
        }
    }
    start
}

/// The name that a call uses, under the conversions that clang adds.
fn callee(call: Cursor) -> Option<Cursor> {
    let mut callee = call;
    for _ in 0..20 {
        // `(a ? f : g)(b)`: the first name is not the one that is called.
        if callee.kind() == Kind::Choice {
            return None;
        }
        callee = callee.first_child()?;
        if matches!(callee.kind(), Kind::NameUse | Kind::FieldUse) {
            return Some(callee);
        }
    }
    None
}

fn call(callee: Cursor) -> Fact {
    let called = callee.referenced();
    match callee.kind() {
        Kind::FieldUse => Fact::FieldCall,
        _ if called.kind() == Kind::Function => Fact::Call,
        _ if called.has_no_linkage() => Fact::LocalCall,
        _ => Fact::PointerCall,
    }
}

fn fact(cursor: Cursor) -> Option<Fact> {
    let local = Fact::Local {
        by_macro: false,
        is_elsewhere: false,
    };
    let defined = cursor.is_definition();
    let is_static = cursor.is_static();
    Some(match cursor.kind() {
        Kind::Parameter => local,
        // Even inside a function, these name something global.
        Kind::Function if cursor.is_in_function() => return None,
        Kind::Variable if cursor.is_in_function() && !cursor.has_no_linkage() => return None,
        Kind::Struct
        | Kind::Union
        | Kind::Enum
        | Kind::EnumValue
        | Kind::Typedef
        | Kind::Variable
            if cursor.is_in_function() =>
        {
            local
        }
        Kind::Function => Fact::Function { defined, is_static },
        Kind::Variable => Fact::Variable {
            // `int a;` is a definition too, but only once the whole file is read.
            defined: defined || !cursor.is_extern(),
            is_static,
        },
        Kind::Typedef => Fact::Typedef,
        Kind::Struct => Fact::Struct { defined },
        Kind::Union => Fact::Union { defined },
        Kind::Enum => Fact::Enum { defined },
        Kind::EnumValue => Fact::EnumValue,
        Kind::FieldUse => Fact::Field,
        Kind::TypeUse | Kind::NameUse => {
            let used = cursor.referenced();
            match used.kind() {
                Kind::Variable | Kind::Parameter if used.has_no_linkage() => local,
                Kind::Variable | Kind::Function => Fact::ValueUse,
                // `struct a *b;` in a function, when nothing defines `struct a`.
                Kind::Struct | Kind::Union | Kind::Enum
                    if used.is_in_function() && used.is_definition() =>
                {
                    local
                }
                Kind::EnumValue | Kind::Typedef if used.is_in_function() => local,
                Kind::EnumValue => Fact::ValueUse,
                Kind::Typedef => Fact::TypeUse,
                Kind::Struct => Fact::StructUse,
                Kind::Union => Fact::UnionUse,
                Kind::Enum => Fact::EnumUse,
                _ => return None,
            }
        }
        _ => return None,
    })
}
