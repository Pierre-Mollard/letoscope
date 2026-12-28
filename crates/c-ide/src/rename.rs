//! Gives another name to a thing, on all the `#if` sides.
//!
//! A wrong renaming damages the code, so it proves itself. The new name must not be written where it goes, so that it can't
//! mean something else there. And each file is read again after the change: it must declare and use the same things as
//! before.

use std::ops::Range;
use std::sync::Arc;

use c_linker::{FileId, Kind, Place, Project};
use c_parser::{CFile, DirectiveKind, Directives, Source, Token, TokenKind};

use crate::Code;
use crate::field::word_around;
use crate::uses::{Search, uses};

/// A renaming that is ready to look at each file.
pub struct Renaming<'p> {
    code: Code<'p>,
    search: Search<'p>,
    new: String,
    what: What,
    is_only_field: bool,
}

/// What is renamed: it says where the new name can be in the way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    /// Only this function has it, from its first word to its last brace.
    Local(FileId, usize, usize),
    Field,
    Macro,
    Other,
}

/// What changes in a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Renamed {
    pub path: String,
    /// The places of the old name, in order.
    pub places: Vec<Range<usize>>,
    /// Those that can be another thing with the same name. They are not in the other list.
    pub unsure: Vec<Range<usize>>,
}

/// The word that can be renamed at an offset, or why it can't be.
pub fn renamable(
    code: &Code,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Result<Range<usize>, String> {
    let word = word_around(text, offset).ok_or("there is no name here")?;
    let name = String::from_utf8_lossy(&text[word.clone()]).into_owned();
    if !is_name(&name) {
        return Err(format!("`{name}` is not a name"));
    }
    let Some(search) = uses(code, path, text, offset) else {
        return Err(format!("nothing says what `{name}` is"));
    };
    if search.name != name {
        return Err(format!("`{name}` is made by a macro"));
    }
    if name.starts_with("CONFIG_") {
        return Err(format!("`{name}` comes from Kconfig"));
    }
    if !search.is_declared() {
        return Err(format!("`{name}` is not declared in this project"));
    }
    if let Some(system) = code
        .system
        .and_then(|system| Some((system, system.project.find_name(&name)?)))
    {
        // `_GNU_SOURCE` changes what the headers of the system give, and `strcat` is declared again.
        let is_macro = search.kinds(code.project).contains(&Kind::Macro);
        let (system, name_there) = system;
        let is_there = !system.project.declared_as(name_there).is_empty();
        if is_macro || (is_there && !search.is_static(code.project)) {
            return Err(format!("the headers of the system also use `{name}`"));
        }
    }
    Ok(word)
}

/// The errors are sentences for the user.
pub fn rename<'p>(
    code: &Code<'p>,
    path: &str,
    text: &[u8],
    offset: usize,
    new: &str,
) -> Result<Renaming<'p>, String> {
    let word = renamable(code, path, text, offset)?;
    if !is_name(new) {
        return Err(format!("`{new}` can't be a name in C"));
    }
    if *new.as_bytes() == text[word.clone()] {
        return Err("it is already its name".into());
    }
    let mut search = uses(code, path, text, offset).ok_or("nothing says what this name is")?;
    search.join();
    let project = code.project;
    let what = if search.is_field() {
        What::Field
    } else if search.is_local() {
        let file = project
            .find_file(path)
            .ok_or("this file is not in the project")?;
        let mut places = project.places(file).map(|place| project.declared(place));
        let around = places.find(|one| one.range().contains(&word.start));
        let range = around.map_or(0..text.len(), |one| one.range());
        What::Local(file, range.start, range.end)
    } else if search.kinds(project).contains(&Kind::Macro) {
        What::Macro
    } else {
        What::Other
    };
    let renaming = Renaming {
        code: *code,
        is_only_field: search.is_only_field(),
        search,
        new: new.to_owned(),
        what,
    };
    renaming.check_project()?;
    Ok(renaming)
}

/// Whether a word can be the name of something.
fn is_name(word: &str) -> bool {
    let source = Source::new(word.as_bytes());
    let tokens = source.tokens();
    let [token] = &tokens[..] else {
        return false;
    };
    token.kind == TokenKind::Word && !c_parser::is_keyword(word)
}

impl Renaming<'_> {
    /// The number of files to look at.
    pub fn count(&self) -> usize {
        self.search.count()
    }

    fn at(&self, file: FileId, start: usize) -> String {
        let project = self.code.project;
        let path = project.file(file).path();
        let line = (self.code.read)(path).map(|text| {
            text[..start.min(text.len())]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count()
                + 1
        });
        line.map_or_else(|| path.to_owned(), |line| format!("{path}:{line}"))
    }

    /// Two functions of a program can't have the same name, even if no file sees both.
    fn check_project(&self) -> Result<(), String> {
        let project = self.code.project;
        if self.what != What::Other || self.search.is_static(project) {
            return Ok(());
        }
        let declared = project
            .find_name(&self.new)
            .map_or(&[][..], |name| project.declared_as(name));
        let is_shared = |place: &&Place| {
            let one = project.declared(**place);
            matches!(one.kind, Kind::Function | Kind::Variable) && !one.is_static()
        };
        match declared.iter().find(is_shared) {
            Some(place) => {
                let start = project.declared(*place).start();
                Err(format!(
                    "`{}` already exists: {}",
                    self.new,
                    self.at(place.file, start)
                ))
            }
            None => Ok(()),
        }
    }

    /// The places of one file.
    pub fn in_file(&self, number: usize) -> Result<Renamed, String> {
        let (path, found) = self.search.in_file(number);
        let left = self.search.left_in(number, &found.list);
        let project = self.code.project;
        let list: Vec<_> = found
            .list
            .into_iter()
            .filter(|one| one.through.is_none())
            .collect();
        if list.is_empty() && found.unknown == 0 && left.is_empty() {
            return Ok(Renamed::default());
        }
        let file = project.find_file(path).ok_or("a file has disappeared")?;
        let text = (self.code.read)(path).ok_or_else(|| format!("{path} can't be read"))?;
        let old = &self.search.name;
        if let Some(one) = list
            .iter()
            .find(|one| text.get(one.word.clone()) != Some(old.as_bytes()))
        {
            let place = self.at(file, one.word.start);
            return Err(format!("a macro makes `{old}` from another word: {place}"));
        }
        let words = |is_sure: bool| {
            let list = list.iter().filter(move |one| one.is_sure == is_sure);
            list.map(|one| one.word.clone()).collect::<Vec<_>>()
        };
        let (mut places, mut unsure) = (words(true), words(false));
        unsure.extend(left);
        if !matches!(self.what, What::Local(..)) {
            let mut hidden = self.in_macros(&text);
            hidden.retain(|place| !places.contains(place));
            // No other structure has a field with this name.
            if self.is_only_field {
                places.extend(hidden);
                places.sort_by_key(|place| place.start);
                unsure.retain(|place| !places.contains(place));
            } else {
                unsure.extend(hidden);
            }
        }
        unsure.sort_by_key(|place| place.start);
        unsure.dedup();
        self.check_file(file, &text, &places)?;
        Ok(Renamed {
            path: path.to_owned(),
            places,
            unsure,
        })
    }

    /// The words in the definitions of macros that can be the old name. Nothing says what `a` is in `a->size`, or that
    /// `#define KIND config` is for `struct KIND`.
    fn in_macros(&self, text: &[u8]) -> Vec<Range<usize>> {
        let source = Source::new(text);
        let tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let old = self.search.name.as_bytes();
        let mut found = Vec::new();
        for directive in &directives.list {
            let DirectiveKind::Define(defined) = &directive.kind else {
                continue;
            };
            let mut parameters = defined.parameters.iter().flatten();
            let is_parameter = parameters.any(|one| *source.text(one) == *old);
            if is_parameter {
                continue;
            }
            let mut is_access = false;
            for token in &tokens[defined.body.clone()] {
                if !token.kind.is_significant() {
                    continue;
                }
                let word = source.text(token);
                if *word == *old && is_access == (self.what == What::Field) {
                    found.push(token.start()..token.end());
                }
                is_access = matches!(&*word, b"." | b"->");
            }
        }
        found
    }

    /// The new name must be free in this file, and the file must still say the same thing.
    fn check_file(&self, file: FileId, text: &[u8], places: &[Range<usize>]) -> Result<(), String> {
        let project = self.code.project;
        let source = Source::new(text);
        let tokens = source.tokens();
        let words: Vec<&Token> = tokens
            .iter()
            .filter(|token| token.kind.is_significant())
            .collect();
        let range = match self.what {
            What::Local(_, start, end) => start..end,
            _ => 0..text.len(),
        };
        let is_after_access =
            |at: usize| at > 0 && matches!(&*source.text(words[at - 1]), b"." | b"->");
        for (at, token) in words.iter().enumerate() {
            let is_new =
                token.kind == TokenKind::Word && *source.text(token) == *self.new.as_bytes();
            if !is_new || !range.contains(&token.start()) {
                continue;
            }
            // A field and a variable with the same name live together, but a macro replaces both.
            let is_in_the_way = match self.what {
                What::Field => is_after_access(at),
                What::Macro => true,
                _ => !is_after_access(at),
            };
            if is_in_the_way {
                let place = self.at(file, token.start());
                return Err(format!("`{}` is already used: {place}", self.new));
            }
        }
        // What the headers of this file declare, without being used here.
        let declared = project
            .find_name(&self.new)
            .map_or(&[][..], |name| project.declared_as(name));
        let is_in_the_way = |place: &&Place| {
            let kind = project.declared(**place).kind;
            let can_be = kind == Kind::Macro || matches!(self.what, What::Macro | What::Other);
            can_be && place.file != file && project.sees(file, place.file)
        };
        if let Some(place) = declared.iter().find(is_in_the_way) {
            let place = self.at(place.file, project.declared(*place).start());
            return Err(format!("`{}` already exists: {place}", self.new));
        }
        self.check_same(project, file, text, places)
    }

    /// Reads the file before and after.
    fn check_same(
        &self,
        project: &Project,
        file: FileId,
        text: &[u8],
        places: &[Range<usize>],
    ) -> Result<(), String> {
        // The macros of the project still have the old name.
        if self.what == What::Macro {
            return Ok(());
        }
        let path = project.file(file).path();
        let mut new = Vec::with_capacity(text.len() + 16 * places.len());
        let mut last = 0;
        for place in places {
            new.extend_from_slice(&text[last..place.start]);
            new.extend_from_slice(self.new.as_bytes());
            last = place.end;
        }
        new.extend_from_slice(&text[last..]);
        let macros = project.macros();
        let summary = |bytes: &[u8]| {
            let source = Source::of_file(path, bytes);
            let file = CFile::read_with(&source, path, macros);
            let name = |token: &Token| {
                let text = String::from_utf8_lossy(&source.text(token)).into_owned();
                if text == self.new {
                    self.search.name.clone()
                } else {
                    text
                }
            };
            let declared = file.declarations.list.iter();
            let declared =
                declared.map(|one| (format!("{:?}", one.kind), one.name.as_ref().map(name)));
            let used = file
                .uses
                .list
                .iter()
                .map(|one| (format!("{:?}", one.kind), Some(name(&one.name))));
            let mut all: Vec<_> = declared.chain(used).collect();
            all.sort();
            all
        };
        if summary(text) == summary(&new) {
            return Ok(());
        }
        Err(format!("{path} would not mean the same thing any more"))
    }

    /// To write it again later.
    pub fn new_name(&self) -> &str {
        &self.new
    }
}

/// The text of a file after the change.
pub fn renamed_text(text: &Arc<[u8]>, renamed: &Renamed, new: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut last = 0;
    for place in &renamed.places {
        out.extend_from_slice(&text[last..place.start]);
        out.extend_from_slice(new.as_bytes());
        last = place.end;
    }
    out.extend_from_slice(&text[last..]);
    out
}
