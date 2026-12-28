//! The macros of all the headers of a project.

use super::local::{Local, hash};
use super::lookup::Shared;
use super::text::Context;
use crate::code::Code;
use crate::declaration::{DeclarationKind, Declarations};
use crate::directive::Directives;
use crate::hash::{HashMap, HashSet};
use crate::headers::{HeaderId, Headers, Includes};
use crate::saved_struct;
use crate::search_path::SearchPath;
use crate::source::Source;

/// The files that a change makes different, besides the one that changed.
#[derive(Debug, Default)]
pub struct Changes {
    /// These headers lead to other ones now, with the same text.
    pub headers: Vec<HeaderId>,
    /// These names can now mean something else: the files that contain one of them can change.
    pub names: Vec<String>,
}

/// The macros of a project that can be needed to read its files.
///
/// Give it all the headers, and the other files that something includes, if there are some. The
/// parser finds alone the macros of the file that it reads.
#[derive(Debug, Default)]
pub struct Macros {
    headers: Headers,
    pub(super) definitions: HashMap<Box<[u8]>, Vec<Shared>>,
    /// The functions that the headers declare, and where. The same name can be a macro under some
    /// conditions and a function under others.
    pub(super) functions: HashMap<Box<[u8]>, Vec<HeaderId>>,
    /// Whether some headers are templates, such as `config.h.in`: their macros can contain `@A@`.
    pub(super) has_templates: bool,
}

/// What one header gives to the other files.
struct Given {
    includes: Includes,
    definitions: Vec<(Box<[u8]>, Vec<Shared>)>,
    functions: HashSet<Box<[u8]>>,
}

impl Given {
    fn read(id: HeaderId, path: &str, header: &Source) -> Self {
        let tokens = header.tokens();
        let directives = Directives::read(header, &tokens);
        let declarations = Declarations::read(header, &tokens, &directives);
        let code = Code {
            source: header,
            tokens: &tokens,
        };
        let definitions = Local::shared(code, &directives, Context::Header(id));
        let definitions = definitions.filter(|(_, list)| !list.is_empty());
        let functions = declarations.list.iter().filter(|declaration| {
            declaration.kind == DeclarationKind::Function && !declaration.can_be_macro(code)
        });
        let functions = functions.filter_map(|declaration| declaration.name.as_ref());
        Self {
            includes: Includes::read(path, header, &directives),
            definitions: definitions
                .map(|(name, list)| (name.into(), list))
                .collect(),
            functions: functions.map(|name| header.text(name).into()).collect(),
        }
    }
}

impl Macros {
    /// Adds the macros of a header. Those that it removes with `#undef` are only used for the
    /// files that it includes before.
    ///
    /// The path is only used to find which files include it. It has to start from the same folder
    /// for all the files.
    pub fn add(&mut self, path: &str, header: &Source) {
        let id = self.headers.len();
        let given = Given::read(id, path, header);
        self.has_templates |= header.is_template();
        self.headers.push(given.includes);
        for (name, definitions) in given.definitions {
            self.definitions
                .entry(name)
                .or_default()
                .extend(definitions);
        }
        for name in given.functions {
            self.functions.entry(name).or_default().push(id);
        }
    }

    /// Says where the compiler looks for the headers of some files, and what these files include
    /// ([`Includes::find`]). The build files say it. Once all the headers are added, and before the
    /// files are read.
    pub fn set_search_paths(
        &mut self,
        files: impl IntoIterator<Item = (Includes, Vec<SearchPath>)>,
    ) {
        self.headers.set_search_paths(files);
    }

    /// Replaces what a file of [`Macros::set_search_paths`] includes.
    pub fn replace_file(&mut self, includes: &Includes) -> Changes {
        let moved = self.headers.replace_file(includes);
        self.changes(moved, HashSet::default())
    }

    /// `moved` are the headers that lead to other ones now: their macros can mean something else.
    fn changes(&mut self, moved: Vec<HeaderId>, mut names: HashSet<Box<[u8]>>) -> Changes {
        for &header in &moved {
            self.add_names_of(header, &mut names);
        }
        self.add_dependent(&mut names);
        let names = names.iter();
        let names = names.map(|name| String::from_utf8_lossy(name).into_owned());
        Changes {
            names: names.collect(),
            headers: moved,
        }
    }

    /// The headers that were added, and which ones each file can see.
    pub fn headers(&self) -> &Headers {
        &self.headers
    }

    /// Adds everything that another one contains.
    pub fn join(&mut self, other: Self) {
        let first = self.headers.len();
        self.has_templates |= other.has_templates;
        self.headers.join(other.headers);
        for (name, ids) in other.functions {
            let known = self.functions.entry(name).or_default();
            known.extend(ids.into_iter().map(|id| first + id));
        }
        for (name, definitions) in other.definitions {
            let known = self.definitions.entry(name).or_default();
            known.extend(definitions.into_iter().map(|mut shared| {
                if let Context::Header(id) = &mut shared.definition.context {
                    *id += first;
                }
                Shared::new(shared.definition, shared.scope, shared.is_replacement)
            }));
        }
    }

    /// Reads a header again after a change.
    ///
    /// `users` are the paths of the files that include the header, directly or not. `None` when
    /// the header was never added.
    pub fn replace<'u>(
        &mut self,
        path: &str,
        header: &Source,
        users: impl IntoIterator<Item = &'u str>,
    ) -> Option<Changes> {
        let id = self.headers.find(path)?;
        let Given {
            includes,
            definitions,
            functions,
        } = Given::read(id, path, header);
        let mut changed: HashSet<Box<[u8]>> = HashSet::default();
        let replaced = self.headers.replace(id, includes, users);
        for header in replaced.seen {
            self.add_names_of(header, &mut changed);
        }
        self.replace_definitions(id, definitions, &mut changed);
        self.replace_functions(id, functions, &mut changed);
        Some(self.changes(replaced.moved, changed))
    }

    /// Everything that the other files can know from a header.
    fn add_names_of(&self, header: HeaderId, names: &mut HashSet<Box<[u8]>>) {
        let is_there = |shared: &Shared| shared.definition.context == Context::Header(header);
        let macros = self.definitions.iter();
        let macros = macros.filter(|(_, list)| list.iter().any(is_there));
        names.extend(macros.map(|(name, _)| name.clone()));
        let functions = self.functions.iter();
        let functions = functions.filter(|(_, ids)| ids.contains(&header));
        names.extend(functions.map(|(name, _)| name.clone()));
    }

    fn replace_definitions(
        &mut self,
        id: HeaderId,
        new: Vec<(Box<[u8]>, Vec<Shared>)>,
        changed: &mut HashSet<Box<[u8]>>,
    ) {
        let context = Context::Header(id);
        let mut new: HashMap<_, _> = new.into_iter().collect();
        self.definitions.retain(|name, known| {
            let is_own = |shared: &Shared| shared.definition.context == context;
            let Some(first) = known.iter().position(is_own) else {
                return true;
            };
            let count = known[first..]
                .iter()
                .take_while(|shared| is_own(shared))
                .count();
            let old = first..first + count;
            let new = new.remove(name).unwrap_or_default();
            let mut pairs = known[old.clone()].iter().zip(&new);
            if count != new.len() || !pairs.all(|(old, new)| old.is_same(new)) {
                changed.insert(name.clone());
                known.splice(old, new);
            }
            !known.is_empty()
        });
        for (name, definitions) in new {
            changed.insert(name.clone());
            let known = self.definitions.entry(name).or_default();
            // They are in the order of the headers.
            let at = known.partition_point(|shared| match shared.definition.context {
                Context::Header(other) => other < id,
                Context::File => true,
            });
            known.splice(at..at, definitions);
        }
    }

    fn replace_functions(
        &mut self,
        id: HeaderId,
        mut new: HashSet<Box<[u8]>>,
        changed: &mut HashSet<Box<[u8]>>,
    ) {
        self.functions.retain(|name, known| {
            if let Ok(at) = known.binary_search(&id)
                && !new.remove(name)
            {
                changed.insert(name.clone());
                known.remove(at);
            }
            !known.is_empty()
        });
        for name in new {
            changed.insert(name.clone());
            let known = self.functions.entry(name).or_default();
            if let Err(at) = known.binary_search(&id) {
                known.insert(at, id);
            }
        }
    }

    /// Adds the macros that use the changed ones, and forgets what they did.
    fn add_dependent(&mut self, changed: &mut HashSet<Box<[u8]>>) {
        let mut words: HashSet<_> = changed.iter().map(|name| hash(name)).collect();
        while !words.is_empty() {
            // A macro read later only knows the names written in it, and those that use it don't
            // know what is in it: each new name can lead to others.
            let mut new = HashSet::default();
            for (name, definitions) in &mut self.definitions {
                let mut is_changed = false;
                for shared in definitions {
                    is_changed |= shared.forget(&words);
                }
                if is_changed && changed.insert(name.clone()) {
                    new.insert(hash(name));
                }
            }
            words = new;
        }
    }
}

saved_struct!(Macros {
    headers,
    definitions,
    functions,
    has_templates
});

impl Macros {
    /// Whether no number leads outside the list of the headers.
    pub fn is_right(&self) -> bool {
        let count = self.headers.len();
        let is_header = |context| !matches!(context, Context::Header(id) if id >= count);
        let mut definitions = self.definitions.values().flatten();
        definitions.all(|shared| is_header(shared.definition.context))
            && self.functions.values().flatten().all(|&id| id < count)
            && self.headers.has_ways()
    }
}
