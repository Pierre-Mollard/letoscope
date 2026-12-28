//! The fields of the structures: which one is `b` in `a->b`.

use std::ops::Range;
use std::sync::Arc;

use c_parser::FieldOf;

use crate::Code;
use crate::definition::{Definitions, Sure, of_field};
use crate::known::Known;
use c_linker::types::{FieldPlace, FileTypes, Follower, Spot};
use c_linker::words::word_around;

/// When the type of `a` is unknown, the structures that have a field `b` are only shown when they are in fewer files than
/// this.
const MOST_GUESSED: usize = 20;

/// The field whose name is at a place.
#[derive(Debug)]
pub struct FieldAt {
    pub name: String,
    pub word: Range<usize>,
    /// Where it is declared. Several when each side of an `#if` does it.
    pub places: Vec<(FieldPlace, Sure)>,
    /// The type is not known: these are all the fields with this name.
    pub is_guess: bool,
}

/// Whether there is a `.` or a `->` before the word at an offset.
pub fn is_after_access(code: &[u8], offset: usize) -> bool {
    let Some(word) = word_around(code, offset) else {
        return false;
    };
    let before = code[..word.start].trim_ascii_end();
    before.ends_with(b"->") || before.ends_with(b".") && !before.ends_with(b"..")
}

impl FieldAt {
    /// `code` is the text of the file, as the project knows it.
    pub fn find(known: &Known, file: Spot, code: &[u8], offset: usize) -> Option<Self> {
        let word = word_around(code, offset)?;
        let name = String::from_utf8_lossy(&code[word.clone()]).into_owned();
        let own = Arc::new(FileTypes::read(known.project_of(file), file.file, code));
        let follower = Follower::new(known, Some((file, own.clone())));
        let uses = own.types.fields.iter();
        let uses: Vec<_> = uses
            .filter(|used| used.name.start() == word.start)
            .collect();
        let mut places = Vec::new();
        for used in &uses {
            for (place, sure) in follower.fields(file, &name, &used.of) {
                if !places.iter().any(|(other, _)| *other == place) {
                    places.push((place, sure));
                }
            }
        }
        if places.is_empty() {
            let same = own.same_field(word.start, &name).into_iter();
            places = same
                .map(|at| (FieldPlace { file, at }, Sure::Certain))
                .collect();
        }
        let is_field = uses.iter().any(|used| matches!(used.of, FieldOf::Value(_)));
        let is_guess = places.is_empty() && is_field;
        if is_guess {
            places = with_name(known, &name);
        }
        (!places.is_empty()).then_some(Self {
            name,
            word,
            places,
            is_guess,
        })
    }
}

/// Each place of a file where a field is used, and what it is. To check many of them: the answers of
/// [`definition`](crate::definition()) are the same.
pub fn fields_of_file(
    code: &Code,
    path: &str,
    text: &[u8],
) -> Option<Vec<(Range<usize>, Definitions)>> {
    let file = Spot::own(code.project.find_file(path)?);
    let known = Known::new(*code);
    let own = Arc::new(FileTypes::read(code.project, file.file, text));
    let follower = Follower::new(&known, Some((file, own.clone())));
    let fields = own.types.fields.iter().map(|used| {
        let word = used.name.start()..used.name.end();
        let name = String::from_utf8_lossy(&text[word.clone()]).into_owned();
        let places = follower.fields(file, &name, &used.of);
        let is_guess = false;
        let field = FieldAt {
            name,
            word,
            places,
            is_guess,
        };
        (field.word.clone(), of_field(&known, field))
    });
    Some(fields.collect())
}

/// All the fields with this name, when they are not too many.
fn with_name(known: &Known, name: &str) -> Vec<(FieldPlace, Sure)> {
    let project = known.code.project;
    let files = project.find_name(name).map(|name| project.with_field(name));
    let files = files
        .filter(|files| files.len() <= MOST_GUESSED)
        .unwrap_or_default();
    let places = files.iter().flat_map(|&file| {
        let file = Spot::own(file);
        let types = known.file(file);
        let structures = types.iter().flat_map(|types| &types.types.structures);
        let fields = structures.flat_map(|one| &one.fields);
        let fields = fields.filter(|field| field.name.as_deref() == Some(name));
        let places = fields.map(|field| (FieldPlace { file, at: field.at }, Sure::CantTell));
        places.collect::<Vec<_>>()
    });
    places.collect()
}
