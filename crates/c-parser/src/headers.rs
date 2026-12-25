//! Which headers a file can see through its `#include` lines.
//!
//! A file is a header when another file can include it: it can also be a `.c` file.
//!
//! The folders where a compiler looks for headers are not known. So `<asm/page.h>` is every header
//! whose path ends like this, or the closest ones when some are closer to the file.

use std::cell::OnceCell;
use std::sync::{Arc, OnceLock, RwLock};

use crate::directive::{self, DirectiveKind, Directives};
use crate::hash::{HashMap, HashSet};
use crate::source::Source;
use crate::system::is_system_header;
use crate::template::{header_name, is_template};

/// The number of a header in [`Headers`].
pub type HeaderId = u32;
/// A folder that contains a header, or another folder.
type FolderId = u32;
/// The name of a file or a folder.
type NameId = u32;
/// A path written after `#include`: `<asm/page.h>` has the same number everywhere.
type TargetId = u32;

const ROOT: FolderId = 0;

/// A set of headers: those that a file can see.
#[derive(Clone, Debug, Default)]
pub struct Seen(Vec<u64>);

/// What a file includes, as it is written.
#[derive(Clone, Debug, Default)]
pub struct Includes {
    /// The one of the file, from the folder of the project.
    pub path: Box<str>,
    /// In the order of the file. Those whose name comes from a macro are left out.
    pub list: Vec<IncludedPath>,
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
}

/// What an `#include` can be.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidates {
    /// Several when nothing says which one. None when the header is not in the project.
    pub headers: Vec<HeaderId>,
    /// The path leads to this header from the folder of the file.
    pub is_exact: bool,
    /// It can also be another header, which is not in the project.
    pub can_be_missing: bool,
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
    links: OnceLock<Links>,
    /// What each header can see.
    seen: Cache<HeaderId, Seen>,
    /// The core seen from each folder.
    cores: Cache<FolderId, Core>,
    /// The same cores, seen from their headers.
    graphs: Cache<FolderId, Graph>,
    /// For the files of a folder, the headers that always lead to another one.
    leading: Cache<(FolderId, HeaderId), Seen>,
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
    folder: FolderId,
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
    folder: FolderId,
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
    /// The folder of the file.
    folder: FolderId,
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
    fn with_room_for(count: usize) -> Self {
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
    fn insert(&mut self, id: HeaderId) -> bool {
        let word = &mut self.0[id as usize / 64];
        let bit = 1 << (id % 64);
        let is_new = *word & bit == 0;
        *word |= bit;
        is_new
    }

    fn remove(&mut self, id: HeaderId) {
        self.0[id as usize / 64] &= !(1 << (id % 64));
    }

    fn add(&mut self, others: &Self) {
        for (word, other) in self.0.iter_mut().zip(&others.0) {
            *word |= other;
        }
    }

    fn len(&self) -> usize {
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
    /// `add`: the header that contains it, what it can be, and all the headers that it is.
    fn follow(&mut self, mut add: impl FnMut(HeaderId, Possible, &[HeaderId])) {
        let links = self.links;
        while let Some(id) = self.left.pop() {
            let from = links.folder_of[id as usize];
            for &included in links.included.get(id) {
                match included {
                    Possible::Nothing => {}
                    Possible::Header(header) => {
                        self.see(header);
                        add(id, included, &[header]);
                    }
                    Possible::Target(target) => {
                        if let Some(found) = self.followed.get(&(target, from)) {
                            add(id, included, found);
                            continue;
                        }
                        let candidates = links.candidates.get(target);
                        let kind = links.target_kinds[target as usize];
                        let found = links.closest(candidates, kind, self.folder, Some(from));
                        found.iter().for_each(|&header| self.see(header));
                        add(id, included, &found);
                        self.followed.insert((target, from), found);
                    }
                }
            }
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
        let mut template = is_template(path).then(|| Template {
            path: path.into(),
            names: Vec::new(),
        });
        for line in code.split(|&byte| byte == b'\n') {
            let Some((included, is_local)) = included_path(line) else {
                continue;
            };
            if included.ends_with(b".h") {
                let name = included.rsplit(|&byte| byte == b'/').next();
                let name = String::from_utf8_lossy(name.unwrap_or_default());
                if let Some(template) = &mut template {
                    template.names.push(name.into());
                } else if !self.names.contains(&*name) {
                    self.names.insert(name.into());
                }
                continue;
            }
            let included = String::from_utf8_lossy(included);
            let exact = is_local.then(|| from_folder_of(path, &included).join("/").into());
            let mut end: Vec<_> = folders_in(&included).collect();
            end.reverse();
            end.extend(names(&included).next_back());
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
    fn new(include: &IncludedPath) -> Self {
        Self {
            depth: folders_in(&include.path).count() as u32,
            is_from_system: include.is_from_system(),
            is_doubtful: false,
        }
    }

    fn can_be_missing(self) -> bool {
        self.is_from_system || self.is_doubtful
    }
}

impl Includes {
    pub fn read(path: &str, source: &Source, directives: &Directives) -> Self {
        let includes = directives.list.iter().filter_map(|directive| {
            let (token, is_local) = match &directive.kind {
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
            })
        });
        Self {
            list: includes.collect(),
            path: path.into(),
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
                });
            }
            start += line.len();
        }
        Self {
            path: path.into(),
            list,
        }
    }
}

impl Headers {
    pub fn len(&self) -> HeaderId {
        self.files.len() as HeaderId
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn path(&self, id: HeaderId) -> &str {
        &self.files[id as usize].path
    }

    pub(crate) fn push(&mut self, file: Includes) {
        self.files.push(file);
        self.forget();
    }

    pub(crate) fn join(&mut self, other: Self) {
        self.files.extend(other.files);
        self.forget();
    }

    /// Replaces what a header includes. Gives the headers that the files which include it, `users`,
    /// didn't see before, or don't see any more.
    pub(crate) fn replace<'u>(
        &mut self,
        id: HeaderId,
        includes: Includes,
        users: impl IntoIterator<Item = &'u str>,
    ) -> Vec<HeaderId> {
        let old = &self.files[id as usize];
        let is_same = old.list.len() == includes.list.len()
            && old
                .list
                .iter()
                .zip(&includes.list)
                .all(|(old, new)| (&old.path, old.is_local) == (&new.path, new.is_local));
        if is_same {
            self.files[id as usize] = includes;
            return Vec::new();
        }
        // What a file sees through a header only depends on its folder.
        let links = self.links();
        let own = links.folder_of[id as usize];
        let users = users.into_iter();
        let folders = users.map(|path| links.folder_path(path).pop().unwrap_or(ROOT));
        let folders: HashSet<_> = folders.chain([own]).collect();
        let seen = |headers: &Self| -> Vec<_> {
            let folders = folders.iter();
            folders.map(|&folder| headers.seen_in(folder, id)).collect()
        };
        let before = seen(self);
        self.files[id as usize] = includes;
        self.forget();
        let mut changed = Seen::with_room_for(self.files.len());
        for (before, after) in before.iter().zip(seen(self)) {
            let words = changed.0.iter_mut().zip(before.0.iter().zip(&after.0));
            words.for_each(|(changed, (before, after))| *changed |= before ^ after);
        }
        changed.iter().collect()
    }

    /// The headers that a file of a folder sees when it includes only one.
    fn seen_in(&self, folder: FolderId, header: HeaderId) -> Seen {
        let links = self.links();
        let mut search = links.search(folder);
        search.core = links
            .hub
            .map(|hub| self.core(hub, &links.folders_around(folder)));
        search.see(header);
        search.follow(|_, _, _| {});
        search.seen
    }

    fn forget(&mut self) {
        self.links = OnceLock::new();
        self.seen = Cache::default();
        self.cores = Cache::default();
        self.graphs = Cache::default();
        self.leading = Cache::default();
    }

    fn links(&self) -> &Links {
        self.links.get_or_init(|| Links::new(&self.files))
    }

    /// The headers that a file includes, and those that they include.
    pub fn seen_from(&self, file: &Includes) -> Seen {
        let links = self.links();
        let folders = links.folder_path(&file.path);
        let mut search = links.search(folders.last().copied().unwrap_or(ROOT));
        search.core = links.hub.map(|hub| self.core(hub, &folders));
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
        let folders = links.folder_path(&file.path);
        let folder = folders.last().copied().unwrap_or(ROOT);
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
            core: links.hub.map(|hub| self.core(hub, &folders)),
        }
    }

    fn leading_to(&self, header: HeaderId, folder: FolderId) -> Arc<Seen> {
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
        let folders = links.folder_path(&file.path);
        let mut search = links.search(folders.last().copied().unwrap_or(ROOT));
        let core = links.hub.map(|hub| self.core(hub, &folders));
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
        let folder = links.folder_path(&file.path).last().copied();
        let folder = folder.unwrap_or(ROOT);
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
    fn core(&self, hub: HeaderId, folders: &[FolderId]) -> Arc<Core> {
        let mut folder = ROOT;
        loop {
            let core = self.cores.get(folder, || self.links().core(hub, folder));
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
    fn new(files: &[Includes]) -> Self {
        let mut links = Self::default();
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
        links.hub = links.hub();
        links
    }

    /// The number of a header, from its path.
    fn find(&self, path: &str) -> Option<HeaderId> {
        let path = header_name(path);
        let name = names(path).next_back().unwrap_or_default();
        let folders = names(path).rev().skip(1);
        let folders: Vec<_> = folders.map(|name| self.names.get(name).copied()).collect();
        let same_name = self.by_name.get(*self.names.get(name)? as usize)?;
        let mut same_name = same_name.iter().copied();
        same_name.find(|&id| {
            let own = self.names_from(self.folder_of[id as usize]);
            own.map(Some).eq(folders.iter().copied())
        })
    }

    /// The headers that an `#include` of a file can be.
    fn possible(&self, include: &IncludedPath, file: &Includes, folder: FolderId) -> Vec<HeaderId> {
        if let Some(exact) = self.exact(include, file) {
            return vec![exact];
        }
        let searched;
        let candidates = match self.targets.get(&include.path) {
            Some(&target) => self.candidates.get(target),
            None => {
                searched = self.ending_with(&include.path);
                &searched
            }
        };
        let kind = TargetKind::new(include);
        let own_name = names(header_name(&file.path)).next_back();
        let has_same_name = names(&include.path).next_back() == own_name;
        if has_same_name && let Some(own) = self.find(&file.path) {
            let mut others = candidates.to_vec();
            others.retain(|&header| header != own);
            return self.closest(&others, kind, folder, None);
        }
        self.closest(candidates, kind, folder, None)
    }

    /// The same, and how sure it is.
    fn candidates(&self, include: &IncludedPath, file: &Includes, folder: FolderId) -> Candidates {
        if let Some(exact) = self.exact(include, file) {
            return Candidates {
                headers: vec![exact],
                is_exact: true,
                can_be_missing: false,
            };
        }
        let headers = self.possible(include, file, folder);
        // `<time.h>` is not the `time.h` next to the file: it would be between quotes.
        let is_next_to_file = |id: &HeaderId| {
            let is_near = self.folder_of_root(*id, include) == folder;
            is_near && include.is_from_system() && !include.is_local
        };
        let is_doubtful = |id| is_next_to_file(id) || self.is_for_other_tests(*id, include, folder);
        Candidates {
            is_exact: false,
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
        tests != ROOT && self.around(folder, tests) != tests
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
                ..TargetKind::new(include)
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

    /// What a path can be, wherever it is written.
    fn target(&mut self, include: &IncludedPath) -> Possible {
        if let Some(&known) = self.targets.get(&include.path) {
            return self.possible_of(known);
        }
        let target = self.candidates.len() as TargetId;
        self.targets.insert(include.path.clone(), target);
        self.new_target(self.ending_with(&include.path), TargetKind::new(include))
    }

    fn can_be_missing(&self, included: Possible) -> bool {
        matches!(included, Possible::Target(target) if self.target_kinds[target as usize].can_be_missing())
    }

    /// The graph of the core, for the files of a folder.
    fn graph(&self, folder: FolderId) -> Graph {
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
        for (target, count) in (0..).zip(targets) {
            let kind = self.target_kinds[target as usize];
            for header in self.closest(self.candidates.get(target), kind, ROOT, None) {
                counts[header as usize] += count;
            }
        }
        let mut most_included: Vec<_> = (0..counts.len() as HeaderId).collect();
        most_included.sort_by_key(|&id| std::cmp::Reverse(counts[id as usize]));
        most_included.truncate(TRIED);
        let size = |&id: &HeaderId| self.core(id, ROOT).headers.len();
        most_included.into_iter().max_by_key(size)
    }

    /// The headers that lead to the hub among those that it sees, for a file in a folder.
    fn core(&self, hub: HeaderId, folder: FolderId) -> Core {
        let mut search = self.search(folder);
        search.see(hub);
        let mut from: HashMap<HeaderId, Vec<HeaderId>> = HashMap::default();
        let mut folders = Vec::new();
        search.follow(|id, included, found| {
            for &header in found {
                from.entry(header).or_default().push(id);
            }
            if let Possible::Target(target) = included {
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

    fn search(&self, folder: FolderId) -> Search<'_> {
        Search {
            links: self,
            followed: HashMap::default(),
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
    fn closest(
        &self,
        candidates: &[HeaderId],
        kind: TargetKind,
        folder: FolderId,
        from: Option<FolderId>,
    ) -> Vec<HeaderId> {
        let near = |id: HeaderId, folder: FolderId| {
            let around = self.around(folder, self.folder_of[id as usize]);
            self.folders[around as usize].depth
        };
        let closeness = |id: HeaderId| {
            let own = self.folder_of[id as usize];
            let copy = self.copies[own as usize];
            let is_same_copy = copy == ROOT || self.around(folder, copy) == copy;
            let near_file = near(id, folder);
            let is_for_file = self.folders[own as usize].depth <= near_file + kind.depth + 1;
            // A `stdio.h` that is far from the file is made for other files.
            let is_possible = !kind.is_from_system || is_for_file;
            let near_from = from.map(|from| near(id, from));
            is_possible.then_some((is_same_copy, near_file, near_from, is_for_file))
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
    fn around(&self, mut one: FolderId, mut other: FolderId) -> FolderId {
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
            let mut own = self.names_from(self.folder_of[*id as usize]);
            folders.iter().all(|name| own.next() == Some(*name))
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
