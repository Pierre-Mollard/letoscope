//! The search of a name in the whole project, by some of its letters.

use std::cmp::Ordering;
use std::ops::Range;

use c_linker::types::Spot;
use c_linker::{Kind, NameId, Place, Project};

use crate::Code;
use crate::definition::shown_condition;
use crate::known::Known;
use crate::matching::Typed;
use crate::outline::SymbolKind;

/// The number of names that are compared together.
const PART: usize = 100_000;

/// The same name can be defined in thousands of files, such as `main`: the other names must have a place too.
const MOST_PLACES: usize = 100;

/// How much a field counts, beside the other kinds.
const FIELD: f32 = 0.7;

/// The same for what is only in a file that a build made, or in a library that the project doesn't keep.
const SECOND: f32 = 0.6;

/// The names of the fields that are looked for, for each search.
const MOST_FIELDS: usize = 40;

/// A search that is cut into parts, so that several threads can share it.
pub struct NameSearch<'p> {
    code: Code<'p>,
    project: &'p Project,
    typed: Typed,
}

/// Something that the project defines, or only declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundName {
    pub name: String,
    pub kind: SymbolKind,
    /// From the folder of the project.
    pub path: String,
    /// The offsets of the name, in bytes.
    pub word: Range<usize>,
    /// The structure of a field.
    pub inside: Option<String>,
    /// When it is compiled, if it isn't always.
    pub when: Option<String>,
}

/// A name, and how well it is the right one.
#[derive(Clone, Copy, Debug)]
pub struct Match {
    name: NameId,
    score: f32,
    length: usize,
}

/// `typed` are some letters of the name: `mli` finds `mutex_lock_io`.
pub fn search<'p>(code: &Code<'p>, typed: &str) -> NameSearch<'p> {
    NameSearch {
        code: *code,
        project: code.project,
        typed: Typed::new(typed.trim()),
    }
}

/// What the user looks for the most often.
fn weight(kind: Kind) -> f32 {
    match kind {
        Kind::Function | Kind::Typedef | Kind::Struct | Kind::Union | Kind::Enum => 1.0,
        Kind::Variable => 0.9,
        Kind::Macro | Kind::EnumValue => 0.8,
    }
}

impl Match {
    /// The best one first.
    fn compare(&self, other: &Self) -> Ordering {
        let by_score = other.score.total_cmp(&self.score);
        let by_length = self.length.cmp(&other.length);
        by_score.then(by_length).then(self.name.cmp(&other.name))
    }
}

/// Keeps the best ones, in order.
fn keep_best(found: &mut Vec<Match>, most: usize) {
    if found.len() > most {
        found.select_nth_unstable_by(most, Match::compare);
        found.truncate(most);
    }
    found.sort_unstable_by(Match::compare);
}

impl NameSearch<'_> {
    pub fn parts(&self) -> usize {
        if self.typed.is_empty() {
            return 0;
        }
        self.project.count_names().div_ceil(PART)
    }

    /// The best names of a part, `most` of them.
    pub fn in_part(&self, number: usize, most: usize) -> Vec<Match> {
        let names = self.project.names_from(number * PART).take(PART);
        let found = names.filter_map(|(id, name)| {
            let places = self.project.declared_as(id);
            // Many names are only used, or are the ones of a local variable.
            let is_field = places.is_empty();
            if is_field && self.project.with_field(id).is_empty() {
                return None;
            }
            let quality = self.typed.quality(name)?;
            let kinds = places.iter().take(MOST_PLACES);
            let kinds = kinds.map(|&place| {
                let of_file = match self.project.is_second(place.file) {
                    true => SECOND,
                    false => 1.0,
                };
                of_file * weight(self.project.declared(place).kind)
            });
            let is_all = if name == self.typed.text() { 2.0 } else { 1.0 };
            Some(Match {
                name: id,
                score: is_all * quality * kinds.fold(if is_field { FIELD } else { 0.0 }, f32::max),
                length: name.len(),
            })
        });
        let mut found: Vec<Match> = found.collect();
        keep_best(&mut found, most);
        found
    }

    /// What the best names of all the parts are, up to `most` places.
    pub fn best(&self, found: impl IntoIterator<Item = Vec<Match>>, most: usize) -> Vec<FoundName> {
        let mut found: Vec<Match> = found.into_iter().flatten().collect();
        keep_best(&mut found, most);
        let known = Known::new(self.code);
        // Their files have to be read.
        let mut fields_left = MOST_FIELDS;
        let places = found.iter().flat_map(|one| {
            let own = self.places(one.name).map(|place| self.found(place));
            let mut own: Vec<FoundName> = own.collect();
            if fields_left > 0 && !self.project.with_field(one.name).is_empty() {
                fields_left -= 1;
                own.extend(self.fields(&known, one.name));
            }
            own
        });
        places.take(most).collect()
    }

    /// Where the structures have a field with this name.
    fn fields(&self, known: &Known, name: NameId) -> Vec<FoundName> {
        const MOST_FILES: usize = 8;
        let text = self.project.name(name);
        let files = self.project.with_field(name).iter().take(MOST_FILES);
        let mut found = Vec::new();
        for &file in files {
            let spot = Spot::own(file);
            let types = known.file(spot);
            let structures = types.iter().flat_map(|types| &types.types.structures);
            for field in structures.flat_map(|one| &one.fields) {
                if field.name.as_deref() != Some(text) {
                    continue;
                }
                found.push(FoundName {
                    name: text.to_owned(),
                    kind: SymbolKind::Field,
                    path: self.project.file(file).path().to_owned(),
                    word: field.at..field.at + text.len(),
                    inside: types
                        .as_ref()
                        .and_then(|types| types.structure_of(field.at)),
                    when: shown_condition(self.project.condition_at(file, field.at)),
                });
            }
        }
        found.dedup_by_key(|one| one.word.start);
        found
    }

    fn found(&self, place: Place) -> FoundName {
        let declared = self.project.declared(place);
        FoundName {
            name: self.project.name(declared.name()).to_owned(),
            kind: declared.kind.into(),
            path: self.project.file(place.file).path().to_owned(),
            word: declared.word(),
            inside: None,
            when: shown_condition(&self.project.condition(place)),
        }
    }

    /// Where a name is defined, or else where it is declared.
    fn places(&self, name: NameId) -> impl Iterator<Item = Place> {
        let all = self.project.declared_as(name);
        let is_defined = |place: &&Place| self.project.declared(**place).is_defined();
        let mut places: Vec<Place> = all.iter().filter(is_defined).copied().collect();
        if places.is_empty() {
            places = all.to_vec();
        }
        // The sides of an `#if` inside a declaration can give the same word several times.
        places.dedup_by_key(|place| (place.file, self.project.declared(*place).word().start));
        places.into_iter().take(MOST_PLACES)
    }
}
