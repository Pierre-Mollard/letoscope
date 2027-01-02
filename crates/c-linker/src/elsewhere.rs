//! The files in other languages: assembly, linker scripts, device trees. Only the caller reads them, and gives their names here
//! as plain data. They are then linked with the C code in both directions.

use std::collections::HashMap;
use std::ops::Range;

use c_parser::{Condition, Includes};

use crate::file::File;
use crate::names::NameId;
use crate::project::{FileId, Place, Project};
use crate::view::{Link, LinkKind, Links};

/// A file in another language, with the names that it shares with the C code.
#[derive(Clone, Debug, Default)]
pub struct OtherFile {
    /// From the folder of the project.
    pub path: Box<str>,
    /// In order.
    pub names: Vec<OtherName>,
}

/// A name that is also in the C code.
#[derive(Clone, Debug)]
pub struct OtherName {
    pub kind: OtherKind,
    pub name: Box<str>,
    /// The offset of its first letter, in bytes.
    pub start: u32,
    /// Its length, in bytes.
    pub length: u32,
    pub is_definition: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OtherKind {
    /// A function, or a variable, that the other files of a program can use.
    Symbol,
    /// A text that the C code gives to the field with this name, `.compatible = "vendor,chip"`, or to a macro.
    Text(&'static str),
}

/// A name in the files of other languages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OtherPlace {
    file: u32,
    number: u32,
}

/// All of them.
#[derive(Debug, Default)]
pub(crate) struct Elsewhere {
    files: Vec<OtherFile>,
    names: HashMap<Box<str>, Vec<OtherPlace>>,
}

impl OtherName {
    /// The offsets of the name, in bytes.
    pub fn word(&self) -> Range<usize> {
        self.start as usize..(self.start + self.length) as usize
    }
}

impl Elsewhere {
    pub fn new(files: impl IntoIterator<Item = OtherFile>) -> Self {
        let files = files.into_iter().filter(|file| !file.names.is_empty());
        let mut files: Vec<_> = files.collect();
        files.sort_by(|one, other| one.path.cmp(&other.path));
        let mut found = Self {
            files,
            names: HashMap::new(),
        };
        for (number, file) in (0..).zip(&found.files) {
            add(&mut found.names, number, file);
        }
        found
    }

    fn replace(&mut self, new: OtherFile) {
        let known = self.files.iter().position(|file| file.path == new.path);
        let Some(number) = known else {
            let files = std::mem::take(&mut self.files);
            *self = Self::new(files.into_iter().chain([new]));
            return;
        };
        for one in &self.files[number].names {
            if let Some(places) = self.names.get_mut(&one.name) {
                places.retain(|place| place.file as usize != number);
            }
        }
        add(&mut self.names, number as u32, &new);
        self.files[number] = new;
    }
}

fn add(names: &mut HashMap<Box<str>, Vec<OtherPlace>>, file: u32, content: &OtherFile) {
    for (number, one) in (0..).zip(&content.names) {
        let place = OtherPlace { file, number };
        let known = match names.get_mut(&one.name) {
            Some(known) => known,
            None => names.entry(one.name.clone()).or_default(),
        };
        let at = known.partition_point(|other| *other < place);
        known.insert(at, place);
    }
}

impl Project {
    /// Gives the files in other languages. What only they define is not outside the project any more.
    pub fn set_other_files(&mut self, files: impl IntoIterator<Item = OtherFile>) {
        self.elsewhere = Elsewhere::new(files);
        self.forget();
    }

    /// Replaces one of them after a change, or adds it, with what it includes.
    pub fn replace_other_file(&mut self, file: OtherFile, includes: Option<Includes>) {
        self.elsewhere.replace(file);
        if let Some(includes) = includes {
            self.others.retain(|one| one.path != includes.path);
            self.others.push(includes);
        }
        self.forget();
    }

    /// In the order of their paths.
    pub fn other_files(&self) -> &[OtherFile] {
        &self.elsewhere.files
    }

    pub fn other_file(&self, path: &str) -> Option<&OtherFile> {
        let files = self.other_files();
        let found = files.binary_search_by(|file| (*file.path).cmp(path));
        found.ok().map(|number| &files[number])
    }

    pub fn other_name(&self, place: OtherPlace) -> (&str, &OtherName) {
        let file = &self.elsewhere.files[place.file as usize];
        (&file.path, &file.names[place.number as usize])
    }

    /// Where the other languages have a name, in the order of the files.
    pub fn elsewhere(&self, name: &str) -> &[OtherPlace] {
        self.elsewhere.names.get(name).map_or(&[], Vec::as_slice)
    }

    fn symbols(&self, name: &str, is_definition: bool) -> impl Iterator<Item = OtherPlace> {
        let places = self.elsewhere(name).iter().copied();
        places.filter(move |&place| {
            let (_, one) = self.other_name(place);
            one.kind == OtherKind::Symbol && one.is_definition == is_definition
        })
    }

    /// The definitions of a function or a variable in the other languages, for a file that uses it. Those that are never in the
    /// same build are only there when nothing else is: `has_own` says that the C code already gives one.
    pub(crate) fn symbols_for(&self, name: &str, path: &str, has_own: bool) -> Vec<OtherPlace> {
        let mut found: Vec<_> = self.symbols(name, true).collect();
        // Those that come second are only there when there is no other one.
        let headers = self.macros().headers();
        let is_first = |place: &OtherPlace| !headers.is_second(self.other_name(*place).0);
        if !headers.second().is_empty() && (has_own || found.iter().any(is_first)) {
            found.retain(is_first);
        }
        let is_together = |place: &OtherPlace| self.can_meet(path, self.other_name(*place).0);
        if has_own || found.len() > 1 && found.iter().any(is_together) {
            found.retain(is_together);
        }
        found
    }

    fn can_meet(&self, one: &str, other: &str) -> bool {
        !self.are_paths_apart(one, other) && !are_for_others(one, other)
    }

    /// Where the C code has the thing of another language: the function that some assembly calls. When it is a definition,
    /// where else it is defined. For the text of a device, see [`Self::given_texts`].
    ///
    /// `path` is the file of the name: it can have changed since it was given.
    pub fn links_from(&self, path: &str, one: &OtherName) -> Links {
        let mut list = Vec::new();
        let mut elsewhere = Vec::new();
        if one.kind == OtherKind::Symbol {
            list = self.shared(&one.name);
            let is_together = |place: &Place| self.can_meet(path, self.file(place.file).path());
            let has_own = list.iter().any(is_together);
            elsewhere = self.symbols_for(&one.name, path, has_own);
            let has_other = elsewhere
                .iter()
                .any(|other| self.can_meet(path, self.other_name(*other).0));
            if has_own || has_other {
                list.retain(is_together);
            }
        }
        elsewhere.retain(|&other| {
            let (other_path, other) = self.other_name(other);
            (other_path, other.start) != (path, one.start)
        });
        let list: Vec<Link> = list
            .into_iter()
            .map(|place| Link {
                place,
                condition: self.condition(place).into_owned(),
            })
            .collect();
        let kind = match (list.len() + elsewhere.len(), &list[..]) {
            (0, _) => LinkKind::Outside,
            (
                1,
                []
                | [
                    Link {
                        condition: Condition::Always,
                        ..
                    },
                ],
            ) => LinkKind::Certain,
            _ => LinkKind::DependsOnBuild,
        };
        Links {
            kind,
            list,
            elsewhere,
            declared: Vec::new(),
            is_given: false,
        }
    }

    /// The functions and the variables with this name that the other files of a program can use, where they are defined.
    pub fn shared(&self, name: &str) -> Vec<Place> {
        let places = self
            .find_name(name)
            .map_or(&[][..], |name| self.declared_as(name));
        let is_shared = |place: &Place| {
            let one = self.declared(*place);
            one.is_symbol() && !one.is_static() && one.is_defined()
        };
        places.iter().copied().filter(is_shared).collect()
    }

    /// The texts that a file gives to a field or to a macro: each one with the field, and its offset.
    pub fn texts_given_by(
        &self,
        file: FileId,
    ) -> impl Iterator<Item = (&str, Option<NameId>, u32)> {
        let texts = self.file(file).texts.iter();
        texts.map(|one| (self.name(one.text), one.field, one.start))
    }

    /// Where the C code gives a text to a field with this name, or to a macro: each file with an offset.
    pub fn given_texts(&self, text: &str, field: &str) -> Vec<(FileId, u32)> {
        let (text, field) = (self.find_name(text), self.find_name(field));
        let Some(text) = text else {
            return Vec::new();
        };
        let files = self.files().flat_map(|id| {
            let list = self.file(id).texts.iter();
            let same = list
                .filter(move |one| one.text == text && (one.field.is_none() || one.field == field));
            same.map(move |one| (id, one.start))
        });
        files.collect()
    }
}

impl File {
    /// The text that is given to a field, or to a macro, at an offset. With the name of the field.
    pub fn given_text_at<'p>(
        &self,
        project: &'p Project,
        offset: usize,
    ) -> Option<(&'p str, Option<&'p str>)> {
        let before = self
            .texts
            .partition_point(|one| one.start as usize <= offset);
        let one = self.texts[..before].last()?;
        let text = project.name(one.text);
        let is_inside = offset <= one.start as usize + text.len();
        is_inside.then(|| (text, one.field.map(|field| project.name(field))))
    }
}

/// `arch/x86/lib/a.S` never calls something of `arch/arm`. Kbuild says it too, but not for all the files.
fn are_for_others(one: &str, other: &str) -> bool {
    let processor = |path: &str| {
        let rest = path.strip_prefix("arch/")?;
        rest.split_once('/').map(|(name, _)| name.to_owned())
    };
    let (one, other) = (processor(one), processor(other));
    one.is_some() && other.is_some() && one != other
}
