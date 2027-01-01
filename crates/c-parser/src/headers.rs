//! Which headers a file can see through its `#include` lines.
//!
//! A file is a header when another file can include it: it can also be a `.c` file.
//!
//! Usually, the folders where a compiler looks for headers are not known. So `<asm/page.h>` is every
//! header whose path ends like this, or the closest ones when some are closer to the file. When the
//! build files say these folders, it is the first one in them (see `search_path.rs`).

pub(crate) mod compare;

use crate::{Saved, saved_struct};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::rc::Rc;
use std::sync::{Arc, OnceLock, RwLock};

use crate::directive::{self, Directive, DirectiveKind, Directives};
use crate::hash::{HashMap, HashSet};
use crate::kept::kept;
use crate::search_path::{
    BuildWhen, Compiled, InFolder, InWay, PathChoices, ReadWhen, SearchPath, SearchPaths, WayId,
};
use crate::source::Source;
use crate::system::is_system_header;
use crate::template::{header_name, is_template};
use crate::threads::in_parallel;

/// The number of a header in [`Headers`].
pub type HeaderId = u32;
/// A folder that contains a header, or another folder.
type FolderId = u32;
/// The name of a file or a folder.
type NameId = u32;
/// A path written after `#include`: `<asm/page.h>` has the same number everywhere.
type TargetId = u32;
/// Several ways to compile, for the files that all include a header.
type SetId = u32;

const ROOT: FolderId = 0;

/// A set of headers: those that a file can see.
#[derive(Clone, Debug, Default)]
pub struct Seen(Vec<u64>);

/// What a file includes, as it is written.
#[derive(Clone, Debug, Default)]
pub struct Includes {
    /// The one of the file, from the folder of the project.
    pub path: Box<str>,
    /// In the order of the file. Those whose name comes from a macro are only there after [`Includes::complete`], when
    /// something says what it is. Those of `-include` come first.
    pub list: Vec<IncludedPath>,
    /// `#include NAME`: the offset of its `#`, and the name.
    pub computed: Vec<(usize, Box<str>)>,
    /// `#define NAME "a.h"`
    pub named: Vec<NamedPath>,
}

/// A macro that is the path of a header.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NamedPath {
    pub name: Box<str>,
    /// Without the quotes.
    pub path: Box<str>,
    /// `"path"`, and not `<path>`.
    pub is_local: bool,
}

impl NamedPath {
    /// From the name of a macro and its text. `None` when it is something else than a path.
    pub fn read(name: &str, text: &str) -> Option<Self> {
        /// Not a version, nor an address.
        const ENDS: [&str; 7] = [".h", ".c", ".inc", ".def", ".hpp", ".tbl", ".in"];
        let text = text.trim();
        let inside = |open: char, close: char| text.strip_prefix(open)?.strip_suffix(close);
        let (path, is_local) = match inside('"', '"') {
            Some(path) => (path, true),
            None => (inside('<', '>')?, false),
        };
        let is_path = !path.is_empty()
            && ENDS.iter().any(|end| path.ends_with(end))
            && !path.contains(|one: char| one.is_whitespace() || "\"<>%\\".contains(one));
        is_path.then(|| Self {
            name: name.into(),
            path: path.into(),
            is_local,
        })
    }
}

/// What the lines of a file don't say of its `#include`s: the paths behind the macros, and the headers of `-include`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GivenIncludes {
    /// The macros of the code that are a path, in order. The same name can be there several times.
    of_code: Vec<NamedPath>,
    /// Those of the commands: `-DNAME='"a.h"'`.
    of_build: Vec<NamedPath>,
    /// The headers of `-include` of each file, in the order of the paths.
    files: Vec<(Box<str>, Vec<Box<str>>)>,
}

saved_struct!(NamedPath {
    name,
    path,
    is_local
});
saved_struct!(GivenIncludes {
    of_code,
    of_build,
    files
});

impl GivenIncludes {
    /// From all the files of a project.
    pub fn new<'i>(files: impl IntoIterator<Item = &'i Includes>) -> Self {
        let mut of_code: Vec<NamedPath> = Vec::new();
        for file in files {
            of_code.extend(file.named.iter().cloned());
        }
        of_code.sort();
        of_code.dedup();
        Self {
            of_code,
            ..Self::default()
        }
    }

    /// Adds what the build files say. A header of `-include` is a path from the folder of the project, or a whole one.
    pub fn with_build(
        mut self,
        mut named: Vec<NamedPath>,
        mut files: Vec<(Box<str>, Vec<Box<str>>)>,
    ) -> Self {
        named.sort();
        named.dedup();
        files.sort();
        (self.of_build, self.files) = (named, files);
        self
    }

    /// The same, with what the build files said the last time.
    pub fn with_build_of(self, other: &Self) -> Self {
        Self {
            of_build: other.of_build.clone(),
            files: other.files.clone(),
            ..self
        }
    }

    /// The only path that a name can be in a file. `None` when nothing says which one.
    fn path_of<'g>(&'g self, name: &str, own: &'g [NamedPath]) -> Option<&'g NamedPath> {
        let of_name = |list: &'g [NamedPath]| {
            let start = list.partition_point(|one| *one.name < *name);
            let all = list[start..].iter();
            all.take_while(move |one| *one.name == *name)
        };
        let own: Vec<_> = own.iter().filter(|one| *one.name == *name).collect();
        let others = of_name(&self.of_code).take(if own.is_empty() { usize::MAX } else { 0 });
        let mut all = own
            .iter()
            .copied()
            .chain(others)
            .chain(of_name(&self.of_build));
        let first = all.next()?;
        all.all(|one| one == first).then_some(first)
    }
}

/// An `#include` line.
#[derive(Clone, Debug)]
pub struct IncludedPath {
    /// Offset of the `#`.
    pub start: usize,
    /// Without the quotes.
    pub path: Box<str>,
    /// `"name"`: first looked for in the folder of the file.
    pub is_local: bool,
    /// A comment says to keep it, `// IWYU pragma: keep`, even if nothing needs it.
    pub is_kept: bool,
    /// It isn't written in the file: `-include a.h`. It is before the first line, and its path is the whole one.
    pub is_given: bool,
}

/// What an `#include` can be.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidates {
    /// Several when nothing says which one. None when the header is not in the project.
    pub headers: Vec<HeaderId>,
    /// The path leads to this header from the folder of the file, or the build files say that it is
    /// the first one in the folders where the compiler looks.
    pub is_exact: bool,
    /// It can also be another header, which is not in the project.
    pub can_be_missing: bool,
    /// The path leads to one of them from the folder of the file, or from the folders that the build files give, each
    /// time that this file is compiled.
    pub is_in_folders: bool,
}

/// The files that something includes. Usually, they are all `.h` files, but some projects also
/// include `.c`, `.def` or `.inc` files. And `config.h` can only be there as `config.h.in`, a
/// template that `./configure` reads to make it.
///
/// It says which files are headers before anything is really read: give it every `.c`, `.h` and
/// `.h.in` file.
#[derive(Debug, Default)]
pub struct IncludedFiles {
    /// Only those that are not `.h` files.
    others: HashSet<OtherFile>,
    /// The names of the `.h` files, without their folders.
    names: HashSet<Box<str>>,
    templates: Vec<Template>,
}

/// A file such as `config.h.in`.
#[derive(Debug)]
struct Template {
    path: Box<str>,
    /// The names of the `.h` files that it includes.
    names: Vec<Box<str>>,
}

/// A file named by an `#include`.
#[derive(Debug, PartialEq, Eq, Hash)]
struct OtherFile {
    /// From the folder of the file that includes it, for `"name"`.
    exact: Option<Box<str>>,
    /// The end of its path, as it is written.
    end: Box<str>,
}

/// The headers of a project, and what they include.
#[derive(Debug, Default)]
pub struct Headers {
    files: Vec<Includes>,
    /// What completes the `#include`s of all the files.
    given: GivenIncludes,
    /// The files whose folders are known.
    compiled: Compiled,
    /// The files that come second, in order: see [`Headers::is_second`].
    second: Arc<[Box<str>]>,
    links: OnceLock<Links>,
    /// What each header can see.
    seen: Cache<HeaderId, Seen>,
    /// The core seen from each folder.
    cores: Cache<Around, Core>,
    /// The same cores, seen from their headers.
    graphs: Cache<Around, Graph>,
    /// For the files of a folder, the headers that always lead to another one.
    leading: Cache<(Around, HeaderId), Seen>,
}

/// What a change of the `#include`s of a file does to the others.
#[derive(Debug, Default)]
pub(crate) struct Replaced {
    /// The headers that the files which include the changed one didn't see before, or don't see any more.
    pub seen: Vec<HeaderId>,
    /// Those that lead to other headers now, without any change in their text.
    pub moved: Vec<HeaderId>,
}

/// Whether a list of paths, in order, has one of them.
fn has(list: &[Box<str>], path: &str) -> bool {
    list.binary_search_by(|one| (**one).cmp(path)).is_ok()
}

fn has_same_includes(one: &Includes, other: &Includes) -> bool {
    let mut pairs = one.list.iter().zip(&other.list);
    one.list.len() == other.list.len()
        && pairs.all(|(one, other)| (&one.path, one.is_local) == (&other.path, other.is_local))
}

/// What decides which header an `#include` is, for a file and all that it includes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Around {
    /// The folder of the file: the closest header is taken. The root when it doesn't matter.
    folder: FolderId,
    /// The folders where the compiler looks, when they are known.
    set: Option<SetId>,
    /// Whether the file comes second: what is beside it is then as good as the rest.
    is_second: bool,
}

/// What a file always includes, whatever each `#include` on the way really is.
///
/// `<asm/types.h>` can be one of eight headers. When they all include `<linux/int.h>`, it is there
/// for sure.
#[derive(Debug)]
pub struct Always<'h> {
    headers: &'h Headers,
    /// What each `#include` of the file can be.
    own: Vec<Vec<HeaderId>>,
    /// The same, with those that can be missing.
    all: Vec<HeaderId>,
    folder: Around,
    /// The headers between the file and the core.
    around: OnceCell<Graph>,
    core: Option<Arc<Core>>,
}

/// What is found once and kept, for all the threads.
#[derive(Debug)]
struct Cache<K, V>(RwLock<HashMap<K, Arc<V>>>);

/// The paths of the headers and what they include, all as numbers.
#[derive(Debug, Default)]
struct Links {
    names: HashMap<Box<str>, NameId>,
    folders: Vec<Folder>,
    inside: HashMap<(FolderId, NameId), FolderId>,
    /// The folder of each header.
    folder_of: Vec<FolderId>,
    /// The headers that have each name.
    by_name: Vec<Vec<HeaderId>>,
    /// What each header includes, in order.
    included: Lists<Possible>,
    targets: HashMap<Box<str>, TargetId>,
    /// The headers that are the only one with their name, but made for the tests of something
    /// else.
    doubtful: HashMap<HeaderId, TargetId>,
    target_kinds: Vec<TargetKind>,
    /// All the headers that each target can be.
    candidates: Lists<HeaderId>,
    /// For each folder, the copy of the project that contains it, or the root. `tools` is a copy
    /// when it has many headers such as `tools/include/linux/a.h`, for `include/linux/a.h`.
    copies: Vec<FolderId>,
    /// For each folder, the first one around it that is made for tests or examples, or the root.
    tests: Vec<FolderId>,
    /// One of the headers of the core.
    hub: Option<HeaderId>,
    /// The same as `included`, as it is written. Only when some folders are known.
    written: Lists<Written>,
    /// The folders of each way to compile.
    ways: Vec<Way>,
    /// The ways of each set, in order.
    sets: Vec<Vec<WayId>>,
    /// The ways to compile the files that include each header.
    set_of: Vec<Option<SetId>>,
    /// The same, without those that only have it in a folder made by the build: a file of the project is not there.
    readers_of: Vec<Option<SetId>>,
    set_of_file: HashMap<Box<str>, SetId>,
    /// What the files of each way see: in its folders, and with what can be somewhere else.
    seen_in_ways: Vec<(Seen, Option<Seen>)>,
    /// What each path is in all the ways, for `"a.h"` and for `<a.h>`.
    in_ways: Cache<(TargetId, bool), InWays>,
    choices: PathChoices,
    /// The same, for the headers.
    rejected: HashSet<(TargetId, HeaderId)>,
    chosen: HashMap<(HeaderId, TargetId), HeaderId>,
    /// Whether each header comes second.
    is_second: Vec<bool>,
    /// All the files that come second, in order.
    second: Arc<[Box<str>]>,
}

/// What has other `#include`s than in another version.
#[derive(Clone, Copy, Debug)]
enum Changed<'c> {
    Header(HeaderId),
    /// A compiled file, from its path.
    File(&'c str),
}

/// What an `#include` is in each way to compile. Hundreds of ways only give a few different results.
#[derive(Debug)]
struct InWays {
    /// The number of the result of each way.
    result_of: Vec<u32>,
    results: Vec<InOneWay>,
}

impl InWays {
    fn new<'w>(ways: impl Iterator<Item = &'w Way>, roots: &[Root], is_local: bool) -> Self {
        let mut numbers: HashMap<InOneWay, u32> = HashMap::default();
        let mut results = Vec::new();
        let result_of = ways.map(|way| {
            let result = InOneWay {
                inside: way.find(roots, is_local),
                is_open: way.is_open,
                is_unknown: way.is_unknown,
            };
            *numbers.entry(result).or_insert_with_key(|result| {
                results.push(result.clone());
                results.len() as u32 - 1
            })
        });
        let result_of = result_of.collect();
        Self { result_of, results }
    }
}

/// What an `#include` is in some ways to compile.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct InOneWay {
    inside: Vec<InFolder>,
    is_open: bool,
    is_unknown: bool,
}

/// With fewer ways than this, each one is looked at.
const MANY_WAYS: usize = 4;

/// The folder where the path of an `#include` starts from, to be this header.
#[derive(Clone, Copy, Debug)]
struct Root {
    folder: FolderId,
    header: HeaderId,
    /// See [`Headers::is_second`].
    is_second: bool,
}

/// What an `#include` asks for.
struct Wanted<'l> {
    /// `None` when the header that contains it can't be this one.
    target: Option<TargetId>,
    candidates: &'l [HeaderId],
    kind: TargetKind,
    is_local: bool,
}

/// An `#include` of a header, as it is written.
#[derive(Clone, Copy, Debug)]
struct Written {
    /// `None` for `#include "a.h"` when it is next to the header.
    target: Option<TargetId>,
    is_local: bool,
}

/// See [`SearchPath`].
#[derive(Debug)]
struct Way {
    folders: Vec<WayFolder>,
    /// The places of each folder in `folders`, in order. There can be hundreds of them.
    places: Vec<(FolderId, u32)>,
    /// Where each folder starts in `places`.
    starts: HashMap<FolderId, u32>,
    /// When its files are compiled in this way: each different condition.
    whens: Vec<BuildWhen>,
    is_open: bool,
    is_unknown: bool,
    is_complete: bool,
}

#[derive(Debug)]
struct WayFolder {
    folder: FolderId,
    when: BuildWhen,
    is_quoted: bool,
}

impl Way {
    /// When a folder is there.
    fn whens_of(&self, folder: FolderId) -> impl Iterator<Item = BuildWhen> {
        let start = self.starts.get(&folder).copied();
        let places = start.map_or(&[][..], |start| &self.places[start as usize..]);
        let places = places.iter().take_while(move |(known, _)| *known == folder);
        places.map(|&(_, place)| self.folders[place as usize].when)
    }

    /// The headers of these folders that the compiler can take, in the order of its folders. What comes after a
    /// folder that is always there is never taken.
    fn find(&self, roots: &[Root], is_local: bool) -> Vec<InFolder> {
        let mut inside: Vec<(u32, Root)> = Vec::new();
        for &root in roots {
            let Some(&start) = self.starts.get(&root.folder) else {
                continue;
            };
            let places = self.places[start as usize..].iter();
            let places = places.take_while(|(folder, _)| *folder == root.folder);
            inside.extend(places.map(|&(_, place)| (place, root)));
        }
        // In the same folder, the first candidate is the good one. A build can copy a header in a folder that comes before the
        // one of the project.
        inside.sort_by_key(|(place, root)| (root.is_second, *place));
        inside.dedup_by_key(|(place, _)| *place);
        let mut found = Vec::new();
        for (place, root) in inside {
            let one = &self.folders[place as usize];
            if one.is_quoted && !is_local {
                continue;
            }
            found.push((root.header, one.when));
            if one.when == BuildWhen::Always {
                break;
            }
        }
        found
    }
}

/// What an `#include` is, from the folders where the compiler looks.
#[derive(Debug, Default)]
struct Found {
    headers: Vec<HeaderId>,
    /// In some configurations, it is not in these folders.
    can_be_missing: bool,
    /// It is there in all of them.
    is_inside: bool,
    /// No folder has it: these headers only have the right path.
    is_by_path: bool,
    /// The same, when another tool also compiles the file, and can have other folders.
    is_a_guess: bool,
}

/// An `#include` whose header is in no known folder. See [`Headers::found_by_path`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundByPath {
    /// The number of the `#include` in its file.
    pub number: usize,
    /// The header that is linked, when there is only one.
    pub linked: Option<HeaderId>,
    /// All those that have this path, when none is linked.
    pub others: Vec<HeaderId>,
}

impl Found {
    /// Takes what was decided from the names that the files use, for a header that only has the right path.
    fn choose(&mut self, chosen: Option<HeaderId>, is_rejected: impl Fn(HeaderId) -> bool) {
        if self.is_a_guess {
            let before = self.headers.len();
            self.headers.retain(|&header| !is_rejected(header));
            self.can_be_missing |= self.headers.len() < before;
        }
        if self.is_by_path && self.headers.is_empty() {
            self.headers.extend(chosen);
        }
    }
}

/// Several lists in one vector.
#[derive(Debug)]
struct Lists<T> {
    all: Vec<T>,
    /// Where each list ends, after a first 0.
    ends: Vec<u32>,
}

#[derive(Debug)]
struct Folder {
    name: NameId,
    /// Always a smaller number.
    parent: FolderId,
    /// How many folders are around it.
    depth: u32,
}

/// What an `#include` of a header can be.
#[derive(Clone, Copy, Debug)]
enum Possible {
    Nothing,
    Header(HeaderId),
    /// Several headers, or one that can be the wrong one.
    Target(TargetId),
}

#[derive(Clone, Copy, Debug)]
struct TargetKind {
    /// The number of folders in its path.
    depth: u32,
    is_from_system: bool,
    /// See [`Links::doubtful`].
    is_doubtful: bool,
}

/// The headers that all lead to each other.
///
/// In a big project, there are hundreds of them, and most files include at least one: they see
/// all the others, and thousands of headers. This is found once, and not again for each file. It
/// is nearly the same for all the files: only the folders that contain a header with the same
/// name as another one change something.
#[derive(Debug)]
struct Core {
    /// Where the files that see it like this are.
    folder: Around,
    headers: Seen,
    /// All those that they can see.
    seen: Seen,
    /// The folders that contain a header which was chosen, or not, because of its place. In
    /// order.
    folders: Vec<FolderId>,
}

/// What includes each header of a core. An `#include` that can be several headers is followed
/// from all of them together.
#[derive(Debug, Default)]
struct Graph {
    /// For each header, the choices that contain it.
    choices_of: HashMap<HeaderId, Vec<u32>>,
    /// The number of headers in each choice.
    counts: Vec<u32>,
    /// For each choice, the headers that contain these `#include`s.
    from: Vec<Vec<HeaderId>>,
    /// The number of each choice.
    numbers: HashMap<Box<[HeaderId]>, u32>,
    /// The same when there is only one header.
    single: HashMap<HeaderId, u32>,
}

/// The search of what one file can see.
struct Search<'l> {
    links: &'l Links,
    /// The targets already followed, with the folder of the header that includes them: they lead
    /// to the same headers again.
    followed: HashMap<(TargetId, FolderId), Vec<HeaderId>>,
    /// The same when the folders of the compiler are known, for `"a.h"` and for `<a.h>`. The folder is
    /// the root when it doesn't matter.
    found: HashMap<(TargetId, bool, FolderId), Rc<Found>>,
    /// The folder of the file.
    folder: Around,
    core: Option<Arc<Core>>,
    seen: Seen,
    left: Vec<HeaderId>,
}

impl<K, V> Default for Cache<K, V> {
    fn default() -> Self {
        Self(RwLock::default())
    }
}

impl<K: Copy + Eq + std::hash::Hash, V> Cache<K, V> {
    fn get(&self, key: K, find: impl FnOnce() -> V) -> Arc<V> {
        let known = self
            .0
            .read()
            .expect("no thread stops here")
            .get(&key)
            .cloned();
        known.unwrap_or_else(|| {
            let found = Arc::new(find());
            let mut known = self.0.write().expect("no thread stops here");
            known.insert(key, found.clone());
            found
        })
    }
}

impl<T> Default for Lists<T> {
    fn default() -> Self {
        Self {
            all: Vec::new(),
            ends: vec![0],
        }
    }
}

impl<T> Lists<T> {
    fn len(&self) -> usize {
        self.ends.len() - 1
    }

    fn push(&mut self, list: impl IntoIterator<Item = T>) {
        self.all.extend(list);
        self.ends.push(self.all.len() as u32);
    }

    fn get(&self, number: u32) -> &[T] {
        let number = number as usize;
        &self.all[self.ends[number] as usize..self.ends[number + 1] as usize]
    }
}

impl Seen {
    pub(crate) fn with_room_for(count: usize) -> Self {
        Self(vec![0; count.div_ceil(64)])
    }

    pub fn iter(&self) -> impl Iterator<Item = HeaderId> {
        let words = self.0.iter().enumerate();
        words.flat_map(|(at, &word)| {
            let mut left = word;
            std::iter::from_fn(move || {
                let bit = (left != 0).then(|| left.trailing_zeros())?;
                left &= left - 1;
                Some(at as HeaderId * 64 + bit)
            })
        })
    }

    #[inline]
    pub fn contains(&self, id: HeaderId) -> bool {
        let word = self.0.get(id as usize / 64);
        word.is_some_and(|word| word >> (id % 64) & 1 == 1)
    }

    /// Adds a header. `false` when it was already there.
    pub(crate) fn insert(&mut self, id: HeaderId) -> bool {
        let word = &mut self.0[id as usize / 64];
        let bit = 1 << (id % 64);
        let is_new = *word & bit == 0;
        *word |= bit;
        is_new
    }

    pub(crate) fn remove(&mut self, id: HeaderId) {
        self.0[id as usize / 64] &= !(1 << (id % 64));
    }

    fn add(&mut self, others: &Self) {
        for (word, other) in self.0.iter_mut().zip(&others.0) {
            *word |= other;
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.0.iter().map(|word| word.count_ones() as usize).sum()
    }
}

impl Search<'_> {
    fn see(&mut self, id: HeaderId) {
        if self.seen.insert(id) {
            match &self.core {
                Some(core) if core.headers.contains(id) => self.seen.add(&core.seen),
                _ => self.left.push(id),
            }
        }
    }

    /// Follows the headers that are already seen. Gives each `#include` found on the way to
    /// `add`: the header that contains it, what it can be, and all the headers that it is. `None`
    /// when one of these headers is there for sure.
    fn follow(&mut self, mut add: impl FnMut(HeaderId, Option<Possible>, &[HeaderId])) {
        let links = self.links;
        while let Some(id) = self.left.pop() {
            if let Some(set) = self.folder.set {
                self.follow_known(id, set, &mut add);
                continue;
            }
            let from = links.folder_of[id as usize];
            for &included in links.included.get(id) {
                match included {
                    Possible::Nothing => {}
                    Possible::Header(header) => {
                        self.see(header);
                        add(id, Some(included), &[header]);
                    }
                    Possible::Target(target) => {
                        if let Some(found) = self.followed.get(&(target, from)) {
                            add(id, Some(included), found);
                            continue;
                        }
                        let candidates = links.candidates.get(target);
                        let kind = links.target_kinds[target as usize];
                        let found = links.closest(candidates, kind, self.folder, Some(from));
                        found.iter().for_each(|&header| self.see(header));
                        add(id, Some(included), &found);
                        self.followed.insert((target, from), found);
                    }
                }
            }
        }
    }

    /// The same for one header, when the folders of the compiler are known.
    fn follow_known(
        &mut self,
        id: HeaderId,
        set: SetId,
        add: &mut impl FnMut(HeaderId, Option<Possible>, &[HeaderId]),
    ) {
        let links = self.links;
        let from = if links.is_open(set) {
            links.folder_of[id as usize]
        } else {
            ROOT
        };
        let written = links.written.get(id).iter().zip(links.included.get(id));
        for (&written, &included) in written {
            let Some(target) = written.target else {
                if let Possible::Header(header) = included {
                    self.see(header);
                    add(id, None, &[header]);
                }
                continue;
            };
            let key = (target, written.is_local, from);
            let known = self.found.get(&key).cloned();
            // A header that includes one with its own name wants the next one.
            let candidates = links.candidates.get(target);
            let is_usual = !candidates.contains(&id);
            let chosen = links.chosen.get(&(id, target)).copied();
            let is_shared = is_usual && chosen.is_none();
            let found = known.filter(|_| is_shared).unwrap_or_else(|| {
                let kind = links.target_kinds[target as usize];
                let include = Wanted {
                    target: is_usual.then_some(target),
                    candidates,
                    kind,
                    is_local: written.is_local,
                };
                let mut found = links.found_in(set, &include, Some(id), self.folder);
                found.choose(chosen, |header| links.rejected.contains(&(target, header)));
                let found = Rc::new(found);
                if is_shared {
                    self.found.insert(key, found.clone());
                }
                found
            });
            found.headers.iter().for_each(|&header| self.see(header));
            let doubt = found.can_be_missing.then_some(Possible::Nothing);
            add(id, doubt, &found.headers);
        }
    }
}

impl Always<'_> {
    /// Whether this header is always included, directly or not.
    pub fn includes(&self, header: HeaderId) -> bool {
        let core = self.core.as_ref();
        let core = core.filter(|core| core.seen.contains(header));
        let leading = core.map(|core| (core, self.headers.leading_to(header, core.folder)));
        let is_from_core = |id: HeaderId| {
            let leading = leading.as_ref();
            leading.is_some_and(|(core, leading)| core.seen.contains(id) && leading.contains(id))
        };
        let leads = |&id: &HeaderId| id == header || is_from_core(id);
        if self.own.iter().any(|possible| possible.iter().all(leads)) {
            return true;
        }
        let mut found = Seen::with_room_for(self.headers.files.len());
        found.insert(header);
        let mut left = vec![header];
        let around = self.around.get_or_init(|| self.find_around());
        let headers = around.choices_of.keys().copied();
        left.extend(headers.filter(|&id| is_from_core(id) && found.insert(id)));
        around.lead_to(left, &mut found);
        self.own.iter().any(|possible| {
            let mut possible = possible.iter();
            possible.all(|&id| found.contains(id) || is_from_core(id))
        })
    }

    fn find_around(&self) -> Graph {
        let links = self.headers.links();
        let mut search = links.search(self.folder);
        search.core.clone_from(&self.core);
        for &id in &self.all {
            search.see(id);
        }
        let mut around = Graph::default();
        search.follow(|from, included, found| {
            if !found.is_empty() && !links.can_be_missing(included) {
                around.add(from, found);
            }
        });
        around
    }
}

impl Graph {
    /// Adds an `#include` of a header, which can be all these ones.
    fn add(&mut self, from: HeaderId, possible: &[HeaderId]) {
        let known = match possible {
            [header] => self.single.get(header),
            _ => self.numbers.get(possible),
        };
        let choice = match known {
            Some(&choice) => choice,
            None => {
                let choice = self.counts.len() as u32;
                for &header in possible {
                    self.choices_of.entry(header).or_default().push(choice);
                }
                self.counts.push(possible.len() as u32);
                self.from.push(Vec::new());
                match possible {
                    [header] => self.single.insert(*header, choice),
                    _ => self.numbers.insert(possible.into(), choice),
                };
                choice
            }
        };
        self.from[choice as usize].push(from);
    }

    /// Adds the headers that always include one of those `found`. `left` is the same ones.
    fn lead_to(&self, mut left: Vec<HeaderId>, found: &mut Seen) {
        // For each choice, how many of its headers are not found yet.
        let mut others = self.counts.clone();
        while let Some(id) = left.pop() {
            for &choice in self.choices_of.get(&id).into_iter().flatten() {
                let others = &mut others[choice as usize];
                *others -= 1;
                if *others == 0 {
                    let from = self.from[choice as usize].iter();
                    left.extend(from.filter(|&&from| found.insert(from)));
                }
            }
        }
    }
}

/// The names in a path. The last one is the file.
fn names(path: &str) -> impl DoubleEndedIterator<Item = &str> {
    path.split('/').filter(|name| !matches!(*name, "" | "."))
}

/// The folders in an included path, from the last one. The part before `..` is ignored.
fn folders_in(path: &str) -> impl Iterator<Item = &str> {
    let folders = names(path).rev().skip(1);
    folders.take_while(|folder| *folder != "..")
}

impl IncludedFiles {
    /// Looks for the `#include` lines of a file.
    pub fn add(&mut self, path: &str, code: &[u8]) {
        self.add_found(&Includes::find(path, code));
    }

    /// The same, when they are already found.
    pub fn add_found(&mut self, includes: &Includes) {
        let path = &*includes.path;
        let mut template = is_template(path).then(|| Template {
            path: path.into(),
            names: Vec::new(),
        });
        for IncludedPath {
            path: included,
            is_local,
            ..
        } in &includes.list
        {
            if included.ends_with(".h") {
                let name = included.rsplit('/').next().unwrap_or_default();
                if let Some(template) = &mut template {
                    template.names.push(name.into());
                } else if !self.names.contains(name) {
                    self.names.insert(name.into());
                }
                continue;
            }
            let exact = is_local.then(|| from_folder_of(path, included).join("/").into());
            let mut end: Vec<_> = folders_in(included).collect();
            end.reverse();
            end.extend(names(included).next_back());
            self.others.insert(OtherFile {
                exact,
                end: end.join("/").into(),
            });
        }
        self.templates.extend(template);
    }

    /// Adds those that another one contains.
    pub fn join(&mut self, other: Self) {
        self.others.extend(other.others);
        self.names.extend(other.names);
        self.templates.extend(other.templates);
    }

    /// Among all the files of a project, those that can be included. `config.h.in` is there when
    /// something includes a `config.h`, and the project doesn't have it at the same place.
    pub fn headers(&self, paths: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut headers = Vec::new();
        let mut others = HashMap::default();
        for path in paths {
            if path.ends_with(".h") {
                headers.push(path);
            } else {
                others.insert(path, false);
            }
        }
        for file in &self.others {
            if let Some(exact) = &file.exact
                && let Some(is_header) = others.get_mut(&**exact)
            {
                *is_header = true;
                continue;
            }
            for (path, is_header) in &mut others {
                let before = path.strip_suffix(&*file.end);
                *is_header |=
                    before.is_some_and(|before| before.is_empty() || before.ends_with('/'));
            }
        }
        let others = others.into_iter();
        headers.extend(others.filter_map(|(path, is_header)| is_header.then_some(path)));
        headers.extend(self.templates_among(&headers));
        headers.sort();
        headers.dedup();
        headers
    }

    /// The templates that nothing includes, or whose header is there. `headers` are the ones that
    /// [`IncludedFiles::headers`] gives. An `#include` that is added later can need them.
    pub fn unused_templates(&self, headers: &[String]) -> Vec<String> {
        let templates = self
            .templates
            .iter()
            .map(|template| template.path.to_string());
        let is_unused = |path: &String| headers.binary_search(path).is_err();
        templates.filter(is_unused).collect()
    }

    /// The templates to read: those that a file includes, or another one of these templates.
    fn templates_among(&self, headers: &[String]) -> Vec<String> {
        if self.templates.is_empty() {
            return Vec::new();
        }
        let headers: HashSet<&str> = headers.iter().map(String::as_str).collect();
        let templates = self.templates.iter();
        let mut left: Vec<_> = templates
            .filter(|template| !headers.contains(header_name(&template.path)))
            .collect();
        let mut names: HashSet<&str> = self.names.iter().map(|name| &**name).collect();
        let mut found = Vec::new();
        loop {
            let is_included = |template: &&Template| {
                let name = header_name(&template.path).rsplit('/').next();
                name.is_some_and(|name| names.contains(name))
            };
            let (included, others): (Vec<_>, Vec<_>) = left.into_iter().partition(is_included);
            if included.is_empty() {
                return found;
            }
            for template in included {
                names.extend(template.names.iter().map(|name| &**name));
                found.push(template.path.to_string());
            }
            left = others;
        }
    }
}

/// `a/b.h` in `#include <a/b.h>`, and whether it is between quotes.
fn included_path(line: &[u8]) -> Option<(&[u8], bool)> {
    let line = line.trim_ascii_start().strip_prefix(b"#")?;
    let line = line.trim_ascii_start().strip_prefix(b"include")?;
    let (open, path) = line.trim_ascii_start().split_first()?;
    let close = match open {
        b'"' => b'"',
        b'<' => b'>',
        _ => return None,
    };
    let end = path.iter().position(|&byte| byte == close)?;
    Some((&path[..end], close == b'"'))
}

fn is_word(byte: &u8) -> bool {
    byte.is_ascii_alphanumeric() || *byte == b'_'
}

/// `NAME` in `#include NAME`.
fn computed_name(line: &[u8]) -> Option<Box<str>> {
    let line = line.trim_ascii_start().strip_prefix(b"#")?;
    let line = line.trim_ascii_start().strip_prefix(b"include")?;
    let line = line.strip_prefix(b" ").or(line.strip_prefix(b"\t"))?;
    let line = line.trim_ascii();
    let length = line.iter().take_while(|byte| is_word(byte)).count();
    let rest = line[length..].trim_ascii_start();
    let is_alone = rest.is_empty() || rest.starts_with(b"/*") || rest.starts_with(b"//");
    let is_name = length > 0 && !line[0].is_ascii_digit() && is_alone;
    is_name.then(|| String::from_utf8_lossy(&line[..length]).into())
}

/// Each line of a file that a directive starts, with its offset.
fn directive_lines(code: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut start = 0;
    let lines = code.split_inclusive(|&byte| byte == b'\n');
    lines.filter_map(move |line| {
        let own = start;
        start += line.len();
        line.trim_ascii_start()
            .starts_with(b"#")
            .then_some((own, line))
    })
}

fn computed_lines(code: &[u8]) -> Vec<(usize, Box<str>)> {
    let lines = directive_lines(code);
    let found = lines.filter_map(|(start, line)| Some((start, computed_name(line)?)));
    found.collect()
}

/// The lines such as `#define NAME "a.h"`, in order.
fn named_paths(code: &[u8]) -> Vec<NamedPath> {
    let found = directive_lines(code).filter_map(|(_, line)| {
        // Nearly no `#define` is one.
        if !line.contains(&b'.') {
            return None;
        }
        let line = line.trim_ascii_start().strip_prefix(b"#")?;
        let line = line.trim_ascii_start().strip_prefix(b"define")?;
        let line = line.trim_ascii();
        let length = line.iter().take_while(|byte| is_word(byte)).count();
        let (name, text) = line.split_at(length);
        let close = match text.trim_ascii_start().first()? {
            b'"' => b'"',
            b'<' => b'>',
            _ => return None,
        };
        // Without the comment after it.
        let text = text.trim_ascii_start();
        let end = text[1..].iter().position(|byte| *byte == close)? + 2;
        let rest = text[end..].trim_ascii_start();
        if !(rest.is_empty() || rest.starts_with(b"/*") || rest.starts_with(b"//")) {
            return None;
        }
        let text = |part| String::from_utf8_lossy(part);
        NamedPath::read(
            &text(name),
            &text(&line[length..][..line[length..].len() - rest.len()]),
        )
    });
    let mut found: Vec<_> = found.collect();
    found.sort();
    found.dedup();
    found
}

/// The names in a path that starts from the folder of a file.
fn from_folder_of<'p>(file: &'p str, path: &'p str) -> Vec<&'p str> {
    let mut own = names(file);
    own.next_back();
    let mut found: Vec<&str> = Vec::new();
    for name in own.chain(names(path)) {
        if name == ".." && found.last().is_some_and(|last| *last != "..") {
            found.pop();
        } else {
            found.push(name);
        }
    }
    found
}

impl IncludedPath {
    /// Whether it usually comes with the system: `<stdio.h>`, or `"stdio.h"` when there is no such
    /// file next to the one that includes it.
    pub fn is_from_system(&self) -> bool {
        is_system_header(&self.path)
    }
}

impl TargetKind {
    fn can_be_missing(self) -> bool {
        self.is_from_system || self.is_doubtful
    }
}

impl Includes {
    pub fn read(path: &str, source: &Source, directives: &Directives) -> Self {
        let is_include =
            |directive: &&Directive| matches!(directive.kind, DirectiveKind::Include(_));
        let last = directives.list.iter().rfind(is_include);
        let kept = last.map_or(Vec::new(), |last| {
            let code = source.bytes();
            let end = code[last.end..].iter().position(|&byte| byte == b'\n');
            kept(&code[..end.map_or(code.len(), |end| last.end + end)])
        });
        let mut computed = Vec::new();
        let includes = directives.list.iter().filter_map(|directive| {
            let (token, is_local) = match &directive.kind {
                DirectiveKind::Include(directive::Include::Computed(_)) => {
                    let line = source.bytes().get(directive.start..directive.end)?;
                    computed.extend(computed_name(line).map(|name| (directive.start, name)));
                    return None;
                }
                DirectiveKind::Include(directive::Include::System(token)) => (token, false),
                DirectiveKind::Include(directive::Include::Local(token)) => (token, true),
                _ => return None,
            };
            let text = source.text(token);
            let text = String::from_utf8_lossy(&text);
            let text = text.trim_matches(['<', '>', '"']);
            Some(IncludedPath {
                start: directive.start,
                path: text.into(),
                is_local,
                is_kept: kept.iter().any(|part| part.contains(&directive.start)),
                is_given: false,
            })
        });
        Self {
            list: includes.collect(),
            path: path.into(),
            computed,
            named: named_paths(source.bytes()),
        }
    }

    /// Only looks for the `#include` lines, in a file that isn't really read: C++, assembly...
    pub fn find(path: &str, code: &[u8]) -> Self {
        let mut start = 0;
        let mut list = Vec::new();
        for line in code.split_inclusive(|&byte| byte == b'\n') {
            if let Some((path, is_local)) = included_path(line) {
                list.push(IncludedPath {
                    start,
                    path: String::from_utf8_lossy(path).into(),
                    is_local,
                    is_kept: false,
                    is_given: false,
                });
            }
            start += line.len();
        }
        Self {
            path: path.into(),
            list,
            computed: computed_lines(code),
            named: named_paths(code),
        }
    }

    /// Adds the `#include`s that the lines of the file don't say alone.
    pub fn complete(&mut self, given: &GivenIncludes) {
        for (start, name) in &self.computed {
            let Some(found) = given.path_of(name, &self.named) else {
                continue;
            };
            let at = self.list.partition_point(|one| one.start < *start);
            if self.list.get(at).is_some_and(|one| one.start == *start) {
                continue;
            }
            let one = IncludedPath {
                start: *start,
                path: found.path.clone(),
                is_local: found.is_local,
                is_kept: true,
                is_given: false,
            };
            self.list.insert(at, one);
        }
        if self.list.first().is_some_and(|one| one.is_given) {
            return;
        }
        let files = &given.files;
        let own = files.binary_search_by(|(path, _)| path.cmp(&self.path));
        let own = own.map_or(&[][..], |at| &files[at].1);
        let own = own.iter().map(|path| IncludedPath {
            start: 0,
            path: path.clone(),
            is_local: true,
            is_kept: true,
            is_given: true,
        });
        self.list.splice(0..0, own);
    }

    /// Whether another version of the file changes what some macros mean in an `#include`.
    pub fn has_same_names(&self, other: &Self) -> bool {
        self.named == other.named
    }
}

impl Headers {
    pub fn len(&self) -> HeaderId {
        self.files.len() as HeaderId
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// What a header includes.
    pub(crate) fn includes_of(&self, id: HeaderId) -> &Includes {
        &self.files[id as usize]
    }

    pub fn path(&self, id: HeaderId) -> &str {
        &self.files[id as usize].path
    }

    pub(crate) fn push(&mut self, file: Includes) {
        self.files.push(file);
        self.forget();
    }

    /// Completes what the headers include. Before anything else is asked.
    pub(crate) fn set_given(&mut self, given: GivenIncludes) {
        self.files.iter_mut().for_each(|file| file.complete(&given));
        self.given = given;
        self.forget();
    }

    /// What the files that are read later have to be completed with.
    pub fn given(&self) -> &GivenIncludes {
        &self.given
    }

    pub(crate) fn join(&mut self, other: Self) {
        self.files.extend(other.files);
        self.forget();
    }

    /// Replaces what a header includes. `users` are the files that include it.
    pub(crate) fn replace<'u>(
        &mut self,
        id: HeaderId,
        mut includes: Includes,
        users: impl IntoIterator<Item = &'u str>,
    ) -> Replaced {
        let known = id as usize;
        if has_same_includes(&self.files[known], &includes) {
            self.files[known] = includes;
            return Replaced::default();
        }
        std::mem::swap(&mut self.files[known], &mut includes);
        let old = self.links.get().map(|links| (links, Changed::Header(id)));
        let new = Links::after(&self.files, &self.compiled, &self.second, old);
        std::mem::swap(&mut self.files[known], &mut includes);
        // What a file sees through a header only depends on its folder.
        let links = self.links();
        let mut folders = HashSet::from_iter([(links.around_header(id), new.around_header(id))]);
        for path in users {
            folders.insert((links.around_file(path).0, new.around_file(path).0));
        }
        let folders: Vec<_> = folders.into_iter().collect();
        let before = self.seen_in_all(folders.iter().map(|&(before, _)| before), id);
        let mut others = self.with_other_ways(&new);
        others.retain(|(other, ..)| *other != id);
        self.files[known] = includes;
        self.forget();
        self.links = new.into();
        let mut seen = Seen::with_room_for(self.files.len());
        let after = self.seen_in_all(folders.iter().map(|&(_, after)| after), id);
        for (around_before, around_after) in &folders {
            let (before, after) = (&before[around_before], &after[around_after]);
            let words = seen.0.iter_mut().zip(before.0.iter().zip(&after.0));
            words.for_each(|(changed, (before, after))| *changed |= before ^ after);
        }
        Replaced {
            seen: seen.iter().collect(),
            moved: self.moved(others),
        }
    }

    /// The headers that other files include now, and what each one leads to before that.
    fn with_other_ways(&self, new: &Links) -> Vec<(HeaderId, Vec<Candidates>, Arc<Seen>)> {
        let others = self.links().with_other_sets(new).into_iter();
        let others = others.map(|id| {
            let includes = &self.files[id as usize];
            (id, self.possible(includes), self.seen_from_header(id))
        });
        others.collect()
    }

    /// Those that lead to something else after the change.
    fn moved(&self, others: Vec<(HeaderId, Vec<Candidates>, Arc<Seen>)>) -> Vec<HeaderId> {
        let others = others.into_iter().filter(|(id, possible, seen)| {
            let includes = &self.files[*id as usize];
            self.possible(includes) != *possible || self.seen_from_header(*id).0 != seen.0
        });
        others.map(|(id, ..)| id).collect()
    }

    /// The headers that a file of a folder sees when it includes only one.
    fn seen_in(&self, folder: Around, header: HeaderId) -> Seen {
        let links = self.links();
        let mut search = links.search(folder);
        let folders = links.folders_around(folder.folder);
        search.core = links.hub.map(|hub| self.core(hub, folder, &folders));
        search.see(header);
        search.follow(|_, _, _| {});
        search.seen
    }

    /// The same for several folders. For the first questions after a change, nothing is known yet: it is long.
    fn seen_in_all(
        &self,
        folders: impl Iterator<Item = Around>,
        header: HeaderId,
    ) -> HashMap<Around, Seen> {
        let folders: HashSet<Around> = folders.collect();
        let folders: Vec<_> = folders.into_iter().collect();
        let seen = in_parallel(&folders, |&folder| self.seen_in(folder, header));
        folders.into_iter().zip(seen).collect()
    }

    fn forget(&mut self) {
        self.links = OnceLock::new();
        self.seen = Cache::default();
        self.cores = Cache::default();
        self.graphs = Cache::default();
        self.leading = Cache::default();
    }

    /// Finds how the headers are linked, that the first question would wait for.
    pub fn prepare(&self) {
        self.links();
    }

    fn links(&self) -> &Links {
        self.links
            .get_or_init(|| Links::new(&self.files, &self.compiled, &self.second))
    }

    /// Says where the compiler looks for the headers of some files, from the build files, and what
    /// these files include.
    pub(crate) fn set_search_paths(&mut self, paths: SearchPaths) {
        self.compiled = paths.0;
        self.forget();
    }

    /// Says which files only answer when nothing else does, `.c` files included, in order.
    pub(crate) fn set_second(&mut self, second: Arc<[Box<str>]>) {
        self.second = second;
        self.forget();
    }

    /// Whether a file only answers when nothing else does, such as one that a build made.
    pub fn is_second(&self, path: &str) -> bool {
        has(&self.second, path)
    }

    pub fn second(&self) -> &Arc<[Box<str>]> {
        &self.second
    }

    pub(crate) fn set_choices(&mut self, choices: PathChoices) {
        self.compiled.choices = choices;
        self.forget();
    }

    pub fn choices(&self) -> &PathChoices {
        &self.compiled.choices
    }

    /// The headers, and the files whose folders are known, with what they include.
    pub fn all_includes(&self) -> impl Iterator<Item = &Includes> {
        let compiled = self.compiled.files.values().map(|file| &file.includes);
        // A `.c` file that another one includes is in both.
        let is_header = |file: &&Includes| self.links().find(&file.path).is_none();
        self.files.iter().chain(compiled.filter(is_header))
    }

    /// The `#include`s of a file whose header is in no known folder, and only has the right path, without what
    /// [`Self::choices`] says. Nothing when no folder is known: the closest header is then the usual answer.
    pub fn found_by_path(&self, file: &Includes) -> Vec<FoundByPath> {
        let links = self.links();
        let (around, _) = links.around_file(&file.path);
        let Some(set) = around.set else {
            return Vec::new();
        };
        let from = links.find(&file.path);
        let lines = file.list.iter().enumerate();
        let found = lines.filter_map(|(number, include)| {
            if include.is_given || links.exact(include, file).is_some() {
                return None;
            }
            let candidates = links.with_path(&include.path);
            let found =
                links.found_in(set, &links.wanted(include, &candidates, from), from, around);
            let (linked, others) = match found.headers[..] {
                _ if !found.is_by_path => return None,
                [only] => (Some(only), Vec::new()),
                [] => {
                    let others = candidates.iter().filter(|&&id| Some(id) != from);
                    (None, others.copied().collect())
                }
                _ => return None,
            };
            let is_useful = linked.is_some() || others.len() > 1;
            is_useful.then_some(FoundByPath {
                number,
                linked,
                others,
            })
        });
        found.collect()
    }

    /// Whether the build files say where the headers of this file are.
    pub fn is_compiled(&self, path: &str) -> bool {
        self.compiled.files.contains_key(path)
    }

    /// The folders where the compiler looks for the headers of a file, in order, from the build files. Those that are only for
    /// `#include "a.h"` come with `true`. The same folder can be there several times.
    pub fn folders_of(&self, path: &str) -> impl Iterator<Item = (&str, bool)> {
        let ways = self.compiled.files.get(path);
        let ways = ways.into_iter().flat_map(|file| file.numbers());
        let folders = ways.flat_map(|way| &*self.compiled.ways[way as usize].folders);
        folders.map(|folder| (&*folder.path, folder.is_quoted))
    }

    pub(crate) fn has_search_paths(
        &self,
        paths: &SearchPaths,
        has_changed: impl Fn(&str) -> bool,
    ) -> bool {
        let (own, other) = (&self.compiled, &paths.0);
        let mut pairs = own.files.iter().zip(&other.files);
        own.ways == other.ways
            && own.files.len() == other.files.len()
            && pairs.all(|((path, own), (other_path, other))| {
                let has_same = || has_same_includes(&own.includes, &other.includes);
                path == other_path && own.ways == other.ways && (has_changed(path) || has_same())
            })
    }

    /// Whether [`Self::replace_file`] has something to do.
    pub(crate) fn is_changed_by(&self, includes: &Includes) -> bool {
        let known = self.compiled.files.get(&includes.path);
        known.is_some_and(|known| !has_same_includes(&known.includes, includes))
    }

    /// Replaces what a compiled file includes. Some headers then have other folders, and can lead to other ones.
    pub(crate) fn replace_file(&mut self, includes: &Includes) -> Vec<HeaderId> {
        let Some(known) = self.compiled.files.get(&includes.path) else {
            return Vec::new();
        };
        if has_same_includes(&known.includes, includes) {
            return Vec::new();
        }
        let mut compiled = self.compiled.clone();
        if let Some(known) = compiled.files.get_mut(&includes.path) {
            known.includes.clone_from(includes);
        }
        let old = Some((self.links(), Changed::File(&includes.path)));
        let new = Links::after(&self.files, &compiled, &self.second, old);
        let others = self.with_other_ways(&new);
        self.compiled = compiled;
        self.forget();
        self.links = new.into();
        self.moved(others)
    }

    /// Whether the folders of a file are known, and all of them.
    pub fn has_search_path(&self, file: &Includes) -> bool {
        let links = self.links();
        let (around, _) = links.around_file(&file.path);
        around.set.is_some_and(|set| !links.is_open(set))
    }

    /// Whether the folders of a compiled file are known and don't have a header that `file`, one of
    /// those that it sees, includes: it then comes from the system.
    pub fn is_outside(&self, compiled: &Includes, file: &Includes, include: &IncludedPath) -> bool {
        let links = self.links();
        let (around, _) = links.around_file(&compiled.path);
        around.set.is_some_and(|set| !links.is_open(set))
            && links.candidates(include, file, around).headers.is_empty()
    }

    /// When a file is compiled, or can be read when it is a header. `None` when the build files don't say it for all
    /// the ways. For a header, each way needs its folder.
    ///
    /// `written` is how the `#include`s of a header are written, such as `asm/page.h`: they say in which folders it is
    /// looked for. A header can also be read without them: see [`Self::is_next_to`].
    pub fn read_when<'i>(
        &self,
        file: &Includes,
        written: impl IntoIterator<Item = &'i str>,
    ) -> Option<Vec<ReadWhen>> {
        if let Some(compiled) = self.compiled.files.get(&file.path) {
            let is_known = |way: WayId| !self.compiled.ways[way as usize].is_unknown;
            let are_known = compiled.ways.iter().all(|&(way, _)| is_known(way));
            let mut files: Vec<_> = compiled.ways.iter().map(|&(_, when)| when).collect();
            files.sort();
            files.dedup();
            let folder = BuildWhen::Always;
            return are_known.then(|| vec![ReadWhen { folder, files }]);
        }
        let links = self.links();
        let header = links.find(&file.path)?;
        let mut around = Vec::new();
        for path in written {
            if names(path).any(|name| name == "..") {
                return None;
            }
            let folder = links.folder_of[header as usize];
            let parent = |folder, _| links.folders[folder as usize].parent;
            let folder = folders_in(path).fold(folder, parent);
            if !around.contains(&folder) {
                around.push(folder);
            }
        }
        let set = links.readers_of[header as usize]?;
        let mut found: HashMap<BuildWhen, Vec<BuildWhen>> = HashMap::default();
        for &way in &links.sets[set as usize] {
            let way = &links.ways[way as usize];
            if way.is_unknown {
                return None;
            }
            for when in around.iter().flat_map(|folder| way.whens_of(*folder)) {
                found.entry(when).or_default().extend(&way.whens);
            }
        }
        let found = found.into_iter().map(|(folder, mut files)| {
            files.sort();
            files.dedup();
            ReadWhen { folder, files }
        });
        let mut found: Vec<_> = found.collect();
        found.sort_by_key(|one| (std::cmp::Reverse(one.files.len()), one.folder));
        Some(found)
    }

    /// Whether an `#include` is a header next to the file, whatever the folders are.
    pub fn is_next_to(&self, file: &Includes, include: &IncludedPath) -> bool {
        self.links().exact(include, file).is_some()
    }

    /// What an `#include` of `from` is in each way to compile `file`, which leads to it. The ways that say the same
    /// are only there once. `has_whens` is to know when the file is compiled in each way. For a header, it is when
    /// each file that sees it is.
    ///
    /// `None` when the folders don't decide, or when some of them are not known.
    pub fn in_folders(
        &self,
        file: &Includes,
        from: &Includes,
        include: &IncludedPath,
        has_whens: bool,
    ) -> Option<Vec<InWay>> {
        let links = self.links();
        let (around, _) = links.around_file(&file.path);
        let set = around.set?;
        if links.exact(include, from).is_some() {
            return None;
        }
        // A `.c` file that another one includes is also compiled with this one.
        let is_alone = links.find(&file.path).is_none();
        let compiled = self.compiled.files.get(&file.path).filter(|_| is_alone);
        let candidates = links.with_path(&include.path);
        let own = links.find(&from.path);
        let include = links.wanted(include, &candidates, own);
        let mut found: HashSet<(BuildWhen, u32)> = HashSet::default();
        let results = links.in_set(set, &include, own);
        for (&number, &result) in links.sets[set as usize].iter().zip(&results.result_of) {
            let one = &results.results[result as usize];
            if one.is_unknown || one.is_open && one.inside.is_empty() {
                return None;
            }
            match compiled {
                _ if !has_whens => _ = found.insert((BuildWhen::Always, result)),
                Some(file) => {
                    let whens = file.ways.iter().filter(|(way, _)| *way == number);
                    found.extend(whens.map(|&(_, when)| (when, result)));
                }
                None => {
                    let way = &links.ways[number as usize];
                    found.extend(way.whens.iter().map(|&when| (when, result)));
                }
            }
        }
        let all = found.into_iter().map(|(when, result)| InWay {
            when,
            headers: results.results[result as usize].inside.clone(),
        });
        let mut all: Vec<InWay> = all.collect();
        all.sort();
        all.dedup();
        Some(all)
    }

    /// The headers that a file includes, and those that they include.
    pub fn seen_from(&self, file: &Includes) -> Seen {
        let links = self.links();
        let (around, folders) = links.around_file(&file.path);
        let mut search = links.search(around);
        search.core = links.hub.map(|hub| self.core(hub, around, &folders));
        for include in &file.list {
            for id in links.possible(include, file, search.folder) {
                search.see(id);
            }
        }
        search.follow(|_, _, _| {});
        search.seen
    }

    /// Among the headers that a file includes, those that are always there.
    pub fn always(&self, file: &Includes) -> Always<'_> {
        let links = self.links();
        let (folder, folders) = links.around_file(&file.path);
        let mut own = Vec::new();
        let mut all = Vec::new();
        for include in &file.list {
            let possible = links.candidates(include, file, folder);
            all.extend(&possible.headers);
            let is_from_system = include.is_from_system() && !possible.is_exact;
            if !possible.can_be_missing && !is_from_system {
                own.push(possible.headers);
            }
        }
        Always {
            headers: self,
            own,
            all,
            folder,
            around: OnceCell::new(),
            core: links.hub.map(|hub| self.core(hub, folder, &folders)),
        }
    }

    fn leading_to(&self, header: HeaderId, folder: Around) -> Arc<Seen> {
        self.leading.get((folder, header), || {
            let links = self.links();
            let graph = self.graphs.get(folder, || links.graph(folder));
            let mut found = Seen::with_room_for(links.folder_of.len());
            found.insert(header);
            graph.lead_to(vec![header], &mut found);
            found
        })
    }

    /// The headers that a file would still include if `without` was empty.
    pub fn seen_without(&self, file: &Includes, without: HeaderId) -> Seen {
        let links = self.links();
        let (around, folders) = links.around_file(&file.path);
        let mut search = links.search(around);
        let core = links.hub.map(|hub| self.core(hub, around, &folders));
        // What is in the core can also come from this header.
        search.core = core.filter(|core| !core.seen.contains(without));
        search.seen.insert(without);
        for include in &file.list {
            for id in links.possible(include, file, search.folder) {
                search.see(id);
            }
        }
        search.follow(|_, _, _| {});
        search.seen.remove(without);
        search.seen
    }

    /// The headers that each `#include` of a file can be, in the same order.
    pub fn possible(&self, file: &Includes) -> Vec<Candidates> {
        let links = self.links();
        let (folder, _) = links.around_file(&file.path);
        let includes = file.list.iter();
        let possible = includes.map(|include| links.candidates(include, file, folder));
        possible.collect()
    }

    /// The same for a header.
    pub fn seen_from_header(&self, id: HeaderId) -> Arc<Seen> {
        self.seen
            .get(id, || self.seen_from(&self.files[id as usize]))
    }

    /// All the headers whose path ends like the one of an `#include`, even when they are probably
    /// not the right ones: a `stdint.h` of the project is usually made for only a few files.
    pub fn with_same_name(&self, include: &IncludedPath) -> Vec<HeaderId> {
        self.links().ending_with(&include.path)
    }

    /// The core for a file in the last of these folders. It is the same as in one of the first
    /// folders, when the next ones don't contain any header that has to be chosen.
    fn core(&self, hub: HeaderId, around: Around, folders: &[FolderId]) -> Arc<Core> {
        if around.set.is_some() {
            return self.cores.get(around, || self.links().core(hub, around));
        }
        let mut folder = ROOT;
        loop {
            let around = Around { folder, ..around };
            let core = self.cores.get(around, || self.links().core(hub, around));
            let mut inner = folders.iter().rev();
            match inner.find(|inner| core.folders.binary_search(inner).is_ok()) {
                Some(&inner) if inner > folder => folder = inner,
                _ => return core,
            }
        }
    }

    /// The number of a header, from its path.
    pub fn find(&self, path: &str) -> Option<HeaderId> {
        // `config.h` is not `config.h.in`, even when the `#include`s find this one.
        let found = self.links().find(path);
        found.filter(|&id| is_template(self.path(id)) == is_template(path))
    }

    /// Whether one of these includes of a header can be another header.
    pub(crate) fn includes(&self, header: HeaderId, numbers: &[u32], other: HeaderId) -> bool {
        let links = self.links();
        let included = links.included.get(header);
        numbers
            .iter()
            .any(|&number| match included[number as usize] {
                Possible::Nothing => false,
                Possible::Header(header) => header == other,
                Possible::Target(target) => links.candidates.get(target).contains(&other),
            })
    }
}

impl Links {
    fn new(files: &[Includes], compiled: &Compiled, second: &Arc<[Box<str>]>) -> Self {
        Self::after(files, compiled, second, None)
    }

    /// The same when only one file has changed since another version: most of the ways to compile still see the same
    /// headers.
    fn after(
        files: &[Includes],
        compiled: &Compiled,
        second: &Arc<[Box<str>]>,
        old: Option<(&Self, Changed)>,
    ) -> Self {
        let is_second = files.iter().map(|file| has(second, &file.path));
        let mut links = Self {
            is_second: is_second.collect(),
            second: second.clone(),
            ..Self::default()
        };
        let has_folders = !compiled.files.is_empty();
        links.folders.push(Folder {
            name: NameId::MAX,
            parent: ROOT,
            depth: 0,
        });
        for (id, file) in files.iter().enumerate() {
            let mut names = names(header_name(&file.path));
            let name = names.next_back().unwrap_or_default();
            let name = links.name(name);
            let mut folder = ROOT;
            for inside in names {
                let name = links.name(inside);
                folder = links.folder(folder, name);
            }
            links.folder_of.push(folder);
            links.by_name[name as usize].push(id as HeaderId);
        }
        links.copies = links.copies();
        links.tests = links.tests();
        for (id, file) in (0..).zip(files) {
            if has_folders {
                let written = file.list.iter().map(|include| {
                    let is_near = links.exact(include, file).is_some();
                    Written {
                        target: (!is_near).then(|| links.target_number(include)),
                        is_local: include.is_local,
                    }
                });
                let written: Vec<_> = written.collect();
                links.written.push(written);
            }
            let included = file.list.iter().map(|include| {
                let exact = links.exact(include, file).map(Possible::Header);
                exact.unwrap_or_else(|| {
                    let target = links.target(include);
                    match links.without(id, target) {
                        Possible::Header(header) => links.with_doubt(id, header, include),
                        target => target,
                    }
                })
            });
            let included: Vec<_> = included.collect();
            links.included.push(included);
        }
        links.choices.clone_from(&compiled.choices);
        for (path, header) in &compiled.choices.rejected {
            let target = links.targets.get(path).copied();
            let found = target.zip(links.find(header));
            links.rejected.extend(found);
        }
        for ((file, path), header) in &compiled.choices.chosen {
            let found = links.find(file).zip(links.targets.get(path).copied());
            let found = found.zip(links.find(header));
            links.chosen.extend(found);
        }
        links.add_ways(compiled, old);
        links.hub = links.hub();
        links
    }

    /// Finds the ways to compile that each header sees: those of the files that include it.
    fn add_ways(&mut self, compiled: &Compiled, old: Option<(&Self, Changed)>) {
        self.set_of = vec![None; self.folder_of.len()];
        self.ways = compiled.ways.iter().map(|way| self.way(way)).collect();
        let mut files_of = vec![Vec::new(); self.ways.len()];
        for file in compiled.files.values() {
            for way in file.numbers() {
                files_of[way as usize].push(&file.includes);
            }
            for &(way, when) in &file.ways {
                self.ways[way as usize].whens.push(when);
            }
        }
        for way in &mut self.ways {
            way.whens.sort();
            way.whens.dedup();
        }
        let mut ways_of: Vec<Vec<WayId>> = vec![Vec::new(); self.folder_of.len()];
        let mut guessed = Seen::with_room_for(self.folder_of.len());
        // Those that can really be read there.
        let mut possible = Seen::with_room_for(self.folder_of.len());
        let seen_in_ways = self.seen_in_ways(compiled, &files_of, old);
        for (number, seen) in seen_in_ways.into_iter().enumerate() {
            let way = number as WayId;
            let is_unknown = self.ways[number].is_unknown;
            let (known, others) = &seen;
            for id in known.iter() {
                ways_of[id as usize].push(way);
            }
            let is_possible = is_unknown || compiled.ways[number].has_unknown_folder;
            let others = others.iter().flat_map(Seen::iter);
            for id in others.filter(|&id| !known.contains(id)) {
                guessed.insert(id);
                if is_possible {
                    possible.insert(id);
                }
            }
            self.seen_in_ways.push(seen);
        }
        // For the others, nothing says that it is this header: what it includes is not known.
        let mut readers_of = Vec::new();
        if guessed.len() > 0 {
            let unknown = self.ways.iter().position(|way| way.is_unknown);
            let unknown = unknown.unwrap_or_else(|| {
                self.ways.push(Way {
                    folders: Vec::new(),
                    places: Vec::new(),
                    starts: HashMap::default(),
                    whens: Vec::new(),
                    is_open: false,
                    is_unknown: true,
                    is_complete: false,
                });
                self.ways.len() - 1
            });
            readers_of = ways_of.clone();
            for id in possible.iter() {
                readers_of[id as usize].push(unknown as WayId);
            }
            for id in guessed.iter() {
                let ways = &mut ways_of[id as usize];
                if let Err(at) = ways.binary_search(&(unknown as WayId)) {
                    ways.insert(at, unknown as WayId);
                }
            }
        }
        let mut numbers: HashMap<Vec<WayId>, SetId> = HashMap::default();
        let are_unknown = |ways: &[WayId], links: &Self| {
            let mut ways = ways.iter();
            ways.all(|&way| links.ways[way as usize].is_unknown)
        };
        let mut number = |sets: &mut Vec<Vec<WayId>>, ways: &Vec<WayId>| {
            *numbers.entry(ways.clone()).or_insert_with(|| {
                sets.push(ways.clone());
                sets.len() as SetId - 1
            })
        };
        for (id, ways) in ways_of.iter().enumerate() {
            if !are_unknown(ways, self) {
                self.set_of[id] = Some(number(&mut self.sets, ways));
            }
        }
        self.readers_of = self.set_of.clone();
        for (id, ways) in readers_of.iter().enumerate() {
            let is_known = !are_unknown(ways, self);
            self.readers_of[id] = is_known.then(|| number(&mut self.sets, ways));
        }
        for (path, file) in &compiled.files {
            let mut ways = file.numbers();
            // A `.c` file that another one also includes.
            if let Some(id) = self.find(path) {
                ways.extend(&ways_of[id as usize]);
                ways.sort();
                ways.dedup();
            }
            if !are_unknown(&ways, self) {
                let set = number(&mut self.sets, &ways);
                self.set_of_file.insert(path.clone(), set);
            }
        }
    }

    /// The headers that the files of each way see: in its folders, and with what can be somewhere else.
    fn seen_in_ways(
        &mut self,
        compiled: &Compiled,
        files_of: &[Vec<&Includes>],
        old: Option<(&Self, Changed)>,
    ) -> Vec<(Seen, Option<Seen>)> {
        let changed_file = old.and_then(|(_, changed)| match changed {
            Changed::File(path) => compiled.files.get(path),
            Changed::Header(_) => None,
        });
        let changed: Vec<WayId> = changed_file.map_or(Vec::new(), |file| file.numbers());
        let still_right = |way: WayId| {
            let (old, what) = old?;
            let seen = old.seen_in_ways.get(way as usize)?;
            let is_changed = match what {
                Changed::File(_) => changed.contains(&way),
                Changed::Header(id) => {
                    let (known, others) = seen;
                    known.contains(id) || others.as_ref().is_some_and(|seen| seen.contains(id))
                }
            };
            (!is_changed).then(|| seen.clone())
        };
        let numbers = 0..files_of.len() as WayId;
        let mut found: Vec<_> = numbers.clone().map(still_right).collect();
        let missing = numbers.clone().filter(|&way| found[way as usize].is_none());
        let missing: Vec<WayId> = missing.collect();
        // Each way alone, for a time.
        self.sets = numbers.map(|way| vec![way]).collect();
        // First only the headers that are in the folders of the way.
        let flags: Vec<_> = self
            .ways
            .iter()
            .map(|way| (way.is_open, way.is_unknown))
            .collect();
        for way in &mut self.ways {
            (way.is_open, way.is_unknown) = (false, false);
        }
        let seen_with = |links: &Self, ways: &[WayId]| {
            in_parallel(ways, |&way| links.seen_with(way, &files_of[way as usize]))
        };
        let known = seen_with(self, &missing);
        for (way, &(is_open, is_unknown)) in self.ways.iter_mut().zip(&flags) {
            (way.is_open, way.is_unknown) = (is_open, is_unknown);
        }
        for (&way, known) in missing.iter().zip(known) {
            found[way as usize] = Some((known, None));
        }
        let is_guess = |way: &WayId| {
            let (is_open, is_unknown) = flags[*way as usize];
            is_open || is_unknown
        };
        let guessed: Vec<WayId> = missing.into_iter().filter(is_guess).collect();
        for (&way, others) in guessed.iter().zip(seen_with(self, &guessed)) {
            if let Some((_, seen)) = &mut found[way as usize] {
                *seen = Some(others);
            }
        }
        self.sets.clear();
        found.into_iter().flatten().collect()
    }

    /// The headers that these files see when they are compiled in this way. For now, the set of each way is the way alone.
    fn seen_with(&self, way: WayId, files: &[&Includes]) -> Seen {
        let around = Around {
            folder: ROOT,
            set: Some(way),
            is_second: false,
        };
        let mut search = self.search(around);
        for file in files {
            for include in &file.list {
                let possible = self.possible(include, file, around);
                possible.into_iter().for_each(|id| search.see(id));
            }
        }
        search.follow(|_, _, _| {});
        search.seen
    }

    fn known_folder(&self, path: &str) -> Option<FolderId> {
        let inside = |folder, name| self.inside.get(&(folder, *self.names.get(name)?)).copied();
        names(path).try_fold(ROOT, inside)
    }

    fn way(&self, path: &SearchPath) -> Way {
        let folders = path.folders.iter().filter_map(|one| {
            Some(WayFolder {
                // Without any header, it gives nothing.
                folder: self.known_folder(&one.path)?,
                when: one.when,
                is_quoted: one.is_quoted,
            })
        });
        let folders: Vec<_> = folders.collect();
        let places = folders.iter().zip(0..).map(|(one, at)| (one.folder, at));
        let mut places: Vec<_> = places.collect();
        places.sort_unstable();
        let mut starts = HashMap::default();
        for (&(folder, _), start) in places.iter().zip(0..) {
            starts.entry(folder).or_insert(start);
        }
        Way {
            folders,
            places,
            starts,
            whens: Vec::new(),
            is_open: path.is_open,
            is_unknown: path.is_unknown,
            is_complete: path.is_complete,
        }
    }

    fn is_open(&self, set: SetId) -> bool {
        let mut ways = self.sets[set as usize].iter();
        ways.any(|&way| {
            let way = &self.ways[way as usize];
            way.is_open || way.is_unknown
        })
    }

    /// The headers that are read in other ways than in another version.
    fn with_other_sets(&self, other: &Self) -> Vec<HeaderId> {
        let ways = |links: &Self, set: Option<SetId>| {
            // They have the same numbers in both.
            set.map(|set| links.sets[set as usize].clone())
        };
        let sets = self.set_of.iter().zip(&other.set_of);
        let changed = (0..).zip(sets);
        let changed = changed.filter(|&(_, (&one, &two))| ways(self, one) != ways(other, two));
        changed.map(|(id, _)| id).collect()
    }

    /// What decides which headers a file includes, and the folders around it.
    fn around_file(&self, path: &str) -> (Around, Vec<FolderId>) {
        let folders = self.folder_path(path);
        let folder = folders.last().copied().unwrap_or(ROOT);
        let set = self.set_of_file.get(path).copied();
        let header = || self.find(path).and_then(|id| self.set_of[id as usize]);
        let set = set.or_else(|| header().filter(|_| !self.sets.is_empty()));
        (self.around(folder, set, has(&self.second, path)), folders)
    }

    fn around_header(&self, id: HeaderId) -> Around {
        let id = id as usize;
        self.around(self.folder_of[id], self.set_of[id], self.is_second[id])
    }

    fn around(&self, folder: FolderId, set: Option<SetId>, is_second: bool) -> Around {
        let is_known = set.is_some_and(|set| !self.is_open(set));
        Around {
            folder: if is_known { ROOT } else { folder },
            set,
            is_second,
        }
    }

    /// The headers that an `#include` is, from the folders of a set. `from` is the header that
    /// contains it.
    fn found_in(
        &self,
        set: SetId,
        include: &Wanted,
        from: Option<HeaderId>,
        around: Around,
    ) -> Found {
        let &Wanted {
            candidates,
            kind,
            is_local,
            ..
        } = include;
        let folder_of = from.map(|from| self.folder_of[from as usize]);
        let mut found = Found::default();
        // Without build files, the closest header is the good one, except for some.
        let is_usual = |id: &HeaderId| !kind.is_from_system && !self.is_far_test(*id, kind, around);
        let (mut is_always_sure, mut is_never_there) = (true, true);
        let mut is_never_inside = true;
        found.is_inside = true;
        for way in self.results_in(set, include, from).iter() {
            let inside = &way.inside;
            let mut is_there = !inside.is_empty();
            found.is_inside &= is_there;
            is_never_inside &= !is_there;
            for &(id, _) in inside {
                if !found.headers.contains(&id) {
                    found.headers.push(id);
                }
            }
            let mut is_sure = matches!(inside.last(), Some((_, BuildWhen::Always)));
            // The folder depends on an option, but nobody compiles a file without its headers. Without
            // this folder, only `<jemalloc.h>` can be the one of the system.
            is_sure |= is_there && is_local;
            // The build can make this header, or give the folder.
            if !is_there && (way.is_open || way.is_unknown) {
                let mut others = candidates.to_vec();
                others.retain(|id| Some(*id) != from);
                let closest = self.closest(&others, kind, around, folder_of);
                is_there = way.is_unknown && !closest.is_empty();
                is_sure = is_there && closest.iter().all(is_usual);
                for id in closest {
                    if !found.headers.contains(&id) {
                        found.headers.push(id);
                    }
                }
            }
            is_never_there &= !is_there;
            // When a way doesn't find a header that the others find, something is not known about this
            // way. But `<stdint.h>` can be the one of the system.
            is_always_sure &= is_sure || !is_there && !kind.is_from_system;
        }
        found.can_be_missing = !is_always_sure || is_never_there;
        // The build files don't say everything: `./configure` can give the folder. When only one header of the project has
        // this path, it is a better answer than none.
        let is_complete = |&way: &WayId| self.ways[way as usize].is_complete;
        if found.headers.is_empty()
            && !kind.is_from_system
            && !self.sets[set as usize].iter().any(is_complete)
        {
            let mut others = candidates.iter().filter(|&&id| Some(id) != from);
            if let (Some(&only), None) = (others.next(), others.next()) {
                found.headers.push(only);
            }
        }
        found.headers.sort();
        let is_unknown = |&way: &WayId| self.ways[way as usize].is_unknown;
        found.is_a_guess = is_never_inside && !kind.is_from_system;
        found.is_by_path = is_never_inside
            && !kind.is_from_system
            && !self.sets[set as usize]
                .iter()
                .any(|way| is_complete(way) || is_unknown(way));
        found
    }

    /// The different results of [`Self::in_set`], without the ways of each one.
    fn results_in(&self, set: SetId, include: &Wanted, from: Option<HeaderId>) -> Vec<InOneWay> {
        let ways = &self.sets[set as usize];
        let Some(target) = include.target.filter(|_| ways.len() >= MANY_WAYS) else {
            return self.in_set(set, include, from).results;
        };
        let all = self.in_all_ways(target, include);
        let mut is_known = vec![false; all.results.len()];
        let mut left = all.results.len();
        let mut results = Vec::new();
        for &way in ways {
            let result = all.result_of[way as usize] as usize;
            if !std::mem::replace(&mut is_known[result], true) {
                results.push(all.results[result].clone());
                left -= 1;
                if left == 0 {
                    break;
                }
            }
        }
        results
    }

    /// What an `#include` is in all the ways.
    fn in_all_ways(&self, target: TargetId, include: &Wanted) -> Arc<InWays> {
        self.in_ways.get((target, include.is_local), || {
            let roots = self.roots(include, None);
            InWays::new(self.ways.iter(), &roots, include.is_local)
        })
    }

    /// What an `#include` is in the ways of a set, in order.
    fn in_set(&self, set: SetId, include: &Wanted, from: Option<HeaderId>) -> InWays {
        let set = &self.sets[set as usize];
        let Some(target) = include.target.filter(|_| set.len() >= MANY_WAYS) else {
            let roots = self.roots(include, from);
            let ways = set.iter().map(|&way| &self.ways[way as usize]);
            return InWays::new(ways, &roots, include.is_local);
        };
        let all = self.in_all_ways(target, include);
        // Only the results of this set, with their new numbers.
        let mut numbers = vec![u32::MAX; all.results.len()];
        let mut results = Vec::new();
        let result_of = set.iter().map(|&way| {
            let result = all.result_of[way as usize] as usize;
            if numbers[result] == u32::MAX {
                numbers[result] = results.len() as u32;
                results.push(all.results[result].clone());
            }
            numbers[result]
        });
        let result_of = result_of.collect();
        InWays { result_of, results }
    }

    /// All the headers whose path ends like this.
    fn with_path(&self, path: &str) -> Cow<'_, [HeaderId]> {
        match self.targets.get(path) {
            Some(&target) => self.candidates.get(target).into(),
            None => self.ending_with(path).into(),
        }
    }

    /// The folder where each candidate must be searched. `from` is not one of them.
    fn roots(&self, include: &Wanted, from: Option<HeaderId>) -> Vec<Root> {
        let others = include.candidates.iter().filter(|id| Some(**id) != from);
        let roots = others.map(|&id| {
            let folder = self.folder_of[id as usize];
            let parent = |folder, _| self.folders[folder as usize].parent;
            Root {
                folder: (0..include.kind.depth).fold(folder, parent),
                header: id,
                is_second: self.is_second[id as usize],
            }
        });
        roots.collect()
    }

    /// Whether a header is in a folder made for the tests of something else.
    fn is_far_test(&self, id: HeaderId, kind: TargetKind, around: Around) -> bool {
        let folder = self.folder_of[id as usize];
        let root = (0..kind.depth).fold(folder, |folder, _| self.folders[folder as usize].parent);
        let tests = self.tests[root as usize];
        tests != ROOT && self.common(around.folder, tests) != tests
    }

    /// The number of a header, from its path.
    fn find(&self, path: &str) -> Option<HeaderId> {
        let path = header_name(path);
        let name = names(path).next_back().unwrap_or_default();
        // Most files are not a header, and stop here.
        let same_name = self.by_name.get(*self.names.get(name)? as usize)?;
        if same_name.is_empty() {
            return None;
        }
        let folders = names(path).rev().skip(1);
        let folders: Vec<_> = folders.map(|name| self.names.get(name).copied()).collect();
        let mut same_name = same_name.iter().copied();
        same_name.find(|&id| {
            let own = self.names_from(self.folder_of[id as usize]);
            own.map(Some).eq(folders.iter().copied())
        })
    }

    /// The headers that an `#include` of a file can be.
    fn possible(&self, include: &IncludedPath, file: &Includes, around: Around) -> Vec<HeaderId> {
        if let Some(exact) = self.exact(include, file) {
            return vec![exact];
        }
        if let Some(set) = around.set {
            return self.known(include, file, set, around).headers;
        }
        let candidates = self.with_path(&include.path);
        let kind = self.kind(include);
        let own_name = names(header_name(&file.path)).next_back();
        let has_same_name = names(&include.path).next_back() == own_name;
        if has_same_name && let Some(own) = self.find(&file.path) {
            let mut others = candidates.into_owned();
            others.retain(|&header| header != own);
            return self.closest(&others, kind, around, None);
        }
        self.closest(&candidates, kind, around, None)
    }

    /// The same, from the folders where the compiler looks.
    fn known(&self, include: &IncludedPath, file: &Includes, set: SetId, around: Around) -> Found {
        let from = self.find(&file.path);
        let candidates = self.with_path(&include.path);
        let wanted = self.wanted(include, &candidates, from);
        let mut found = self.found_in(set, &wanted, from, around);
        let choices = &self.choices;
        if found.is_a_guess && *choices != PathChoices::default() {
            let chosen = choices.of(&file.path, &include.path);
            let rejected = choices.rejected.iter();
            let rejected = rejected.filter(|(path, _)| *path == include.path);
            let rejected: Vec<_> = rejected.filter_map(|(_, one)| self.find(one)).collect();
            found.choose(chosen.and_then(|chosen| self.find(chosen)), |header| {
                rejected.contains(&header)
            });
        }
        found
    }

    fn wanted<'l>(
        &self,
        include: &IncludedPath,
        candidates: &'l [HeaderId],
        from: Option<HeaderId>,
    ) -> Wanted<'l> {
        let target = self.targets.get(&*include.path).copied();
        Wanted {
            target: target.filter(|_| from.is_none_or(|from| !candidates.contains(&from))),
            candidates,
            kind: self.kind(include),
            is_local: include.is_local,
        }
    }

    /// The same, and how sure it is.
    fn candidates(&self, include: &IncludedPath, file: &Includes, around: Around) -> Candidates {
        if let Some(exact) = self.exact(include, file) {
            return Candidates {
                headers: vec![exact],
                is_exact: true,
                can_be_missing: false,
                is_in_folders: true,
            };
        }
        if let Some(set) = around.set {
            let found = self.known(include, file, set, around);
            return Candidates {
                is_exact: !found.can_be_missing && found.headers.len() == 1,
                can_be_missing: found.can_be_missing,
                is_in_folders: found.is_inside,
                headers: found.headers,
            };
        }
        let folder = around.folder;
        let headers = self.possible(include, file, around);
        // `<time.h>` is not the `time.h` next to the file: it would be between quotes.
        let is_next_to_file = |id: &HeaderId| {
            let is_near = self.folder_of_root(*id, include) == folder;
            is_near && include.is_from_system() && !include.is_local
        };
        let is_doubtful = |id| is_next_to_file(id) || self.is_for_other_tests(*id, include, folder);
        Candidates {
            is_exact: false,
            is_in_folders: false,
            can_be_missing: headers.iter().all(is_doubtful),
            headers,
        }
    }

    /// The folder where the path of an `#include` starts from, to be this header.
    fn folder_of_root(&self, id: HeaderId, include: &IncludedPath) -> FolderId {
        let folder = self.folder_of[id as usize];
        folders_in(&include.path).fold(folder, |folder, _| self.folders[folder as usize].parent)
    }

    /// Whether a header is in a folder made for tests or examples that doesn't contain the file.
    /// In a project where the build makes `config.h`, the only one can be the one of a test.
    fn is_for_other_tests(&self, id: HeaderId, include: &IncludedPath, folder: FolderId) -> bool {
        let tests = self.tests[self.folder_of_root(id, include) as usize];
        tests != ROOT && self.common(folder, tests) != tests
    }

    fn with_doubt(&mut self, from: HeaderId, header: HeaderId, include: &IncludedPath) -> Possible {
        let folder = self.folder_of[from as usize];
        if !self.is_for_other_tests(header, include, folder) {
            return Possible::Header(header);
        }
        let known = self.doubtful.get(&header).copied();
        let target = known.unwrap_or_else(|| {
            let kind = TargetKind {
                is_doubtful: true,
                ..self.kind(include)
            };
            self.new_target(vec![header], kind);
            self.candidates.len() as TargetId - 1
        });
        self.doubtful.insert(header, target);
        Possible::Target(target)
    }

    /// `#include <endian.h>` in `machine/endian.h` is another file.
    fn without(&mut self, id: HeaderId, target: Possible) -> Possible {
        match target {
            Possible::Header(header) if header == id => Possible::Nothing,
            Possible::Target(target) if self.candidates.get(target).contains(&id) => {
                let candidates = self.candidates.get(target).iter().copied();
                let others: Vec<_> = candidates.filter(|&header| header != id).collect();
                let kind = self.target_kinds[target as usize];
                self.new_target(others, kind)
            }
            _ => target,
        }
    }

    fn new_target(&mut self, candidates: Vec<HeaderId>, kind: TargetKind) -> Possible {
        self.candidates.push(candidates);
        self.target_kinds.push(kind);
        self.possible_of(self.candidates.len() as TargetId - 1)
    }

    fn possible_of(&self, target: TargetId) -> Possible {
        let kind = self.target_kinds[target as usize];
        match *self.candidates.get(target) {
            [] => Possible::Nothing,
            [header] if !kind.can_be_missing() => Possible::Header(header),
            _ => Possible::Target(target),
        }
    }

    fn kind(&self, include: &IncludedPath) -> TargetKind {
        TargetKind {
            depth: folders_in(&include.path).count() as u32,
            is_from_system: include.is_from_system(),
            is_doubtful: false,
        }
    }

    /// What a path can be, wherever it is written.
    fn target(&mut self, include: &IncludedPath) -> Possible {
        if let Some(&known) = self.targets.get(&include.path) {
            return self.possible_of(known);
        }
        let target = self.candidates.len() as TargetId;
        self.targets.insert(include.path.clone(), target);
        self.new_target(self.ending_with(&include.path), self.kind(include))
    }

    /// Whether an `#include` can also be a header that is not in the project. See
    /// [`Search::follow`].
    fn can_be_missing(&self, included: Option<Possible>) -> bool {
        match included {
            None | Some(Possible::Header(_)) => false,
            Some(Possible::Nothing) => true,
            Some(Possible::Target(target)) => self.target_kinds[target as usize].can_be_missing(),
        }
    }

    /// The number of a path, for the headers that include it.
    fn target_number(&mut self, include: &IncludedPath) -> TargetId {
        self.target(include);
        self.targets[&include.path]
    }

    /// The graph of the core, for the files of a folder.
    fn graph(&self, folder: Around) -> Graph {
        let mut graph = Graph::default();
        let mut search = self.search(folder);
        self.hub.into_iter().for_each(|hub| search.see(hub));
        search.follow(|from, included, found| {
            if !found.is_empty() && !self.can_be_missing(included) {
                graph.add(from, found);
            }
        });
        graph
    }

    /// Among the most included headers, the one that is in the biggest core.
    fn hub(&self) -> Option<HeaderId> {
        const TRIED: usize = 16;
        let mut counts = vec![0; self.folder_of.len()];
        let mut targets = vec![0; self.candidates.len()];
        for included in &self.included.all {
            match *included {
                Possible::Nothing => {}
                Possible::Header(header) => counts[header as usize] += 1,
                Possible::Target(target) => targets[target as usize] += 1,
            }
        }
        let around = Around {
            folder: ROOT,
            set: None,
            is_second: false,
        };
        for (target, count) in (0..).zip(targets) {
            let kind = self.target_kinds[target as usize];
            for header in self.closest(self.candidates.get(target), kind, around, None) {
                counts[header as usize] += count;
            }
        }
        let mut most_included: Vec<_> = (0..counts.len() as HeaderId).collect();
        most_included.sort_by_key(|&id| std::cmp::Reverse(counts[id as usize]));
        most_included.truncate(TRIED);
        let size = |&id: &HeaderId| self.core(id, around).headers.len();
        most_included.into_iter().max_by_key(size)
    }

    /// The headers that lead to the hub among those that it sees, for a file in a folder.
    fn core(&self, hub: HeaderId, folder: Around) -> Core {
        let mut search = self.search(folder);
        search.see(hub);
        let mut from: HashMap<HeaderId, Vec<HeaderId>> = HashMap::default();
        let mut folders = Vec::new();
        search.follow(|id, included, found| {
            for &header in found {
                from.entry(header).or_default().push(id);
            }
            if let Some(Possible::Target(target)) = included {
                let candidates = self.candidates.get(target).iter();
                folders.extend(candidates.map(|&header| self.folder_of[header as usize]));
            }
        });
        let mut headers = Seen::with_room_for(self.folder_of.len());
        headers.insert(hub);
        let mut left = vec![hub];
        while let Some(id) = left.pop() {
            let before = from.get(&id).into_iter().flatten();
            left.extend(before.filter(|&&id| headers.insert(id)));
        }
        folders.sort();
        folders.dedup();
        // Those around them contain the same headers.
        for at in 0..folders.len() {
            let mut around = self.folders[folders[at] as usize].parent;
            while around != ROOT {
                folders.push(around);
                around = self.folders[around as usize].parent;
            }
        }
        folders.sort();
        folders.dedup();
        Core {
            folder,
            headers,
            seen: search.seen,
            folders,
        }
    }

    fn search(&self, folder: Around) -> Search<'_> {
        Search {
            links: self,
            followed: HashMap::default(),
            found: HashMap::default(),
            folder,
            core: None,
            seen: Seen::with_room_for(self.folder_of.len()),
            left: Vec::new(),
        }
    }

    /// When an `#include` can be several headers, it is the closest to the folder of the file,
    /// then to the header that contains the `#include`, in the folder `from`. When several are as
    /// close, `include/linux/a.h` is made for all the files around `include`, but
    /// `test/linux/a.h` only for those of `test`.
    ///
    /// What counts is where the path starts: in `crypto/a.c` of Linux, `<crypto/hash.h>` is
    /// `include/crypto/hash.h`, and not `crypto/hash.h`.
    ///
    /// Before all that, a header that comes second is only there when there is no other one.
    fn closest(
        &self,
        candidates: &[HeaderId],
        kind: TargetKind,
        around: Around,
        from: Option<FolderId>,
    ) -> Vec<HeaderId> {
        let folder = around.folder;
        let near = |own: FolderId, folder: FolderId| {
            let around = self.common(folder, own);
            self.folders[around as usize].depth
        };
        let start_of = |mut folder: FolderId| {
            for _ in 0..kind.depth {
                folder = self.folders[folder as usize].parent;
            }
            folder
        };
        let closeness = |id: HeaderId| {
            let own = self.folder_of[id as usize];
            let copy = self.copies[own as usize];
            let is_same_copy = copy == ROOT || self.common(folder, copy) == copy;
            let start = start_of(own);
            let near_file = near(own, folder);
            let is_for_file = self.folders[own as usize].depth <= near_file + kind.depth + 1;
            // A `stdio.h` that is far from the file is made for other files.
            let is_possible = !kind.is_from_system || is_for_file;
            let near_from = |own| from.map(|from| near(own, from));
            is_possible.then_some((
                around.is_second || !self.is_second[id as usize],
                is_same_copy,
                (near(start, folder), near_from(start)),
                kind.is_from_system && start != ROOT,
                (near_file, near_from(own), is_for_file),
            ))
        };
        let mut best = None;
        let mut found = Vec::new();
        for &id in candidates {
            let closeness = closeness(id);
            if closeness > best {
                best = closeness;
                found.clear();
            }
            if closeness.is_some() && closeness == best {
                found.push(id);
            }
        }
        found
    }

    fn name(&mut self, name: &str) -> NameId {
        if let Some(&id) = self.names.get(name) {
            return id;
        }
        let id = self.by_name.len() as NameId;
        self.by_name.push(Vec::new());
        self.names.insert(name.into(), id);
        id
    }

    fn folder(&mut self, parent: FolderId, name: NameId) -> FolderId {
        *self.inside.entry((parent, name)).or_insert_with(|| {
            let depth = self.folders[parent as usize].depth + 1;
            self.folders.push(Folder {
                name,
                parent,
                depth,
            });
            self.folders.len() as FolderId - 1
        })
    }

    /// The names of the folders around something, from the closest one.
    fn names_from(&self, mut folder: FolderId) -> impl Iterator<Item = NameId> {
        std::iter::from_fn(move || {
            let Folder { name, parent, .. } = self.folders[folder as usize];
            let is_inside = folder != ROOT;
            folder = parent;
            is_inside.then_some(name)
        })
    }

    /// A folder and those around it, from the root.
    fn folders_around(&self, mut folder: FolderId) -> Vec<FolderId> {
        let mut found = Vec::new();
        while folder != ROOT {
            found.push(folder);
            folder = self.folders[folder as usize].parent;
        }
        found.reverse();
        found
    }

    /// The folders around a file, from the root, as long as they contain headers.
    fn folder_path(&self, path: &str) -> Vec<FolderId> {
        let mut folder = ROOT;
        let mut names = names(path);
        names.next_back();
        let known = names.map_while(|name| {
            folder = *self.inside.get(&(folder, *self.names.get(name)?))?;
            Some(folder)
        });
        known.collect()
    }

    /// The last folder that contains two others, or one of them when it contains the other one.
    fn common(&self, mut one: FolderId, mut other: FolderId) -> FolderId {
        // A folder has a greater number than those around it.
        while one != other {
            if one > other {
                one = self.folders[one as usize].parent;
            } else {
                other = self.folders[other as usize].parent;
            }
        }
        one
    }

    /// The header at this place from the folder of the file.
    fn exact(&self, include: &IncludedPath, file: &Includes) -> Option<HeaderId> {
        if include.is_given {
            return self.find(&include.path);
        }
        if !include.is_local {
            return None;
        }
        let name = names(&include.path).next_back().unwrap_or_default();
        let same_name = &self.by_name[*self.names.get(name)? as usize];
        if same_name.is_empty() {
            return None;
        }
        let mut folders = from_folder_of(&file.path, &include.path);
        folders.pop();
        let mut folder = ROOT;
        for name in folders {
            folder = *self.inside.get(&(folder, *self.names.get(name)?))?;
        }
        let mut same_name = same_name.iter().copied();
        same_name.find(|&id| self.folder_of[id as usize] == folder)
    }

    /// The headers whose path ends like an included path. Its part before `..` is ignored.
    fn ending_with(&self, path: &str) -> Vec<HeaderId> {
        let name = names(path).next_back().unwrap_or_default();
        let folders = folders_in(path).map(|name| self.names.get(name).copied());
        let folders: Option<Vec<_>> = folders.collect();
        let (Some(name), Some(folders)) = (self.names.get(name), folders) else {
            return Vec::new();
        };
        let ends_like = |id: &HeaderId| {
            let is_like = |folder| {
                let mut own = self.names_from(folder);
                folders.iter().all(|name| own.next() == Some(*name))
            };
            let folder = self.folder_of[*id as usize];
            is_like(folder)
        };
        let same_name = self.by_name[*name as usize].iter().copied();
        same_name.filter(ends_like).collect()
    }

    /// For each folder, the first one around it that is made for tests or examples.
    fn tests(&self) -> Vec<FolderId> {
        const WORDS: [&str; 15] = [
            "test",
            "tests",
            "testing",
            "unittest",
            "unittests",
            "mock",
            "mocks",
            "stub",
            "stubs",
            "example",
            "examples",
            "sample",
            "samples",
            "demo",
            "demos",
        ];
        let is_for_tests = |name: &str| {
            let mut words = name.split(['_', '-', '.', ' ']);
            words.any(|word| WORDS.iter().any(|known| word.eq_ignore_ascii_case(known)))
        };
        let names = self.names.iter();
        let names: HashSet<NameId> = names
            .filter_map(|(name, &id)| is_for_tests(name).then_some(id))
            .collect();
        let mut found = vec![ROOT; self.folders.len()];
        for (id, folder) in self.folders.iter().enumerate().skip(1) {
            let around = found[folder.parent as usize];
            let is_first = around == ROOT && names.contains(&folder.name);
            found[id] = if is_first { id as FolderId } else { around };
        }
        found
    }

    /// For each folder, the copy of the project that contains it.
    fn copies(&self) -> Vec<FolderId> {
        // A few can have the same path by chance: `include/crypto/hash.h` and `crypto/hash.h`.
        const MIN: usize = 10;
        let mut counts = vec![0; self.folders.len()];
        for headers in &self.by_name {
            let folders = headers.iter().map(|&id| self.folder_of[id as usize]);
            for (folder, other) in folders.clone().flat_map(|one| {
                let others = folders.clone().filter(move |other| *other != ROOT);
                others.map(move |other| (one, other))
            }) {
                if let Some(copy) = self.folder_of_copy(folder, other) {
                    counts[copy as usize] += 1;
                }
            }
        }
        let mut copies = vec![ROOT; self.folders.len()];
        for folder in 1..self.folders.len() {
            copies[folder] = if counts[folder] >= MIN {
                folder as FolderId
            } else {
                // The parent has a smaller number.
                copies[self.folders[folder].parent as usize]
            };
        }
        copies
    }

    /// `tools`, for a header of `tools/include/linux` when there is the same one in
    /// `include/linux`.
    fn folder_of_copy(&self, mut folder: FolderId, mut other: FolderId) -> Option<FolderId> {
        while other != ROOT {
            let (own, original) = (
                &self.folders[folder as usize],
                &self.folders[other as usize],
            );
            if folder == ROOT || own.name != original.name {
                return None;
            }
            (folder, other) = (own.parent, original.parent);
        }
        (folder != ROOT).then_some(folder)
    }
}

saved_struct!(Candidates {
    headers,
    is_exact,
    can_be_missing,
    is_in_folders
});
saved_struct!(Includes {
    path,
    list,
    computed,
    named
});
saved_struct!(IncludedPath {
    start,
    path,
    is_local,
    is_kept,
    is_given
});

impl Headers {
    /// Whether no number leads outside the list of the ways to compile.
    pub(crate) fn has_ways(&self) -> bool {
        let count = self.compiled.ways.len();
        let mut ways = self.compiled.files.values().flat_map(|file| &file.ways);
        ways.all(|(way, _)| (*way as usize) < count)
    }
}

/// What is found from the `#include`s is not written.
impl Saved for Headers {
    fn save(&self, out: &mut Vec<u8>) {
        self.files.save(out);
        self.given.save(out);
        self.compiled.save(out);
        self.second.save(out);
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        Some(Self {
            files: Vec::load(from)?,
            given: GivenIncludes::load(from)?,
            compiled: Compiled::load(from)?,
            second: Arc::load(from)?,
            ..Self::default()
        })
    }
}
