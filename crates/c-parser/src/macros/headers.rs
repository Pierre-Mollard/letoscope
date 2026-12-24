//! Which headers a file can see through its `#include` lines.
//!
//! The folders where a compiler looks for headers are not known. So `<asm/page.h>` is every header
//! whose path ends like this, or the closest ones when some are closer to the file.

use std::sync::{Arc, OnceLock, RwLock};

use crate::directive::{DirectiveKind, Directives, Include};
use crate::hash::HashMap;
use crate::source::Source;

pub(super) type HeaderId = u32;
/// A folder that contains a header, or another folder.
type FolderId = u32;
/// The name of a file or a folder.
type NameId = u32;
/// A path written after `#include`: `<asm/page.h>` has the same number everywhere.
type TargetId = u32;

const ROOT: FolderId = 0;

/// A set of headers.
#[derive(Debug, Default)]
pub(super) struct Headers(Vec<u64>);

/// A file, and what it includes.
#[derive(Debug, Default)]
pub(super) struct File {
    path: Box<str>,
    includes: Vec<Written>,
}

/// An `#include` line.
#[derive(Debug)]
struct Written {
    path: Box<str>,
    /// `"name"`: first looked for in the folder of the file.
    is_local: bool,
}

#[derive(Debug, Default)]
pub(super) struct Graph {
    files: Vec<File>,
    links: OnceLock<Links>,
    /// What each header can see.
    seen: Cache<HeaderId, Headers>,
    /// The core seen from each folder.
    cores: Cache<FolderId, Core>,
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
    included: Lists<Included>,
    targets: HashMap<Box<str>, TargetId>,
    /// All the headers that each target can be.
    candidates: Lists<HeaderId>,
    /// The number of folders in the path of each target.
    target_depths: Vec<u32>,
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
enum Included {
    Nothing,
    Header(HeaderId),
    /// Several headers.
    Target(TargetId),
}

/// The headers that all lead to each other.
///
/// In a big project, there are hundreds of them, and most files include at least one: they see
/// all the others, and thousands of headers. This is found once, and not again for each file. It
/// is nearly the same for all the files: only the folders that contain a header with the same
/// name as another one change something.
#[derive(Debug)]
struct Core {
    headers: Headers,
    /// All those that they can see.
    seen: Headers,
    /// The folders that contain a header which was chosen, or not, because of its place. In
    /// order.
    folders: Vec<FolderId>,
}

/// The search of what one file can see.
struct Search<'l> {
    links: &'l Links,
    /// The folder of the file.
    folder: FolderId,
    core: Option<Arc<Core>>,
    seen: Headers,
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

impl Headers {
    fn with_room_for(count: usize) -> Self {
        Self(vec![0; count.div_ceil(64)])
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
    fn follow(&mut self, mut add: impl FnMut(HeaderId, Included, &[HeaderId])) {
        let mut found = Vec::new();
        while let Some(id) = self.left.pop() {
            for &included in self.links.included.get(id) {
                found.clear();
                match included {
                    Included::Nothing => {}
                    Included::Header(header) => found.push(header),
                    Included::Target(target) => {
                        let candidates = self.links.candidates.get(target);
                        let depth = self.links.target_depths[target as usize];
                        let closest = self.links.closest(candidates, depth, self.folder, Some(id));
                        found.extend(closest);
                    }
                }
                for &header in &found {
                    self.see(header);
                }
                add(id, included, &found);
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

impl File {
    pub fn read(path: &str, source: &Source, directives: &Directives) -> Self {
        let includes = directives.list.iter().filter_map(|directive| {
            let (token, is_local) = match &directive.kind {
                DirectiveKind::Include(Include::System(token)) => (token, false),
                DirectiveKind::Include(Include::Local(token)) => (token, true),
                _ => return None,
            };
            let text = source.text(token);
            let text = String::from_utf8_lossy(&text);
            let text = text.trim_matches(['<', '>', '"']);
            Some(Written {
                path: text.into(),
                is_local,
            })
        });
        Self {
            includes: includes.collect(),
            path: path.into(),
        }
    }
}

impl Graph {
    pub fn len(&self) -> HeaderId {
        self.files.len() as HeaderId
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn push(&mut self, file: File) {
        self.files.push(file);
        self.forget();
    }

    pub fn join(&mut self, other: Self) {
        self.files.extend(other.files);
        self.forget();
    }

    fn forget(&mut self) {
        self.links = OnceLock::new();
        self.seen = Cache::default();
        self.cores = Cache::default();
    }

    fn links(&self) -> &Links {
        self.links.get_or_init(|| Links::new(&self.files))
    }

    /// The headers that a file includes, and those that they include.
    pub fn seen_from(&self, file: &File) -> Headers {
        let links = self.links();
        let folders = links.folder_path(&file.path);
        let mut search = links.search(folders.last().copied().unwrap_or(ROOT));
        search.core = links.hub.map(|hub| self.core(hub, &folders));
        for written in &file.includes {
            if let Some(exact) = links.exact(written, file) {
                search.see(exact);
                continue;
            }
            let searched;
            let candidates = match links.targets.get(&written.path) {
                Some(&target) => links.candidates.get(target),
                None => {
                    searched = links.ending_with(&written.path);
                    &searched
                }
            };
            let depth = folders_in(&written.path).count() as u32;
            for id in links.closest(candidates, depth, search.folder, None) {
                search.see(id);
            }
        }
        search.follow(|_, _, _| {});
        search.seen
    }

    /// The same for a header.
    pub fn seen_from_header(&self, id: HeaderId) -> Arc<Headers> {
        self.seen
            .get(id, || self.seen_from(&self.files[id as usize]))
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
    pub fn find_path(&self, path: &str) -> Option<HeaderId> {
        let links = self.links();
        let name = names(path).next_back().unwrap_or_default();
        let folders = names(path).rev().skip(1);
        let folders: Vec<_> = folders.map(|name| links.names.get(name).copied()).collect();
        let same_name = links.by_name.get(*links.names.get(name)? as usize)?;
        let mut same_name = same_name.iter().copied();
        same_name.find(|&id| {
            let own = links.names_from(links.folder_of[id as usize]);
            own.map(Some).eq(folders.iter().copied())
        })
    }

    /// Whether one of these includes of a header can be another header.
    pub fn includes(&self, header: HeaderId, numbers: &[u32], other: HeaderId) -> bool {
        let links = self.links();
        let included = links.included.get(header);
        numbers
            .iter()
            .any(|&number| match included[number as usize] {
                Included::Nothing => false,
                Included::Header(header) => header == other,
                Included::Target(target) => links.candidates.get(target).contains(&other),
            })
    }
}

impl Links {
    fn new(files: &[File]) -> Self {
        let mut links = Self::default();
        links.folders.push(Folder {
            name: NameId::MAX,
            parent: ROOT,
            depth: 0,
        });
        for (id, file) in files.iter().enumerate() {
            let mut names = names(&file.path);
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
        for file in files {
            let included = file.includes.iter().map(|written| {
                let exact = links.exact(written, file).map(Included::Header);
                exact.unwrap_or_else(|| links.target(&written.path))
            });
            let included: Vec<_> = included.collect();
            links.included.push(included);
        }
        links.hub = links.hub();
        links
    }

    /// What a path can be, wherever it is written.
    fn target(&mut self, path: &str) -> Included {
        let target = self.targets.get(path).copied().unwrap_or_else(|| {
            let target = self.candidates.len() as TargetId;
            self.candidates.push(self.ending_with(path));
            self.target_depths.push(folders_in(path).count() as u32);
            self.targets.insert(path.into(), target);
            target
        });
        match *self.candidates.get(target) {
            [] => Included::Nothing,
            [header] => Included::Header(header),
            _ => Included::Target(target),
        }
    }

    /// Among the most included headers, the one that sees the most headers.
    fn hub(&self) -> Option<HeaderId> {
        const TRIED: usize = 16;
        let mut counts = vec![0; self.folder_of.len()];
        for included in &self.included.all {
            match *included {
                Included::Nothing => {}
                Included::Header(header) => counts[header as usize] += 1,
                Included::Target(target) => {
                    for &header in self.candidates.get(target) {
                        counts[header as usize] += 1;
                    }
                }
            }
        }
        let mut most_included: Vec<_> = (0..counts.len() as HeaderId).collect();
        most_included.sort_by_key(|&id| std::cmp::Reverse(counts[id as usize]));
        most_included.truncate(TRIED);
        most_included.into_iter().max_by_key(|&id| {
            let mut search = self.search(ROOT);
            search.see(id);
            search.follow(|_, _, _| {});
            search.seen.len()
        })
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
            if let Included::Target(target) = included {
                folders.extend(
                    self.candidates
                        .get(target)
                        .iter()
                        .map(|&id| self.folder_of[id as usize]),
                );
            }
        });
        let mut headers = Headers::with_room_for(self.folder_of.len());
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
            headers,
            seen: search.seen,
            folders,
        }
    }

    fn search(&self, folder: FolderId) -> Search<'_> {
        Search {
            links: self,
            folder,
            core: None,
            seen: Headers::with_room_for(self.folder_of.len()),
            left: Vec::new(),
        }
    }

    /// When an `#include` can be several headers, it is the closest to the folder of the file,
    /// then to the header that contains the `#include`. When several are as close,
    /// `include/linux/a.h` is made for all the files around `include`, but `test/linux/a.h` only
    /// for those of `test`.
    ///
    /// `depth` is the number of folders in the path of the `#include`.
    fn closest<'c>(
        &self,
        candidates: &'c [HeaderId],
        depth: u32,
        folder: FolderId,
        from: Option<HeaderId>,
    ) -> impl Iterator<Item = HeaderId> + use<'c> {
        let near = |id: HeaderId, folder: FolderId| {
            let around = self.around(folder, self.folder_of[id as usize]);
            self.folders[around as usize].depth
        };
        let from = from.map(|from| self.folder_of[from as usize]);
        let closeness = |&id: &HeaderId| {
            let near_file = near(id, folder);
            let own = self.folders[self.folder_of[id as usize] as usize].depth;
            let is_for_file = own <= near_file + depth + 1;
            (near_file, from.map(|from| near(id, from)), is_for_file)
        };
        let all: Vec<_> = candidates.iter().map(closeness).collect();
        let best = all.iter().max().copied();
        let all = candidates.iter().zip(all);
        all.filter_map(move |(&id, closeness)| (Some(closeness) == best).then_some(id))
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
    fn exact(&self, written: &Written, file: &File) -> Option<HeaderId> {
        if !written.is_local {
            return None;
        }
        let mut own = names(&file.path);
        own.next_back();
        let mut inside = names(&written.path);
        let name = inside.next_back().unwrap_or_default();
        let same_name = &self.by_name[*self.names.get(name)? as usize];
        if same_name.is_empty() {
            return None;
        }
        let mut folders: Vec<&str> = Vec::new();
        for folder in own.chain(inside) {
            if folder == ".." && folders.last().is_some_and(|last| *last != "..") {
                folders.pop();
            } else {
                folders.push(folder);
            }
        }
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
}
