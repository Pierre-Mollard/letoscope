//! All the files of a project, and how to find what declares a name.

mod update;

pub use update::{AllFiles, Kept};

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, OnceLock, RwLock};
use std::thread;

use c_parser::{Condition, HeaderId, Headers, IncludedPath, Includes, Macros, Seen, header_name};

use crate::apart::Apart;
use crate::condition::{ConditionId, Conditions};
use crate::elsewhere::Elsewhere;
use crate::file::{Declared, File, FileContent, Kind, Missing, TextHash, distinct};
use crate::folders::{Choice, Compiled, Folders};
use crate::given::{Given, GivenMacro};
use crate::lists::Lists;
use crate::logic::{BUILD, CHOICE, MARK, OPTION, any_text, shown_option, tests, words};
use crate::names::{NameId, Names};
use crate::pointers::PointerLinks;
use crate::programs::{AroundHeader, Program, Programs};
use crate::view::Link;

/// The number of a file in a [`Project`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub(crate) u32);

/// A definition or a declaration in a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    pub file: FileId,
    /// Its number in [`File::declared`].
    pub(crate) number: u32,
}

/// The files of a project, and the links between them.
///
/// The links themselves are not kept: each one is found when it is asked.
#[derive(Debug)]
pub struct Project {
    pub(crate) macros: Macros,
    pub(crate) names: Names,
    conditions: Conditions,
    files: Vec<File>,
    by_path: HashMap<Box<str>, FileId>,
    /// The file of each header.
    file_of: Vec<Option<FileId>>,
    header_of: Vec<Option<HeaderId>>,
    folders: Vec<Folder>,
    /// The folder of each file.
    folder_of: Vec<u32>,
    /// For each name, what declares it, in the order of the files.
    declared: Lists<Place>,
    /// For each name, the files that use it.
    used_in: Lists<FileId>,
    /// For each name, the files with a structure that has this field.
    with_field: Lists<FileId>,
    /// For each file, the `#include`s that can be this file, with the file that contains them.
    included_by: Lists<(FileId, u32)>,
    /// For each field, the functions and values stored in it: a file, and the number of the use.
    stored: Lists<(FileId, u32)>,
    /// For each name, how many times a file that nothing includes defines or removes a macro with
    /// this name. When there is one, the macro is not the same in all the files.
    changes: Vec<u32>,
    /// For each condition, whether it contains such a macro.
    have_changes: OnceLock<Vec<bool>>,
    /// The files that lead to a file with their `#include`s, itself included.
    includers: PerFile<Files>,
    /// The files that lead to a file in all the builds, itself included.
    always_includers: PerFile<Files>,
    /// The `#include`s that are there in all the builds.
    sure_includes: OnceLock<SureIncludes>,
    /// What each file can see.
    seen: PerFile<Arc<Seen>>,
    /// For each macro that some `#undef` removes, the files that contain one, in order.
    undefined_in: OnceLock<HashMap<NameId, Vec<FileId>>>,
    /// Whether some names can also come from outside the project.
    are_outside: RwLock<HashMap<NameId, bool>>,
    /// The functions stored in the fields with each name: the same for all the files.
    stored_functions: RwLock<HashMap<NameId, Arc<[Link]>>>,
    /// The calls through a pointer, when they were looked for.
    pointers: Option<Box<PointerLinks>>,
    /// What some headers need from the files that include them.
    needs: RwLock<HashMap<FileId, Arc<Needs>>>,
    /// The files where one of the headers can be the wrong one, in order.
    doubtful: Vec<FileId>,
    /// For each file, what it includes that is not in the project.
    missing: OnceLock<Vec<Option<Missing>>>,
    /// See [`Self::system_headers`].
    system_headers: OnceLock<Vec<(FileId, Vec<FileId>)>>,
    /// See [`Self::replaced_headers`].
    replaced_headers: OnceLock<HashMap<FileId, Vec<Replaced>>>,
    /// What the files in other languages include.
    pub(crate) others: Vec<Includes>,
    /// The names of the headers that have a template, when nothing includes them.
    unused_templates: HashSet<Box<str>>,
    /// See [`Self::is_second`]. Empty when no file comes second.
    second: Vec<bool>,
    /// See [`Self::old_files`].
    old: BTreeSet<FileId>,
    /// The headers that they see.
    seen_by_others: OnceLock<Files>,
    given: Given,
    apart: Apart,
    build_folders: Folders,
    /// See [`Self::compiled`].
    compiled: PerFile<Option<Compiled>>,
    pub(crate) programs: Programs,
    pub(crate) elsewhere: Elsewhere,
    /// See [`Self::programs_around`].
    around_headers: PerFile<AroundHeader>,
}

/// See [`Project::replaced_headers`].
#[derive(Debug)]
pub(crate) struct Replaced {
    pub file: FileId,
    pub include: IncludedPath,
}

#[derive(Debug)]
struct Folder {
    parent: u32,
    /// How many folders contain what is in it, itself included.
    depth: u32,
}

/// What a file needs before it.
#[derive(Debug, Default)]
pub(crate) struct Needs {
    /// The names that it uses, and that only other files than those it includes declare.
    pub names: Vec<NameId>,
    /// The macros that it only defines when nothing did it before: `#ifndef SIZE`, then
    /// `#define SIZE 64`.
    pub defaults: Vec<NameId>,
}

pub(crate) const NO_CRASH: &str = "no thread stops here";

/// What is found once for a file and kept, for all the threads.
#[derive(Debug)]
struct PerFile<T>(Vec<OnceLock<T>>);

/// The `#include`s that no `#if` decides.
#[derive(Debug)]
struct SureIncludes {
    /// For each file, those that include it with an `#include` that can't be another file.
    from: Lists<FileId>,
    /// What an `#include` can be when there are several files, and the files that contain it.
    choices: Vec<(Vec<FileId>, Vec<FileId>)>,
}

/// A set of files.
#[derive(Clone, Debug)]
pub(crate) struct Files(Vec<u64>);

impl<T> PerFile<T> {
    fn new(count: usize) -> Self {
        Self((0..count).map(|_| OnceLock::new()).collect())
    }

    fn get(&self, file: FileId) -> Option<&T> {
        self.0[file.index()].get()
    }

    fn get_or_find(&self, file: FileId, find: impl FnOnce() -> T) -> &T {
        self.0[file.index()].get_or_init(find)
    }
}

impl Files {
    fn new(count: usize) -> Self {
        Self(vec![0; count.div_ceil(64)])
    }

    /// `false` when it was already there.
    pub fn insert(&mut self, file: FileId) -> bool {
        let word = &mut self.0[file.index() / 64];
        let bit = 1 << (file.0 % 64);
        let is_new = *word & bit == 0;
        *word |= bit;
        is_new
    }

    pub fn contains(&self, file: FileId) -> bool {
        self.0[file.index() / 64] >> (file.0 % 64) & 1 == 1
    }

    fn add(&mut self, others: &Self) {
        for (word, other) in self.0.iter_mut().zip(&others.0) {
            *word |= other;
        }
    }

    fn has_common(&self, other: &Self) -> bool {
        let mut words = self.0.iter().zip(&other.0);
        words.any(|(one, other)| one & other != 0)
    }
}

fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

impl FileId {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

impl Project {
    /// What is known of each file, in order.
    pub(crate) fn contents(&self) -> &[File] {
        &self.files
    }

    pub(crate) fn conditions(&self) -> &Conditions {
        &self.conditions
    }

    /// `macros` are those that were given to [`FileContent::read`] for all the files.
    pub fn new(macros: Macros, contents: Vec<FileContent>) -> Self {
        let paths: Vec<Box<str>> = contents.iter().map(|one| one.path().into()).collect();
        let paths = paths.iter().map(|path| &**path);
        Self::with_kept(macros, Kept::default(), paths, contents)
    }

    /// The same when some files of an older reading are kept. `paths` are all the files, in order, and `contents` are
    /// those that are not kept.
    pub fn with_kept<'p>(
        macros: Macros,
        kept: Kept,
        paths: impl IntoIterator<Item = &'p str>,
        contents: Vec<FileContent>,
    ) -> Self {
        Self::with_files(macros, kept.join(paths, contents))
    }

    /// The same, once all the files are together.
    pub fn with_files(macros: Macros, files: AllFiles) -> Self {
        Self::of_files(macros, files.names, files.conditions, files.files)
    }

    /// `files` are all the files, in order.
    pub(crate) fn of_files(
        macros: Macros,
        names: Names,
        conditions: Conditions,
        files: Vec<File>,
    ) -> Self {
        let ids = (0..files.len() as u32).map(FileId);
        let by_path: HashMap<_, _> = files
            .iter()
            .map(|file| file.path().into())
            .zip(ids)
            .collect();
        let headers = macros.headers();
        let file_of: Vec<_> = (0..headers.len())
            .map(|id| by_path.get(headers.path(id)).copied())
            .collect();
        let mut header_of = vec![None; files.len()];
        for (header, file) in file_of.iter().enumerate() {
            if let Some(file) = file {
                header_of[file.index()] = Some(header as HeaderId);
            }
        }
        let count = files.len();
        let (folders, folder_of) = find_folders(&files);
        let second = match headers.second().is_empty() {
            true => Vec::new(),
            false => files
                .iter()
                .map(|file| headers.is_second(file.path()))
                .collect(),
        };
        let mut project = Self {
            macros,
            names,
            conditions,
            files,
            by_path,
            file_of,
            header_of,
            folders,
            folder_of,
            declared: Lists::default(),
            used_in: Lists::default(),
            with_field: Lists::default(),
            included_by: Lists::default(),
            stored: Lists::default(),
            changes: Vec::new(),
            have_changes: OnceLock::new(),
            includers: PerFile::new(count),
            always_includers: PerFile::new(count),
            sure_includes: OnceLock::new(),
            undefined_in: OnceLock::new(),
            seen: PerFile::new(count),
            are_outside: RwLock::default(),
            stored_functions: RwLock::default(),
            pointers: None,
            needs: RwLock::default(),
            doubtful: Vec::new(),
            missing: OnceLock::new(),
            system_headers: OnceLock::new(),
            replaced_headers: OnceLock::new(),
            others: Vec::new(),
            unused_templates: HashSet::new(),
            second,
            old: BTreeSet::new(),
            seen_by_others: OnceLock::new(),
            given: Given::default(),
            apart: Apart::default(),
            build_folders: Folders::default(),
            compiled: PerFile::new(count),
            programs: Programs::default(),
            elsewhere: Elsewhere::default(),
            around_headers: PerFile::new(count),
        };
        project.index();
        project
    }

    /// Makes the lists, which takes a second in a huge project: each one has a thread.
    fn index(&mut self) {
        let threads = thread::available_parallelism().map_or(1, |count| count.get());
        let share = self.files.len().div_ceil(threads).max(1);
        thread::scope(|scope| {
            for files in self.files.chunks_mut(share) {
                scope.spawn(|| {
                    for file in files.iter_mut().filter(|file| file.used_names.is_empty()) {
                        file.used_names = distinct(file.uses.iter().map(|used| used.name));
                    }
                });
            }
        });
        let project = &*self;
        let files = || project.files().zip(&project.files);
        let count = self.names.len();
        let declared = files().flat_map(|(file, content)| {
            let list = content.declared.iter().zip(0..);
            list.map(move |(one, number)| (one.name.index(), Place { file, number }))
        });
        let used_in = files().flat_map(|(file, content)| {
            let names = content.used_names.iter();
            names.map(move |name| (name.index(), file))
        });
        let with_field = files().flat_map(|(file, content)| {
            let names = content.own_fields.iter();
            names.map(move |name| (name.index(), file))
        });
        let stored = files().flat_map(|(file, content)| {
            let list = content.stored.iter();
            list.map(move |&(field, used)| (field.index(), (file, used)))
        });
        let included_by = files().flat_map(|(file, content)| {
            let list = content.included.iter().zip(0..);
            list.flat_map(move |(one, number)| {
                let headers = one.possible.headers.iter();
                let possible = headers.filter_map(|&header| project.file_of(header));
                possible.map(move |included| (included.index(), (file, number)))
            })
        });
        let changes = || {
            let mut changes = vec![0; count];
            for (file, content) in files() {
                if project.header_of[file.index()].is_none() {
                    for name in content.changed_macros() {
                        changes[name.index()] += 1;
                    }
                }
            }
            changes
        };
        let (declared, used_in, with_field, stored, included_by, changes) =
            thread::scope(|scope| {
                let declared = scope.spawn(|| Lists::new(count, declared));
                let used_in = scope.spawn(|| Lists::new(count, used_in));
                let with_field = scope.spawn(|| Lists::new(count, with_field));
                let stored = scope.spawn(|| Lists::new(count, stored));
                let included_by = scope.spawn(|| Lists::new(project.files.len(), included_by));
                // Everything that comes after needs it.
                scope.spawn(|| project.macros.headers().prepare());
                let changes = changes();
                (
                    declared.join().expect(NO_CRASH),
                    used_in.join().expect(NO_CRASH),
                    with_field.join().expect(NO_CRASH),
                    stored.join().expect(NO_CRASH),
                    included_by.join().expect(NO_CRASH),
                    changes,
                )
            });
        self.declared = declared;
        self.used_in = used_in;
        self.with_field = with_field;
        self.stored = stored;
        self.included_by = included_by;
        self.changes = changes;
        for file in &mut self.files {
            file.used_names = Vec::new();
        }
        let doubtful = self.files().filter(|&file| self.file(file).has_doubt());
        self.doubtful = doubtful.collect();
    }

    /// Adds what the files in other languages include, such as C++ or assembly: a header can be
    /// useful to them. [`Includes::find`] reads it.
    pub fn add_others(&mut self, others: impl IntoIterator<Item = Includes>) {
        self.others.extend(others);
        self.seen_by_others = OnceLock::new();
    }

    /// Adds the paths of the templates, such as `config.h.in`, that are not read because nothing
    /// includes them. [`IncludedFiles::unused_templates`] gives them. Without it,
    /// [`Project::change`] doesn't know that a new `#include` needs one of them.
    ///
    /// [`IncludedFiles::unused_templates`]: c_parser::IncludedFiles::unused_templates
    pub fn add_unused_templates(&mut self, paths: impl IntoIterator<Item = String>) {
        let names = paths.into_iter().filter_map(|path| {
            let name = path.rsplit('/').next()?;
            Some(header_name(name).into())
        });
        self.unused_templates.extend(names);
    }

    /// Whether a file in another language includes this one, directly or not.
    pub(crate) fn is_seen_by_others(&self, file: FileId) -> bool {
        let seen = self.seen_by_others.get_or_init(|| {
            let mut found = self.no_files();
            let mut left = Vec::new();
            let possible = self
                .others
                .iter()
                .flat_map(|one| self.headers().possible(one));
            let headers = possible.flat_map(|possible| possible.headers);
            left.extend(headers.filter_map(|header| self.file_of(header)));
            while let Some(file) = left.pop() {
                if found.insert(file) {
                    left.extend(self.included_in(file).flat_map(|(_, files)| files));
                }
            }
            found
        });
        seen.contains(file)
    }

    /// The files where one of the headers can be the wrong one.
    pub(crate) fn doubtful(&self) -> &[FileId] {
        &self.doubtful
    }

    /// What a file includes that is not in the project.
    pub(crate) fn missing(&self, file: FileId) -> Option<Missing> {
        let find = || self.files.iter().map(File::missing).collect::<Vec<_>>();
        self.missing.get_or_init(find)[file.index()]
    }

    /// Says which macros the build gives to some files. The files that are not in the project are
    /// ignored.
    pub fn set_given_macros<'f>(
        &mut self,
        files: impl IntoIterator<Item = (&'f str, Vec<GivenMacro>)>,
    ) {
        let files = files.into_iter();
        self.given =
            Given::new(files.filter_map(|(path, macros)| Some((self.find_file(path)?, macros))));
        self.forget();
    }

    /// Gives what says whether two `.c` files are never compiled for the same build, from their paths.
    /// When it isn't sure, it says `false`. It is asked very often, so it must be quick. A definition is then never the one of a file that is not
    /// built with it, and two definitions that are never together "depend on the build".
    pub fn set_apart(&mut self, are_apart: impl Fn(&str, &str) -> bool + Send + Sync + 'static) {
        self.apart = Apart::new(are_apart);
        self.forget();
    }

    /// Gives the condition of each number of [`BuildWhen::If`], for the folders and for the files. A test is a text: `SMP is on`, or `CHIP = esp32`
    /// for the value of an option. An option has only one value in a build. `counts` has the number of values of
    /// the options that can't have another one than those of the conditions.
    ///
    /// [`BuildWhen::If`]: c_parser::BuildWhen::If
    pub fn set_folder_conditions(
        &mut self,
        conditions: Vec<Condition>,
        counts: &HashMap<String, usize>,
    ) {
        self.build_folders = Folders::new(conditions, counts);
        self.compiled = PerFile::new(self.files.len());
    }

    pub(crate) fn has_folder_conditions(&self) -> bool {
        !self.build_folders.is_empty()
    }

    /// Which header an `#include` of `from` is in each build, when `file` leads to it. `None` when nothing says it.
    pub(crate) fn choice(&self, file: FileId, from: FileId, number: usize) -> Option<Arc<Choice>> {
        let from = &self.file(from).includes;
        let include = &from.list[number];
        let choice = |has_whens| {
            let file = &self.file(file).includes;
            let ways = self.headers().in_folders(file, from, include, has_whens)?;
            self.build_folders.choice(ways, include)
        };
        // When each file is compiled makes the conditions longer, and is rarely needed: two files that need two
        // chips never take their headers in the same build.
        choice(false).or_else(|| choice(true))
    }

    /// When a file is compiled, or can be read when it is a header. `None` when the build files don't say it.
    pub(crate) fn compiled(&self, file: FileId) -> Option<&Compiled> {
        if self.build_folders.is_empty() {
            return None;
        }
        let compiled = self.compiled.get_or_find(file, || {
            if self.is_code(file) && !self.is_only_compiled(file) {
                return None;
            }
            let written = self.written_includes(file)?;
            let whens = self.headers();
            let whens = whens.read_when(&self.file(file).includes, written)?;
            self.build_folders.compiled(&whens)
        });
        compiled.as_ref()
    }

    /// When a file is compiled, or can be read when it is a header, as the build files write it. `None` when they don't say it.
    pub fn built_when(&self, file: FileId) -> Option<Condition> {
        let compiled = self.compiled(file)?;
        Some(Self::without_marks(&compiled.condition))
    }

    /// How the `#include`s of a header are written, when the compiler looks for it in its folders. `None` when another
    /// file reads it from its own folder.
    fn written_includes(&self, file: FileId) -> Option<Vec<&str>> {
        let folder = folder_of(self.file(file).path());
        let mut written: Vec<&str> = Vec::new();
        let mut same_folder = vec![file];
        let mut at = 0;
        while let Some(&file) = same_folder.get(at) {
            at += 1;
            for &(id, number) in self.included_by(file) {
                let from = self.file(id);
                let include = &from.includes.list[number as usize];
                if !self.headers().is_next_to(&from.includes, include) {
                    if !written.contains(&&*include.path) {
                        written.push(&include.path);
                    }
                } else if folder_of(from.path()) != folder || !from.path().ends_with(".h") {
                    return None;
                } else if !same_folder.contains(&id) {
                    // A header of the same folder: the compiler finds both in the same way.
                    same_folder.push(id);
                }
            }
        }
        Some(written)
    }

    pub(crate) fn is_code(&self, file: FileId) -> bool {
        self.file(file).path().ends_with(".c")
    }

    /// Whether this is a `.c` file that no other one includes: it would also be built with this one.
    fn is_only_compiled(&self, file: FileId) -> bool {
        self.is_code(file) && self.included_by(file).is_empty()
    }

    /// Gives the files that are linked together: the programs and the libraries of the project. A function is then
    /// the one of the same program. `is_known` says whether all the programs of a file are there, from its path. The
    /// files that are not in the project are ignored. The conditions are those of
    /// [`Self::set_folder_conditions`], which must be called before.
    pub fn set_programs(&mut self, programs: &[Program], is_known: impl Fn(&str) -> bool) {
        let find = |path: &str| {
            let mut found: Vec<_> = self.find_file(path).into_iter().collect();
            let mut at = 0;
            // What a `.c` file includes is compiled with it.
            while let Some(&file) = found.get(at) {
                at += 1;
                let included = self.included_in(file).flat_map(|(_, files)| files);
                for file in included.filter(|&file| self.is_code(file)) {
                    if !found.contains(&file) {
                        found.push(file);
                    }
                }
            }
            found
        };
        let unknown = self
            .files()
            .filter(|&file| !is_known(self.file(file).path()));
        let mut count = 0;
        let mut condition = |when| {
            let known = self.build_folders.condition(when).cloned();
            known.unwrap_or_else(|| {
                count += 1;
                Condition::Test(format!("{OPTION}unknown {count}"))
            })
        };
        self.programs = Programs::new(programs, &mut condition, find, unknown.collect());
        self.around_headers = PerFile::new(self.files.len());
    }

    /// The programs of the files that include a header.
    pub(crate) fn programs_around(&self, header: FileId) -> &AroundHeader {
        self.around_headers.get_or_find(header, || {
            let users = self.users(header).into_iter();
            let code = users.filter(|&file| self.is_code(file));
            self.programs.around_header(code)
        })
    }

    /// The same as [`Self::are_apart`], from the paths alone: one of them is in another language.
    pub(crate) fn are_paths_apart(&self, one: &str, other: &str) -> bool {
        !one.ends_with(".h") && self.apart.are_apart(one, other)
    }

    /// Whether two files are never compiled for the same build, or never read when they are headers.
    pub(crate) fn are_apart(&self, one: FileId, other: FileId) -> bool {
        if one == other {
            return false;
        }
        if let (Some(one), Some(other)) = (self.compiled(one), self.compiled(other))
            && self.build_folders.are_apart(one, other)
        {
            return true;
        }
        self.apart.is_known()
            && self.is_only_compiled(one)
            && self.is_only_compiled(other)
            && self
                .apart
                .are_apart(self.file(one).path(), self.file(other).path())
    }

    /// Whether a call of one of these files never reaches the other one: they are for different builds, or for different programs.
    pub fn are_never_together(&self, one: FileId, other: FileId) -> bool {
        self.are_apart(one, other) || self.programs.have_no_common(one, other)
    }

    /// Whether the build gives a macro to a file, or to one that includes it.
    pub fn is_given(&self, name: NameId, file: FileId) -> bool {
        let files = self.given.files(self.name(name));
        files.binary_search(&file).is_ok()
            || self.header_of(file).is_some_and(|header| {
                let mut files = files.iter();
                files.any(|&file| self.seen_from(file).contains(header))
            })
    }

    /// The macros that a file always gets from the build, and that nothing in the project changes.
    pub(crate) fn always_given(&self, file: FileId) -> Condition {
        // `vset.c` includes `expr.c`, which is also a program with `-DTEST_MAIN`.
        if !self.included_by(file).is_empty() {
            return Condition::Always;
        }
        let known = self.given.always(file).filter(|text| {
            let name = self.names.find(text);
            name.is_some_and(|name| !self.changes(text) && self.undefined_in(name).is_empty())
        });
        let known = known.map(|name| Condition::Defined(name.to_owned()));
        Condition::all(known.collect::<Vec<_>>())
    }

    /// The files that include missing system headers, and the headers of the project that have
    /// the same name: `<stdint.h>` can be one of them, but usually isn't.
    pub(crate) fn system_headers(&self) -> &[(FileId, Vec<FileId>)] {
        self.system_headers.get_or_init(|| {
            let mut known = HashMap::new();
            let mut found = Vec::new();
            for (id, file) in self.files().zip(&self.files) {
                if self.headers().has_search_path(&file.includes) {
                    continue;
                }
                let mut same_name = Vec::new();
                for include in file.missing_from_system() {
                    same_name.extend_from_slice(self.with_same_name(include, &mut known));
                }
                if !same_name.is_empty() {
                    same_name.sort();
                    same_name.dedup();
                    found.push((id, same_name));
                }
            }
            found
        })
    }

    /// The `#include`s of system headers that are there in all the builds, when the project also has
    /// headers with this name. The project makes its own `stdint.h` for the systems without it: it
    /// declares the same names. `header` is one of these headers.
    pub(crate) fn replaced_headers(&self, header: FileId) -> &[Replaced] {
        let all = self.replaced_headers.get_or_init(|| {
            let mut known = HashMap::new();
            let mut found: HashMap<FileId, Vec<Replaced>> = HashMap::new();
            for (file, content) in self.files().zip(&self.files) {
                for include in content.always_from_system() {
                    for &header in self.with_same_name(include, &mut known) {
                        found.entry(header).or_default().push(Replaced {
                            file,
                            include: include.clone(),
                        });
                    }
                }
            }
            found
        });
        all.get(&header).map_or(&[], Vec::as_slice)
    }

    /// In order.
    fn with_same_name<'k, 'i>(
        &self,
        include: &'i IncludedPath,
        known: &'k mut HashMap<&'i str, Vec<FileId>>,
    ) -> &'k [FileId] {
        known.entry(&include.path).or_insert_with(|| {
            let headers = self.headers().with_same_name(include).into_iter();
            let mut files: Vec<_> = headers.filter_map(|id| self.file_of(id)).collect();
            files.sort();
            files
        })
    }

    pub fn headers(&self) -> &Headers {
        self.macros.headers()
    }

    /// The numbers of all the files.
    pub fn files(&self) -> impl Iterator<Item = FileId> + Clone + use<> {
        (0..self.files.len() as u32).map(FileId)
    }

    /// An empty set of files.
    pub(crate) fn no_files(&self) -> Files {
        Files::new(self.files.len())
    }

    pub fn file(&self, id: FileId) -> &File {
        &self.files[id.index()]
    }

    /// Whether a file only answers when nothing else does, because a build made it, or because the people of the project
    /// don't keep it with their files. See [`Macros::set_second`].
    pub fn is_second(&self, file: FileId) -> bool {
        self.second.get(file.index()) == Some(&true)
    }

    /// Whether this is the text of a file when it was read.
    pub fn has_text(&self, file: FileId, text: &[u8]) -> bool {
        self.file(file).text == TextHash::new(text)
    }

    pub fn find_file(&self, path: &str) -> Option<FileId> {
        self.by_path.get(path).copied()
    }

    pub fn name(&self, id: NameId) -> &str {
        self.names.text(id)
    }

    pub fn count_names(&self) -> usize {
        self.names.len()
    }

    /// All the names, declared in the project or only used. The first ones can be left out: the new names are always
    /// the last ones, and none is ever removed.
    pub fn names_from(&self, first: usize) -> impl Iterator<Item = (NameId, &str)> {
        (first..self.names.len()).map(|index| {
            let id = NameId::new(index);
            (id, self.name(id))
        })
    }

    pub fn find_name(&self, name: &str) -> Option<NameId> {
        self.names.find(name)
    }

    pub fn declared(&self, place: Place) -> &Declared {
        &self.file(place.file).declared[place.number as usize]
    }

    pub fn name_of(&self, place: Place) -> &str {
        self.name(self.declared(place).name)
    }

    /// The function or variable that is defined, when a definition is only another name for it.
    pub fn alias_of(&self, place: Place) -> Option<&str> {
        self.declared(place).alias().map(|name| self.name(name))
    }

    /// The functions and variables that are only another name for this one.
    pub fn aliases(&self, name: NameId) -> Vec<Place> {
        let places = self.files().flat_map(|file| {
            let declared = self.file(file).declared.iter().zip(0..);
            let aliases = declared.filter(|(one, _)| one.alias == Some(name));
            aliases.map(move |(_, number)| Place { file, number })
        });
        places.collect()
    }

    /// When a definition is compiled.
    pub fn condition(&self, place: Place) -> Cow<'_, Condition> {
        let declared = self.declared(place);
        let condition = self.conditions.get(declared.condition);
        if declared.is_from_build() {
            Cow::Owned(Self::without_marks(condition))
        } else {
            Cow::Borrowed(condition)
        }
    }

    /// The condition of the code at an offset of a file.
    pub fn condition_at(&self, file: FileId, offset: usize) -> &Condition {
        self.conditions.get(self.file(file).condition_at(offset))
    }

    /// The parts of a file that have the same condition, in order. What comes before the first one is always there. A part
    /// starts at the end of the line of its `#if`, and the last one has no end.
    pub fn zones(&self, file: FileId) -> impl Iterator<Item = (Range<usize>, &Condition)> {
        let zones = &self.file(file).zones;
        let ends = zones.iter().skip(1).map(|&(start, _)| start as usize);
        let ends = ends.chain([usize::MAX]);
        let all = zones.iter().zip(ends);
        all.map(|(&(start, condition), end)| (start as usize..end, self.get_condition(condition)))
    }

    /// The files that use a name, whatever it means there.
    pub fn used_in(&self, name: NameId) -> &[FileId] {
        self.used_in.get(name.index())
    }

    /// The files where a name is written as a field, or as a word that can be one in the arguments of a macro. In order.
    pub fn files_with_field(&self, name: NameId) -> Vec<FileId> {
        let files = self.files().filter(|&id| {
            let file = self.file(id);
            let words = [&file.fields, &file.own_fields, &file.other_words];
            words.into_iter().any(|words| words.contains(&name))
        });
        let others = self.used_in(name).iter().copied();
        let others = others.chain(self.declared_as(name).iter().map(|place| place.file));
        let mut files: Vec<_> = files.chain(others).collect();
        files.sort();
        files.dedup();
        files
    }

    /// The files with a structure that has this field.
    pub fn with_field(&self, field: NameId) -> &[FileId] {
        self.with_field.get(field.index())
    }

    /// Everything that declares or defines something in a file.
    pub fn places(&self, file: FileId) -> impl Iterator<Item = Place> + use<> {
        let count = self.file(file).declared.len() as u32;
        (0..count).map(move |number| Place { file, number })
    }

    /// Everything that declares or defines a name, in the order of the files.
    pub fn declared_as(&self, name: NameId) -> &[Place] {
        self.declared.get(name.index())
    }

    /// What a file declares with this name.
    pub(crate) fn places_in(&self, file: FileId, name: NameId) -> impl Iterator<Item = Place> {
        let places = self.declared_as(name);
        let first = places.partition_point(|place| place.file < file);
        let own = places[first..].iter().copied();
        own.take_while(move |place| place.file == file)
    }

    pub(crate) fn macros_in(&self, file: FileId, name: NameId) -> impl Iterator<Item = Place> {
        let own = self.places_in(file, name);
        own.filter(|&place| self.declared(place).kind == Kind::Macro)
    }

    pub fn stored_in(&self, field: NameId) -> &[(FileId, u32)] {
        self.stored.get(field.index())
    }

    /// Adds the calls through a pointer to the links. The types of the whole project have to be followed for that, and it can
    /// take longer than reading it: without them, such a call can be for any field with the same name.
    pub fn set_pointers(&mut self, links: PointerLinks) {
        self.pointers = Some(Box::new(links));
    }

    /// Forgets them: they take memory, and a change of the code makes them wrong.
    pub fn forget_pointers(&mut self) {
        self.pointers = None;
    }

    pub fn pointers(&self) -> Option<&PointerLinks> {
        self.pointers.as_deref()
    }

    /// The functions stored in the fields with this name. `find` looks for them the first time.
    pub(crate) fn stored_functions(
        &self,
        field: NameId,
        find: impl FnOnce() -> Vec<Link>,
    ) -> Arc<[Link]> {
        if let Some(known) = self.stored_functions.read().expect(NO_CRASH).get(&field) {
            return known.clone();
        }
        // Without the lock: looking for them can ask for other fields.
        let found: Arc<[Link]> = find().into();
        let mut known = self.stored_functions.write().expect(NO_CRASH);
        known.entry(field).or_insert(found).clone()
    }

    pub(crate) fn header_of(&self, file: FileId) -> Option<HeaderId> {
        self.header_of[file.index()]
    }

    pub(crate) fn file_of(&self, header: HeaderId) -> Option<FileId> {
        self.file_of[header as usize]
    }

    /// The files that include this one.
    pub fn included_from(&self, file: FileId) -> impl Iterator<Item = FileId> {
        self.included_by(file).iter().map(|&(from, _)| from)
    }

    pub(crate) fn included_by(&self, file: FileId) -> &[(FileId, u32)] {
        self.included_by.get(file.index())
    }

    /// What each `#include` of a file can be, and its condition.
    pub(crate) fn included_in(
        &self,
        file: FileId,
    ) -> impl Iterator<Item = (&Condition, Vec<FileId>)> {
        let content = self.file(file);
        let includes = content.includes.list.iter().zip(&content.included);
        includes.map(move |(include, included)| {
            let headers = included.possible.headers.iter();
            let headers = headers.filter_map(|&header| self.file_of(header));
            (self.condition_at(file, include.start), headers.collect())
        })
    }

    pub(crate) fn get_condition(&self, id: ConditionId) -> &Condition {
        self.conditions.get(id)
    }

    pub(crate) fn is_for_c(&self, id: ConditionId) -> bool {
        self.conditions.is_for_c(id)
    }

    /// The condition of something in a file, to compare it with those of other files. A macro that
    /// is not the same everywhere gets the number of the file.
    pub(crate) fn global_condition(&self, id: ConditionId, file: FileId) -> Condition {
        let condition = self.get_condition(id);
        if self.has_changes(id) {
            self.mark_changes(condition, file)
        } else {
            condition.clone()
        }
    }

    /// Whether a condition contains a macro that is not the same everywhere.
    fn has_changes(&self, id: ConditionId) -> bool {
        let known = self.have_changes.get_or_init(|| {
            let changes =
                |text: &str| text.starts_with(BUILD) || words(text).any(|word| self.changes(word));
            let conditions = self.conditions.iter();
            conditions.map(|one| any_text(one, &changes)).collect()
        });
        known[id.index()]
    }

    fn changes(&self, name: &str) -> bool {
        let name = self.names.find(name);
        let count = name.and_then(|name| self.changes.get(name.index()));
        count.is_some_and(|&count| count > 0)
    }

    /// How to show what the build decides, when several templates decide the same name:
    /// `SIZE in a/config.h.in`.
    pub(crate) fn with_template(&self, option: &str) -> Condition {
        let (name, file) = option.split_once(MARK).unwrap_or((option, ""));
        let name = name.trim_start_matches(BUILD);
        let path = file
            .parse()
            .map_or("", |file| self.file(FileId(file)).path());
        Condition::Defined(format!("{name} in {path}"))
    }

    /// The same condition, as it is written.
    pub(crate) fn without_marks(condition: &Condition) -> Condition {
        let is_digit = |one: char| one.is_ascii_digit();
        let clean = |text: &String| {
            if text.starts_with(CHOICE) {
                return String::new();
            }
            let mut parts = text.trim_start_matches(BUILD).split(MARK);
            let first = parts.next().unwrap_or_default().to_owned();
            parts.fold(first, |text, part| text + part.trim_start_matches(is_digit))
        };
        let list = |parts: &[Condition]| {
            let parts = parts.iter().map(Self::without_marks);
            parts.collect::<Vec<_>>()
        };
        match condition {
            Condition::Always | Condition::Never => condition.clone(),
            Condition::Defined(name) => Condition::Defined(clean(name)),
            Condition::Test(text) => {
                shown_option(text, false).unwrap_or_else(|| Condition::Test(clean(text)))
            }
            Condition::Not(inner) => match &**inner {
                Condition::Test(text) if text.starts_with(OPTION) => {
                    shown_option(text, true).unwrap_or(Condition::Always)
                }
                inner => Self::without_marks(inner).negated(),
            },
            Condition::All(parts) => Condition::all(list(parts)),
            Condition::Any(parts) => Condition::any(list(parts)),
        }
    }

    /// How a macro is written in the conditions of [`Self::global_condition`].
    pub(crate) fn marked(&self, name: NameId, file: FileId) -> Cow<'_, str> {
        let text = self.name(name);
        if self
            .changes
            .get(name.index())
            .is_none_or(|&count| count == 0)
        {
            text.into()
        } else {
            format!("{text}{MARK}{}", file.0).into()
        }
    }

    fn mark_changes(&self, condition: &Condition, file: FileId) -> Condition {
        let mark = |text: &String| {
            if text.starts_with(BUILD) {
                return format!("{text}{MARK}{}", file.0);
            }
            if !words(text).any(|word| self.changes(word)) {
                return text.clone();
            }
            // The number is on the macro: `A@5 == 1` and `A@6 == 2` say nothing about each other.
            let is_end = |one: char| !one.is_alphanumeric() && !matches!(one, '_' | '\'');
            let mut marked = String::new();
            for part in text.split_inclusive(is_end) {
                let word = part.trim_end_matches(is_end);
                marked += word;
                if self.changes(word) {
                    marked += &format!("{MARK}{}", file.0);
                }
                marked += &part[word.len()..];
            }
            marked
        };
        let list = |parts: &[Condition]| {
            let parts = parts.iter().map(|part| self.mark_changes(part, file));
            parts.collect::<Vec<_>>()
        };
        match condition {
            Condition::Always | Condition::Never => condition.clone(),
            Condition::Defined(name) => Condition::Defined(mark(name)),
            Condition::Test(text) => Condition::Test(mark(text)),
            Condition::Not(inner) => self.mark_changes(inner, file).negated(),
            Condition::All(parts) => Condition::All(list(parts)),
            Condition::Any(parts) => Condition::Any(list(parts)),
        }
    }

    /// Whether a compiler can read two files together: one includes the other, or a third one
    /// includes both.
    pub(crate) fn are_together(&self, one: FileId, other: FileId) -> bool {
        self.includers(one).has_common(self.includers(other))
    }

    /// The files with an `#undef` of this name.
    pub(crate) fn undefined_in(&self, name: NameId) -> &[FileId] {
        let known = self.undefined_in.get_or_init(|| {
            let mut found: HashMap<_, Vec<_>> = HashMap::new();
            for (file, content) in self.files().zip(&self.files) {
                for &(name, _) in &content.undefined {
                    let files = found.entry(name).or_default();
                    if files.last() != Some(&file) {
                        files.push(file);
                    }
                }
            }
            found
        });
        known.get(&name).map_or(&[], Vec::as_slice)
    }

    /// The files that include another one, directly or not, and this one.
    pub(crate) fn includers(&self, file: FileId) -> &Files {
        self.includers.get_or_find(file, || {
            let mut found = self.no_files();
            found.insert(file);
            let mut left = vec![file];
            while let Some(file) = left.pop() {
                if let Some(known) = self.includers.get(file) {
                    found.add(known);
                    continue;
                }
                let includers = self.included_by(file).iter().map(|&(from, _)| from);
                left.extend(includers.filter(|&from| found.insert(from)));
            }
            found
        })
    }

    /// The files that include another one in all the builds, directly or not: no `#if` on the way
    /// decides it, and when an `#include` can be several headers, they all lead there.
    pub(crate) fn always_includers(&self, file: FileId) -> &Files {
        self.always_includers.get_or_find(file, || {
            let includes = self.sure_includes.get_or_init(|| self.find_sure_includes());
            let mut choices: Vec<_> = includes.choices.iter().collect();
            let mut found = self.no_files();
            found.insert(file);
            let mut left = vec![file];
            while !left.is_empty() {
                while let Some(file) = left.pop() {
                    if let Some(known) = self.always_includers.get(file) {
                        found.add(known);
                        continue;
                    }
                    let includers = includes.from.get(file.index()).iter().copied();
                    left.extend(includers.filter(|&from| found.insert(from)));
                }
                choices.retain(|(headers, from)| {
                    let leads = headers.iter().all(|&file| found.contains(file));
                    if leads {
                        let from = from.iter().copied();
                        left.extend(from.filter(|&from| found.insert(from)));
                    }
                    !leads
                });
            }
            found
        })
    }

    fn find_sure_includes(&self) -> SureIncludes {
        let mut from = Vec::new();
        let mut choices: HashMap<Vec<FileId>, Vec<FileId>> = HashMap::new();
        for (file, content) in self.files().zip(&self.files) {
            let included = content.included.iter();
            for one in included.filter(|one| one.condition == ConditionId::ALWAYS) {
                let headers = one.possible.headers.iter();
                let headers: Option<Vec<_>> = headers.map(|&id| self.file_of(id)).collect();
                match headers.as_deref() {
                    // One of them can't lead anywhere.
                    None | Some([]) => {}
                    Some(&[header]) => from.push((header.index(), file)),
                    Some(_) => choices
                        .entry(headers.unwrap_or_default())
                        .or_default()
                        .push(file),
                }
            }
        }
        SureIncludes {
            from: Lists::new(self.files.len(), from.into_iter()),
            choices: choices.into_iter().collect(),
        }
    }

    /// The headers that a file sees.
    pub(crate) fn seen_from(&self, file: FileId) -> &Arc<Seen> {
        self.seen.get_or_find(file, || match self.header_of(file) {
            Some(header) => self.headers().seen_from_header(header),
            None => Arc::new(self.headers().seen_from(&self.file(file).includes)),
        })
    }

    /// The headers that a file includes, directly or not, in at least one build.
    pub fn headers_of(&self, file: FileId) -> impl Iterator<Item = FileId> {
        self.seen_from(file)
            .iter()
            .filter_map(|header| self.file_of(header))
    }

    /// Whether a file is another one, or includes it in at least one build.
    pub fn sees(&self, file: FileId, other: FileId) -> bool {
        let header = self.header_of(other);
        file == other || header.is_some_and(|header| self.seen_from(file).contains(header))
    }

    /// Whether the build can define a macro: a file that nothing includes tests it, with
    /// `#ifdef CONFIG_A`, without seeing any definition.
    pub(crate) fn is_from_build(&self, name: NameId) -> bool {
        const TRIED: usize = 32;
        let declared = self.declared_as(name);
        let users = self.used_in(name).iter().copied();
        let users = users.filter(|&user| {
            let mut uses = self.file(user).uses.iter();
            self.included_by(user).is_empty()
                && uses.any(|used| used.name == name && used.is_test())
        });
        users.take(TRIED).any(|user| {
            let seen = self.seen_from(user);
            !declared.iter().any(|place| {
                let header = self.header_of(place.file);
                place.file == user || header.is_some_and(|header| seen.contains(header))
            })
        })
    }

    /// Whether a name can also come from outside the project, such as `snprintf`: some files use it
    /// without seeing anything that declares it.
    pub(crate) fn is_outside(&self, name: NameId) -> bool {
        // Not all the files: among the thousands that use `BIT`, one that doesn't see its definition says
        // nothing about the others.
        const TRIED: usize = 32;
        if let Some(known) = self.are_outside.read().expect(NO_CRASH).get(&name) {
            return *known;
        }
        let declared = self.declared_as(name);
        let mut users = self.used_in(name).iter().take(TRIED);
        let is_outside = users.any(|&user| {
            let seen = self.seen_from(user);
            !declared.iter().any(|place| {
                let header = self.header_of(place.file);
                place.file == user || header.is_some_and(|header| seen.contains(header))
            })
        });
        let mut known = self.are_outside.write().expect(NO_CRASH);
        known.insert(name, is_outside);
        is_outside
    }

    /// What a file needs from those that come before it.
    pub(crate) fn needs(&self, file: FileId) -> Arc<Needs> {
        if let Some(known) = self.needs.read().expect(NO_CRASH).get(&file) {
            return known.clone();
        }
        let seen = self.seen_from(file);
        let used = self.file(file).uses.iter().filter(|used| !used.is_local());
        let mut names: Vec<_> = used.map(|used| used.name).collect();
        names.sort();
        names.dedup();
        names.retain(|&name| {
            let declared = self.declared_as(name);
            let mut declared = declared.iter().map(|place| place.file);
            let is_there = |place: FileId| {
                let header = self.header_of(place);
                place == file || header.is_some_and(|header| seen.contains(header))
            };
            declared.len() > 0 && !declared.any(is_there)
        });
        let found = Arc::new(Needs {
            names,
            defaults: self.defaults(file),
        });
        let mut known = self.needs.write().expect(NO_CRASH);
        known.insert(file, found.clone());
        found
    }

    /// Whether a name is used in a part of a file.
    pub(crate) fn uses_inside(&self, file: FileId, range: Range<usize>, name: NameId) -> bool {
        let uses = &self.file(file).uses;
        let first = uses.partition_point(|used| used.start() < range.start);
        let mut inside = uses[first..]
            .iter()
            .take_while(|used| used.start() < range.end);
        inside.any(|used| used.name == name)
    }

    fn defaults(&self, file: FileId) -> Vec<NameId> {
        let macros = self.file(file).declared.iter();
        let macros = macros.filter(|one| one.kind == Kind::Macro);
        let is_default = |one: &&Declared| {
            let condition = self.get_condition(one.condition);
            *condition != Condition::Always && tests(condition, self.name(one.name))
        };
        distinct(macros.filter(is_default).map(|one| one.name))
    }

    /// Whether a header can change what the headers of the system give: `#define _GNU_SOURCE`.
    pub(crate) fn sets_the_system(&self, file: FileId) -> bool {
        let is_for_system = |name: &str| {
            let mut letters = name.chars();
            let is_reserved = letters.next() == Some('_')
                && letters
                    .next()
                    .is_some_and(|one| one == '_' || one.is_ascii_uppercase());
            is_reserved && !name.ends_with("_H") && !name.ends_with("_H_")
        };
        let seen = self.seen_from(file);
        let seen = seen.iter().filter_map(|header| self.file_of(header));
        let mut files = seen.chain([file]);
        files.any(|file| {
            let mut declared = self.file(file).declared.iter();
            declared.any(|one| one.kind == Kind::Macro && is_for_system(self.name(one.name)))
        })
    }

    /// The number of folders that contain both files.
    pub(crate) fn closeness(&self, one: FileId, other: FileId) -> usize {
        let (mut one, mut other) = (self.folder_of[one.index()], self.folder_of[other.index()]);
        // A folder has a greater number than those around it.
        while one != other {
            if one > other {
                one = self.folders[one as usize].parent;
            } else {
                other = self.folders[other as usize].parent;
            }
        }
        self.folders[one as usize].depth as usize
    }
}

/// All the folders of these files, and the one of each file. What is around all of them comes
/// first.
fn find_folders(files: &[File]) -> (Vec<Folder>, Vec<u32>) {
    let mut folders = vec![Folder {
        parent: 0,
        depth: 0,
    }];
    let mut known: HashMap<(u32, &str), u32> = HashMap::new();
    let folder_of = files.iter().map(|file| {
        let path = file.path();
        let path = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        path.split('/').fold(0, |parent, name| {
            *known.entry((parent, name)).or_insert_with(|| {
                let depth = folders[parent as usize].depth + 1;
                folders.push(Folder { parent, depth });
                folders.len() as u32 - 1
            })
        })
    });
    let folder_of = folder_of.collect();
    (folders, folder_of)
}
