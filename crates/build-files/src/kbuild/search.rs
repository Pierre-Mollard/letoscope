//! Where the compiler looks for the headers of each C file: one list of folders for each architecture that
//! the options of the file allow. Most files share a few hundred lists.

use std::rc::Rc;

use super::{Compiled, Found};
use crate::conditions::{Conditions, When};
use crate::hash::HashMap;
use crate::kconfig::{Kconfig, can_be_together};
use crate::make::{Compile, FolderOption};
use crate::{KbuildFolder, KbuildSearch, Place};

/// The folders of some files, with their conditions.
type List = Rc<[FolderOption]>;

/// The same for one architecture: only those that it can have, with when each one isn't there.
struct InArchitecture {
    is: When,
    folders: Vec<(FolderOption, When)>,
}

/// Finds the lists of a project. The same list is only given once.
pub(crate) struct Searches<'f> {
    found: &'f Found,
    /// Those of the files of a folder that have none of their own.
    of_folders: HashMap<Rc<str>, List>,
    numbers: HashMap<Vec<(When, Rc<str>, u8)>, usize>,
    lists: Vec<Vec<InArchitecture>>,
    known: HashMap<(usize, When), Rc<[usize]>>,
    ways: HashMap<KbuildSearch, usize>,
    pub all: Vec<KbuildSearch>,
}

impl<'f> Searches<'f> {
    pub fn new(found: &'f Found, all: Vec<KbuildSearch>) -> Self {
        Self {
            found,
            of_folders: HashMap::default(),
            numbers: HashMap::default(),
            lists: Vec::new(),
            known: HashMap::default(),
            ways: all.iter().cloned().zip(0..).collect(),
            all,
        }
    }

    /// The numbers of the lists of a file.
    pub fn of(
        &mut self,
        conditions: &mut Conditions,
        options: &mut Option<Kconfig>,
        file: &Compiled,
    ) -> Rc<[usize]> {
        let folders = self.folders(conditions, file);
        let key = folders.iter().map(|one| {
            let path = one.path.as_deref().unwrap_or(&one.text);
            (one.when, path.into(), one.kind as u8)
        });
        let key: Vec<_> = key.collect();
        let list = match self.numbers.get(&key) {
            Some(&known) => known,
            None => {
                let list = self.in_architectures(conditions, &folders);
                self.lists.push(list);
                self.numbers.insert(key, self.lists.len() - 1);
                self.lists.len() - 1
            }
        };
        if let Some(known) = self.known.get(&(list, file.when)) {
            return known.clone();
        }
        let cases = options
            .as_mut()
            .map(|options| options.cases(conditions, file.when));
        let mut ways = Vec::new();
        for one in &self.lists[list] {
            let mut can_be = |conditions: &mut Conditions, when: When| match (&cases, &mut *options)
            {
                (Some(cases), Some(options)) => {
                    let others = options.cases(conditions, when);
                    can_be_together(cases, &others)
                }
                _ => when != When::NEVER,
            };
            if !can_be(conditions, one.is) {
                continue;
            }
            let mut folders = Vec::new();
            for (folder, missing) in &one.folders {
                let is_always = *missing == When::NEVER || !can_be(conditions, *missing);
                if is_always || can_be(conditions, folder.when) {
                    folders.push(KbuildFolder {
                        path: folder.path.as_deref().map(Into::into),
                        kind: folder.kind,
                        is_always,
                    });
                }
            }
            let way = KbuildSearch { folders };
            let next = self.all.len();
            let number = *self.ways.entry(way.clone()).or_insert(next);
            if number == next {
                self.all.push(way);
            }
            if !ways.contains(&number) {
                ways.push(number);
            }
        }
        let ways: Rc<[usize]> = ways.into();
        self.known.insert((list, file.when), ways.clone());
        ways
    }

    fn folders(&mut self, conditions: &mut Conditions, file: &Compiled) -> List {
        if file.is_program {
            let mut all = self.found.of_program(conditions, file);
            all.merge(conditions, |_| Rc::new([]));
            for one in &mut all.folders {
                one.when = conditions.simplify(one.when, file.when);
            }
            return all.folders.into();
        }
        let folder = &self.found.folders[&file.folder];
        let own = file.parts.iter().filter_map(|&part| {
            let part = &folder.files[part];
            let own = folder.of_objects.get(&part.object.name.text)?;
            (!own.folders.is_empty()).then_some((part.file.when, own))
        });
        let own: Vec<_> = own.collect();
        if own.is_empty()
            && let Some(known) = self.of_folders.get(&file.folder)
        {
            return known.clone();
        }
        let mut all = Compile::new(Place::default());
        let common = folder.options.as_ref().unwrap_or(&self.found.common);
        all.extend_folders(conditions, common, When::ALWAYS);
        let mut inherited = Compile::new(Place::default());
        self.found.add_inherited(
            conditions,
            &file.folder,
            When::ALWAYS,
            &mut Vec::new(),
            &mut inherited,
        );
        all.extend_folders(conditions, &inherited, When::ALWAYS);
        let is_alone = own.is_empty();
        for (when, own) in own {
            let when = conditions.simplify(when, file.when);
            all.extend_folders(conditions, own, when);
        }
        all.merge(conditions, |_| Rc::new([]));
        // The folder is built when its files are.
        let around = self.found.reached.get(&file.folder);
        let around = around.map_or(When::ALWAYS, |one| one.when);
        for one in &mut all.folders {
            one.when = conditions.simplify(one.when, around);
        }
        all.folders.retain(|one| one.when != When::NEVER);
        let list: List = all.folders.into();
        if is_alone {
            self.of_folders.insert(file.folder.clone(), list.clone());
        }
        list
    }

    fn in_architectures(&self, conditions: &mut Conditions, list: &List) -> Vec<InArchitecture> {
        let architectures = self.found.architectures.iter();
        let lists = architectures.map(|&is| {
            let mut folders = Vec::new();
            for one in list.iter() {
                let when = conditions.simplify(one.when, is);
                if when == When::NEVER {
                    continue;
                }
                let not = conditions.not(when);
                let folder = FolderOption {
                    when: conditions.and(is, when),
                    ..one.clone()
                };
                folders.push((folder, conditions.and(is, not)));
            }
            InArchitecture { is, folders }
        });
        lists.collect()
    }
}
