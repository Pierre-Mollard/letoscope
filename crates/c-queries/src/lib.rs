#![doc = include_str!("../README.md")]

pub mod files;
pub mod options;

mod about;
mod at;
mod attributes;
mod branch;
mod cache;
mod calls;
mod cases;
mod changed;
mod complete;
mod definition;
mod doc;
mod elsewhere;
mod error;
mod expand;
mod expected;
mod extract;
mod field;
mod format;
mod forms;
mod given;
mod highlight;
mod hints;
mod hover;
mod include;
mod kind;
mod known;
mod lens;
mod local;
mod matching;
mod measure;
mod moving;
mod named;
mod names;
mod outline;
mod pair;
mod parameters;
mod partner;
mod paths;
mod pointers;
mod reach;
mod rename;
mod rewrite;
mod search;
mod selected;
mod settle;
mod signature;
mod system;
mod text;
mod typing;
mod unused;
mod uses;
mod versions;
mod views;
mod ways;
mod written;

pub use about::{AboutPlace, PlaceKind, about_place};
pub use attributes::Meaning;
pub use branch::{FarBranch, far_branches};
pub use c_linker::pointers::{StoredFunction, StoredFunctions, StoredIn, StoredSearch};
pub use cache::Cache;
pub use calls::{
    Address, Call, Callable, CallerSearch, Calls, FileCalls, callables, callers, calls, users,
};
pub use cases::{AddedCases, missing_cases};
pub use changed::{
    Changed, FileVersions, How, Thing, Touched, Version, forgotten, names_left, touched,
};
pub use complete::{Proposal, ProposalKind, ProposalPlace, Proposals, complete};
pub use definition::{Definitions, Place, Sure, declaration, definition};
pub use doc::{Described, Doc};
pub use elsewhere::{declaration_of, definition_from, uses_from};
pub use error::{
    Commit, Diagnostic, DiagnosticKind, Fix, diagnostics, diagnostics_since, useless_in_header,
};
pub use expand::{MacroSteps, Step, macro_steps};
pub use extract::{Extracted, extract_function, extract_variable};
pub use field::fields_of_file;
pub use format::{NotFormatted, STYLE_FILES, Style, apply, format, format_file, style};
pub use forms::Form;
pub use given::{IncludeUses, uses_of_include};
pub use highlight::{Access, Highlight, highlights};
pub use hints::{ParameterName, parameter_names, types_of_auto};
pub use hover::{Hover, Shown, hover};
pub use include::AddedInclude;
pub use kind::type_definition;
pub use lens::{Defined, functions};
pub use measure::{FieldAt, Layout, Measured, Size, Why};
pub use moving::{Changes, Meanings, Moved, differences, meanings, movable, move_function};
pub use named::{
    FileLinks, Named, NamedField, SharedNames, fields_named, file_links, files_with_field, named,
    needed_by,
};
pub use outline::{Symbol, SymbolKind, outline};
pub use pair::{MissingHalf, missing_half};
pub use parameters::{AddedParameter, ChangedLists, ParameterChange, changed_parameters};
pub use partner::partners;
pub use paths::{Path, PathStep, Paths, Threads, paths};
pub use pointers::{PointerCalls, PointerSearch, as_definitions, stored, with_same_name};
pub use reach::{FileReach, Left, ReachSearch, left_of, reach, unused};
pub use rename::{Renamed, Renaming, renamable, rename, renamed_text};
pub use rewrite::{Rewrite, rewrites};
pub use search::{FoundName, Match, NameSearch, search};
pub use selected::{Needs, left_out, needs};
pub use settle::{Settled, Settling, settle, tested_macro};
pub use signature::{Signature, signatures};
pub use system::System;
pub use typing::{HalfWritten, Written, written};
pub use unused::{Deleted, Unused, delete, unused_without};
pub use uses::{FileUses, Search, Use, uses, uses_of_name};
pub use versions::{OneVersion, Versions, versions};
pub use views::{Fold, FoldKind, NameKind, NameMarks, SeenName, around, folds, includes, kinds};

use std::sync::Arc;

use c_linker::{FileId, GivenBuild, Project};

pub use c_linker::types::Read;
use c_linker::types::Typed;
pub use c_linker::words::{word_around, words};

/// The code that the questions are about.
#[derive(Clone, Copy)]
pub struct Code<'p> {
    pub project: &'p Project,
    /// The headers of the system, when they are known.
    pub system: Option<System<'p>>,
    pub read: Read<'p>,
    /// The build that the user looks at. Without it, all of them are there.
    pub build: Option<&'p Arc<GivenBuild>>,
    /// What the last questions about this project have read. Without it, each question reads it again.
    pub cache: Option<&'p Cache>,
}

/// The files to read again before a question about a place, when a macro that they contain has changed: its own file, then
/// those that contain the same word.
pub fn needed(project: &Project, path: &str, text: &[u8], offset: usize) -> Vec<FileId> {
    let own = project.find_file(path);
    let own = own.filter(|own| project.old_files().any(|old| old == *own));
    let word = word_around(text, offset);
    let word = word.map(|word| String::from_utf8_lossy(&text[word]));
    let others = word.map_or_else(Vec::new, |word| project.old_files_with(&word));
    let others = others.into_iter().filter(|file| Some(*file) != own);
    own.into_iter().chain(others).collect()
}

/// A file, and the code around it.
struct Around<'p> {
    code: Code<'p>,
    file: FileId,
    /// It is a header of the system: `code` is then the one of the system.
    is_system: bool,
}

impl<'p> Code<'p> {
    /// To follow the types.
    pub(crate) fn typed(&self) -> Typed<'p> {
        let system = self.system.map(|system| system.linked());
        let kept = self.cache.map(|cache| &cache.types);
        Typed::new(self.project, system, self.read, kept)
    }

    /// Whether a file is one of those that are read, or a header of the system that the project needs.
    pub fn has_file(&self, path: &str) -> bool {
        self.around(path).is_some()
    }

    fn around(&self, path: &str) -> Option<Around<'p>> {
        let own = |code: Self, is_system| {
            let file = code.project.find_file(path)?;
            Some(Around {
                code,
                file,
                is_system,
            })
        };
        own(*self, false).or_else(|| {
            let project = self.system?.project;
            // The files don't have the same numbers there.
            let cache = None;
            own(
                Self {
                    project,
                    cache,
                    ..*self
                },
                true,
            )
        })
    }
}
