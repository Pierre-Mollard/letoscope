//! What the linker keeps of a file: its names and their places, but not its text.

use c_parser::{Saved, saved_enum, saved_struct};
use std::hash::{Hash, Hasher};
use std::ops::Range;

use c_parser::{
    CFile, Candidates, Condition, DeclarationKind, Directive, DirectiveKind, Include, IncludedPath,
    Includes, Macro, Macros, Source, Token, TokenKind, UseKind,
};

use crate::condition::{ConditionId, Conditions};
use crate::fields;
use crate::logic::BUILD;
use crate::names::{NameId, Names};

/// Something that has a name. `struct a` and a function `a` don't have the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Function,
    Variable,
    Macro,
    Typedef,
    Struct,
    Union,
    Enum,
    EnumValue,
}

/// A definition or a declaration, in a file.
#[derive(Clone, Debug)]
pub struct Declared {
    pub(crate) name: NameId,
    pub kind: Kind,
    flags: u8,
    /// The length of the word that gives the name.
    length: u16,
    start: u32,
    range: (u32, u32),
    pub(crate) condition: ConditionId,
    pub(crate) alias: Option<NameId>,
    /// For a macro, the same number means the same parameters and the same value.
    pub(crate) value: u32,
}

/// A name used in a file.
#[derive(Clone, Debug)]
pub struct Used {
    pub(crate) name: NameId,
    pub kind: UseKind,
    flags: u8,
    length: u16,
    start: u32,
}

/// A text that is given to a field, `.compatible = "a"`, or to a macro outside of the functions.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GivenText {
    pub field: Option<NameId>,
    /// Without its quotes.
    pub text: NameId,
    /// The offset of its first letter.
    pub start: u32,
}

/// An `#include` line.
#[derive(Clone, Debug)]
pub(crate) struct Included {
    pub condition: ConditionId,
    pub possible: Candidates,
}

/// A header that is not in the project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Missing {
    /// It comes with the compiler or the system.
    System,
    /// Usually, the build makes it.
    Other,
}

/// Says whether two texts are the same, without keeping them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextHash(u64);

impl TextHash {
    pub fn new(text: &[u8]) -> Self {
        // Both halves of the product depend on all the bits.
        let add = |hash: u64, word: u64| {
            let product = u128::from(hash ^ word ^ 0x9e37_79b9_7f4a_7c15) * 0xa076_1d64_78bd_642f;
            (product as u64) ^ ((product >> 64) as u64)
        };
        let (words, rest) = text.as_chunks::<8>();
        let words = words.iter().map(|word| u64::from_le_bytes(*word));
        let mut last = [0; 8];
        last[..rest.len()].copy_from_slice(rest);
        let end = [u64::from_le_bytes(last), text.len() as u64];
        Self(words.chain(end).fold(0, add))
    }
}

/// As the name of a file.
impl std::fmt::Display for TextHash {
    fn fmt(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(out, "{:016x}", self.0)
    }
}

/// One file of a project.
#[derive(Debug)]
pub struct File {
    pub(crate) text: TextHash,
    pub(crate) includes: Includes,
    /// In the same order.
    pub(crate) included: Vec<Included>,
    /// The other `#include` lines: a macro gives the name of the header.
    computed: Vec<(u32, Box<str>)>,
    /// Including it a second time does nothing.
    pub(crate) is_guarded: bool,
    /// Whether something can ask to read it again: `#if !defined(A_H) || defined(READ_AGAIN)`, or
    /// no guard.
    pub(crate) can_be_read_again: bool,
    /// Whether including it does something even when none of its names are used, because of a
    /// `#pragma`.
    pub(crate) acts_alone: bool,
    /// In the order of the file.
    pub(crate) declared: Vec<Declared>,
    /// In the order of the file.
    pub(crate) uses: Vec<Used>,
    /// Each name that it uses, once. It is only there until it is in its project.
    pub(crate) used_names: Vec<NameId>,
    /// The functions and values stored in a field: the field, and the number of the use.
    pub(crate) stored: Vec<(NameId, u32)>,
    /// In the order of the file.
    pub(crate) texts: Vec<GivenText>,
    /// The fields that it uses, once each.
    pub(crate) fields: Vec<NameId>,
    /// The fields of its structures, once each.
    pub(crate) own_fields: Vec<NameId>,
    /// The other words written in it, once each: a macro can have the name of any of them.
    pub(crate) other_words: Vec<NameId>,
    /// The macros removed by `#undef`, and where.
    pub(crate) undefined: Vec<(NameId, u32)>,
    /// From each offset to the next one, the condition of the code.
    pub(crate) zones: Vec<(u32, ConditionId)>,
}

/// What is read in a file, before it joins its project.
#[derive(Debug)]
pub struct FileContent {
    pub(crate) file: File,
    pub(crate) names: Names,
    pub(crate) conditions: Conditions,
}

const DEFINED: u8 = 1;
const STATIC: u8 = 2;
const WEAK: u8 = 4;
const WITH_PARAMETERS: u8 = 8;
const SAME_NAME: u8 = 16;
const FROM_BUILD: u8 = 32;
const LOCAL: u8 = 1;
const IN_MACRO: u8 = 2;
const TEST: u8 = 4;
const WHOLE_VALUE: u8 = 8;

impl Declared {
    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// False when it only announces something defined elsewhere.
    pub fn is_defined(&self) -> bool {
        self.has(DEFINED)
    }

    /// A function or a variable: what the linker of a program sees, when it isn't static.
    pub fn is_symbol(&self) -> bool {
        matches!(self.kind, Kind::Function | Kind::Variable)
    }

    pub fn is_static(&self) -> bool {
        self.has(STATIC)
    }

    pub fn is_weak(&self) -> bool {
        self.has(WEAK)
    }

    /// A macro that `./configure` defines or not, from a template such as `config.h.in`: its value
    /// is not known.
    pub fn is_from_build(&self) -> bool {
        self.has(FROM_BUILD)
    }

    /// Whether it is only another name for a function or a variable.
    pub fn is_alias(&self) -> bool {
        self.alias.is_some()
    }

    pub fn name(&self) -> NameId {
        self.name
    }

    pub(crate) fn alias(&self) -> Option<NameId> {
        self.alias
    }

    /// `#define a(b)`
    pub(crate) fn has_parameters(&self) -> bool {
        self.has(WITH_PARAMETERS)
    }

    /// `#define a a`: it is only there for `#ifdef a`, and the name means something else.
    pub(crate) fn is_same_name(&self) -> bool {
        self.has(SAME_NAME)
    }

    pub(crate) fn is_tag(&self) -> bool {
        matches!(self.kind, Kind::Struct | Kind::Union | Kind::Enum)
    }

    /// The offset of the name.
    pub fn start(&self) -> usize {
        self.start as usize
    }

    /// The offsets of the word that gives the name.
    pub fn word(&self) -> Range<usize> {
        self.start()..self.start() + usize::from(self.length)
    }

    /// The offsets of all of it.
    pub fn range(&self) -> Range<usize> {
        self.range.0 as usize..self.range.1 as usize
    }
}

impl Used {
    fn new(name: NameId, kind: UseKind, flags: u8, token: &Token) -> Self {
        Self {
            name,
            kind,
            flags,
            length: length(token),
            start: offset(token.start()),
        }
    }

    /// A local variable or a parameter: it is only there to call a function.
    pub fn is_local(&self) -> bool {
        self.flags & LOCAL != 0
    }

    pub fn name(&self) -> NameId {
        self.name
    }

    /// In an `#if`: only a macro matters, whatever it contains.
    pub fn is_test(&self) -> bool {
        self.flags & TEST != 0
    }

    /// In a `#define`.
    pub fn is_in_macro(&self) -> bool {
        self.flags & IN_MACRO != 0
    }

    /// It is all that a macro without parameters contains: `#define s_malloc zmalloc`.
    pub fn is_whole_value(&self) -> bool {
        self.flags & WHOLE_VALUE != 0
    }

    pub fn start(&self) -> usize {
        self.start as usize
    }

    /// The offsets of the word that gives the name.
    pub fn word(&self) -> Range<usize> {
        self.start()..self.start() + usize::from(self.length)
    }
}

impl File {
    /// From the folder of the project.
    pub fn path(&self) -> &str {
        &self.includes.path
    }

    pub fn declared(&self) -> &[Declared] {
        &self.declared
    }

    pub fn uses(&self) -> &[Used] {
        &self.uses
    }

    /// The values that are stored in fields: the name of the field, and the number of the use.
    pub(crate) fn stored(&self) -> impl Iterator<Item = (NameId, u32)> {
        self.stored.iter().copied()
    }

    /// The field where a use is stored, from its number.
    pub fn field_of(&self, used: u32) -> Option<NameId> {
        let at = self.stored.binary_search_by_key(&used, |&(_, used)| used);
        at.ok().map(|at| self.stored[at].0)
    }

    /// The macros that it defines or removes, as many times as it does it.
    pub(crate) fn changed_macros(&self) -> impl Iterator<Item = NameId> {
        let macros = self.declared.iter();
        let macros = macros.filter(|one| one.kind == Kind::Macro);
        let undefined = self.undefined.iter().map(|&(name, _)| name);
        macros.map(|one| one.name).chain(undefined)
    }

    /// Whether including it again changes nothing.
    pub fn does_nothing_twice(&self) -> bool {
        self.is_guarded && !self.can_be_read_again
    }

    /// Its `#include` lines.
    pub fn includes(&self) -> &[IncludedPath] {
        &self.includes.list
    }

    /// Its `#include` lines where a macro gives the name of the header: their offset, and the text
    /// in place of the name.
    pub fn computed_includes(&self) -> impl Iterator<Item = (usize, &str)> {
        let computed = self.computed.iter();
        computed.map(|(start, text)| (*start as usize, &**text))
    }

    /// `#include NAME`: the offset of each `#`, and the name of its macro.
    pub fn computed_names(&self) -> &[(usize, Box<str>)] {
        &self.includes.computed
    }

    /// Whether one of its headers can be the wrong one.
    pub(crate) fn has_doubt(&self) -> bool {
        let mut possible = self.included.iter().map(|included| &included.possible);
        possible.any(|possible| possible.can_be_missing && !possible.headers.is_empty())
    }

    /// What each `#include` can be, in order.
    pub(crate) fn set_possible(&mut self, possible: Vec<Candidates>) {
        for (one, possible) in self.included.iter_mut().zip(possible) {
            one.possible = possible;
        }
    }

    /// The condition of the code at an offset.
    pub(crate) fn condition_at(&self, offset: usize) -> ConditionId {
        let after = self
            .zones
            .partition_point(|&(start, _)| start as usize <= offset);
        after
            .checked_sub(1)
            .map_or(ConditionId::ALWAYS, |at| self.zones[at].1)
    }

    /// What it includes that is not in the project.
    fn all_missing(&self) -> impl Iterator<Item = &IncludedPath> {
        let includes = self.includes.list.iter().zip(&self.included);
        let missing = includes.filter(|(_, included)| included.possible.can_be_missing);
        missing.map(|(include, _)| include)
    }

    pub(crate) fn missing_from_system(&self) -> impl Iterator<Item = &IncludedPath> {
        self.all_missing()
            .filter(|include| include.is_from_system())
    }

    /// The system headers that it includes in all the builds, also when the project has one with this
    /// name.
    pub(crate) fn always_from_system(&self) -> impl Iterator<Item = &IncludedPath> {
        let includes = self.includes.list.iter().zip(&self.included);
        let always = includes.filter(|(include, included)| {
            included.condition == ConditionId::ALWAYS && include.is_from_system()
        });
        always.map(|(include, _)| include)
    }

    pub(crate) fn missing(&self) -> Option<Missing> {
        let missing = self.all_missing().map(|include| {
            if include.is_from_system() {
                Missing::System
            } else {
                Missing::Other
            }
        });
        let computed = self.computed.first().map(|_| Missing::Other);
        missing.chain(computed).max()
    }
}

impl FileContent {
    /// Reads a file of a project. The path starts from the same folder as those given to
    /// [`Macros::add`], and all the headers have to be there.
    pub fn read(path: &str, source: &Source, macros: &Macros) -> Self {
        let found = CFile::read_with(source, path, macros);
        let mut reader = Reader {
            source,
            found: &found,
            names: Names::default(),
            conditions: Conditions::default(),
        };
        let mut declared = reader.declarations();
        declared.extend(reader.macros());
        declared.sort_by_key(|one| one.start);
        let (uses, stored) = reader.uses();
        let used_names = distinct(uses.iter().map(|used| used.name));
        let used_fields = fields::used(source, &found.tokens).into_iter();
        let used_fields = distinct(used_fields.map(|field| reader.name(field, None)));
        let own_fields = fields::declared(source, &found).into_iter();
        let own_fields = distinct(own_fields.map(|field| reader.name(field, None)));
        let texts = fields::texts(source, &found).into_iter().map(|one| {
            let word = one.text.start() + 1..one.text.end() - 1;
            let text = String::from_utf8_lossy(&source.bytes()[word]);
            GivenText {
                field: one.field.map(|field| reader.name(field, None)),
                text: reader.names.add(&text),
                start: offset(one.text.start() + 1),
            }
        });
        let texts = texts.collect();
        let undefined = reader.undefined();
        let other_words = reader.other_words();
        let zones = reader.zones();
        let computed = reader.computed_includes();
        let acts_alone = reader.acts_alone();
        let can_be_read_again = !found.info.pragma_once && !has_simple_guard(source, &found);
        let possible = macros.headers().possible(&found.includes);
        let starts = found.includes.list.iter().map(|include| include.start);
        let included = starts.zip(possible).map(|(start, possible)| {
            let condition = found.directives.condition_at(start);
            Included {
                condition: reader.conditions.add(&condition),
                possible,
            }
        });
        let included = included.collect();
        let Reader {
            names, conditions, ..
        } = reader;
        let mut read = Self {
            file: File {
                text: TextHash::new(source.bytes()),
                includes: found.includes,
                included,
                computed,
                is_guarded: found.info.guard.is_some() || found.info.pragma_once,
                can_be_read_again,
                acts_alone,
                declared,
                uses,
                used_names,
                stored,
                texts,
                fields: used_fields,
                own_fields,
                other_words,
                undefined,
                zones,
            },
            names,
            conditions,
        };
        read.file.shrink();
        read
    }

    pub fn path(&self) -> &str {
        self.file.path()
    }
}

impl File {
    /// Gives back the memory that was only there to fill the lists: a big project has tens of thousands of files.
    fn shrink(&mut self) {
        self.includes.list.shrink_to_fit();
        self.included.shrink_to_fit();
        self.declared.shrink_to_fit();
        self.uses.shrink_to_fit();
        self.used_names.shrink_to_fit();
        self.stored.shrink_to_fit();
        self.texts.shrink_to_fit();
        self.fields.shrink_to_fit();
        self.own_fields.shrink_to_fit();
        self.other_words.shrink_to_fit();
        self.undefined.shrink_to_fit();
        self.zones.shrink_to_fit();
    }
}

/// Whether nothing but `#ifndef A_H` decides if a header is read again.
fn has_simple_guard(source: &Source, found: &CFile) -> bool {
    let mut directives = found.directives.list.iter();
    let guard = directives.find(|directive| match directive.kind {
        DirectiveKind::Branch(id) => found.directives.branch(id).guard.is_some(),
        _ => false,
    });
    guard.is_some_and(|guard| {
        let first = found
            .tokens
            .partition_point(|token| token.start() < guard.start);
        let tokens = found.tokens[first..].iter();
        let mut tokens = tokens.take_while(|token| token.start() < guard.end);
        !tokens.any(|token| *source.text(token) == *b"||")
    })
}

struct Reader<'r, 'a> {
    source: &'r Source<'a>,
    found: &'r CFile,
    names: Names,
    conditions: Conditions,
}

fn offset(offset: usize) -> u32 {
    offset.try_into().expect("the parser refuses larger files")
}

fn length(token: &Token) -> u16 {
    (token.end() - token.start()).try_into().unwrap_or(u16::MAX)
}

pub(crate) fn distinct(names: impl Iterator<Item = NameId>) -> Vec<NameId> {
    let mut names: Vec<_> = names.collect();
    names.sort();
    names.dedup();
    names
}

fn flags(all: &[(u8, bool)]) -> u8 {
    let set = all.iter().filter(|(_, is_set)| *is_set);
    set.fold(0, |flags, (flag, _)| flags | flag)
}

impl Reader<'_, '_> {
    fn name(&mut self, token: &Token, full: Option<&str>) -> NameId {
        match full {
            Some(full) => self.names.add(full),
            None => {
                let text = self.source.text(token);
                self.names.add(&String::from_utf8_lossy(&text))
            }
        }
    }

    fn declarations(&mut self) -> Vec<Declared> {
        let mut declared = Vec::with_capacity(self.found.declarations.list.len());
        for one in &self.found.declarations.list {
            let kind = match one.kind {
                DeclarationKind::Function => Kind::Function,
                DeclarationKind::Variable => Kind::Variable,
                DeclarationKind::Typedef => Kind::Typedef,
                DeclarationKind::Struct => Kind::Struct,
                DeclarationKind::Union => Kind::Union,
                DeclarationKind::Enum => Kind::Enum,
                DeclarationKind::EnumValue => Kind::EnumValue,
                // Its name is in the uses.
                DeclarationKind::MacroUse => continue,
            };
            let Some(word) = &one.name else {
                continue;
            };
            if self.is_unknown(word, one.full_name.as_deref()) {
                continue;
            }
            declared.push(Declared {
                name: self.name(word, one.full_name.as_deref()),
                kind,
                flags: flags(&[
                    (DEFINED, one.defined || one.alias.is_some()),
                    (STATIC, one.is_static),
                    (WEAK, one.is_weak),
                ]),
                length: length(word),
                start: offset(word.start()),
                range: (offset(one.range.start), offset(one.range.end)),
                condition: self.conditions.add(&one.condition),
                alias: one.alias.as_ref().map(|alias| self.names.add(alias)),
                value: 0,
            });
        }
        declared
    }

    fn macros(&mut self) -> Vec<Declared> {
        let mut declared = Vec::new();
        for directive in &self.found.directives.list {
            let written = match &directive.kind {
                DirectiveKind::Define(written) => written,
                DirectiveKind::BuildDefine(name) => {
                    declared.extend(self.build_define(directive, name));
                    continue;
                }
                _ => continue,
            };
            if self.is_unknown(&written.name, None) {
                continue;
            }
            let condition = self.found.directives.full_condition(directive.branch);
            declared.push(Declared {
                name: self.name(&written.name, None),
                kind: Kind::Macro,
                flags: flags(&[
                    (DEFINED, true),
                    (WITH_PARAMETERS, written.parameters.is_some()),
                    (SAME_NAME, self.is_same_name(written)),
                ]),
                length: length(&written.name),
                start: offset(written.name.start()),
                range: (offset(directive.start), offset(directive.end)),
                condition: self.conditions.add(&condition),
                alias: None,
                value: self.value(written),
            });
        }
        declared
    }

    /// `#undef HAVE_A` in a template: the build defines the macro, or doesn't. It is an option of
    /// the project, so the definition is there when this option is.
    fn build_define(&mut self, directive: &Directive, name: &Token) -> Option<Declared> {
        if self.is_unknown(name, None) {
            return None;
        }
        let around = self.found.directives.full_condition(directive.branch);
        let text = self.source.text(name);
        let option = format!("{BUILD}{}", String::from_utf8_lossy(&text));
        let condition = Condition::all([around, Condition::Defined(option)]);
        Some(Declared {
            name: self.name(name, None),
            kind: Kind::Macro,
            flags: DEFINED | FROM_BUILD,
            length: length(name),
            start: offset(name.start()),
            range: (offset(directive.start), offset(directive.end)),
            condition: self.conditions.add(&condition),
            alias: None,
            value: 0,
        })
    }

    /// Whether `./configure` gives a part of the name: `@prefix@malloc` in a template, or what a
    /// macro makes from it.
    fn is_unknown(&self, token: &Token, full: Option<&str>) -> bool {
        match full {
            Some(full) => full.contains('@'),
            None => self.source.is_template() && self.source.text(token).contains(&b'@'),
        }
    }

    fn value(&self, written: &Macro) -> u32 {
        let mut value = std::hash::DefaultHasher::new();
        let parameters = written.parameters.iter().flatten();
        let parameters: Vec<_> = parameters.map(|token| self.source.text(token)).collect();
        (written.parameters.is_some(), parameters.len()).hash(&mut value);
        let body = self.found.tokens[written.body.clone()].iter();
        for token in body.filter(|token| token.kind.is_significant()) {
            let text = self.source.text(token);
            // The names of the parameters don't matter.
            match parameters.iter().position(|parameter| *parameter == text) {
                Some(number) => number.hash(&mut value),
                None => text.hash(&mut value),
            }
        }
        value.finish() as u32
    }

    fn is_same_name(&self, written: &Macro) -> bool {
        let value = self.only_word(written);
        value.is_some_and(|value| self.source.text(value) == self.source.text(&written.name))
    }

    /// The value of a macro, when it is only one word.
    fn only_word(&self, written: &Macro) -> Option<&Token> {
        let tokens = &self.found.tokens[written.body.clone()];
        let mut body = tokens.iter().filter(|token| token.kind.is_significant());
        let first = body.next().filter(|token| token.kind == TokenKind::Word)?;
        body.next().is_none().then_some(first)
    }

    fn uses(&mut self) -> (Vec<Used>, Vec<(NameId, u32)>) {
        let uses = &self.found.uses;
        let list = uses.list.iter().map(|used| (used, false));
        let in_macros = uses.in_macros.iter().map(|used| (used, true));
        let directives = self.found.directives.list.iter();
        let whole = directives.filter_map(|directive| match &directive.kind {
            DirectiveKind::Define(written) if written.parameters.is_none() => {
                Some(self.only_word(written)?.start())
            }
            _ => None,
        });
        // In the order of the file.
        let whole: Vec<usize> = whole.collect();
        let mut all = Vec::with_capacity(uses.list.len() + uses.in_macros.len());
        for (used, is_in_macro) in list.chain(in_macros) {
            if self.is_unknown(&used.name, used.full_name.as_deref()) {
                continue;
            }
            let field = used.field.as_ref().map(|field| self.name(field, None));
            let name = self.name(&used.name, used.full_name.as_deref());
            let is_whole = is_in_macro && whole.binary_search(&used.name.start()).is_ok();
            let flags = flags(&[
                (LOCAL, used.is_local),
                (IN_MACRO, is_in_macro),
                (WHOLE_VALUE, is_whole),
            ]);
            all.push((Used::new(name, used.kind, flags, &used.name), field));
        }
        for token in self.tests() {
            if self.is_unknown(&token, None) {
                continue;
            }
            let name = self.name(&token, None);
            all.push((Used::new(name, UseKind::Macro, TEST, &token), None));
        }
        all.sort_by_key(|(used, _)| used.start);
        let mut stored = Vec::new();
        let found = all.into_iter().zip(0..).map(|((used, field), number)| {
            stored.extend(field.map(|field| (field, number)));
            used
        });
        (found.collect(), stored)
    }

    /// The names tested by the `#if`s, those that protect a header excepted.
    fn tests(&self) -> Vec<Token> {
        let directives = &self.found.directives;
        let mut found = Vec::new();
        for directive in &directives.list {
            let DirectiveKind::Branch(id) = directive.kind else {
                continue;
            };
            if directives.branch(id).guard.is_some() {
                continue;
            }
            let tokens = &self.found.tokens;
            let first = tokens.partition_point(|token| token.start() <= directive.start);
            let tokens = tokens[first..].iter();
            let tokens = tokens.take_while(|token| token.start() < directive.end);
            // The first word is `if`, `ifdef`...
            let mut words = tokens
                .filter(|token| token.kind.is_significant())
                .skip(1)
                .peekable();
            while let Some(token) = words.next() {
                let text = self.source.text(token);
                // `__has_attribute(noreturn)` tests the compiler.
                if text.starts_with(b"__has_") {
                    while words
                        .next_if(|token| *self.source.text(token) != *b")")
                        .is_some()
                    {}
                } else if token.kind == TokenKind::Word && *text != *b"defined" {
                    found.push(*token);
                }
            }
        }
        found
    }

    /// The words that are not in the uses or the declarations with the same name.
    fn other_words(&mut self) -> Vec<NameId> {
        let known = self.names.len();
        let tokens = self.found.tokens.iter();
        for token in tokens.filter(|token| token.kind == TokenKind::Word) {
            self.name(token, None);
        }
        self.names.from(known).collect()
    }

    fn undefined(&mut self) -> Vec<(NameId, u32)> {
        let mut undefined = Vec::new();
        for directive in &self.found.directives.list {
            if let DirectiveKind::Undef(name) = &directive.kind {
                undefined.push((self.name(name, None), offset(name.start())));
            }
        }
        undefined
    }

    fn computed_includes(&self) -> Vec<(u32, Box<str>)> {
        let mut found = Vec::new();
        for directive in &self.found.directives.list {
            if let DirectiveKind::Include(Include::Computed(tokens)) = &directive.kind {
                // A macro of the project says what it is.
                let mut list = self.found.includes.list.iter();
                if list.any(|one| one.start == directive.start && !one.is_given) {
                    continue;
                }
                let mut text = String::new();
                for token in &self.found.tokens[tokens.clone()] {
                    text += &String::from_utf8_lossy(&self.source.text(token));
                }
                found.push((offset(directive.start), text.trim().into()));
            }
        }
        found
    }

    /// Whether a `#pragma` still changes something after the end of the file: not `once`, nor what
    /// is between a `push` and a `pop`.
    fn acts_alone(&self) -> bool {
        let mut depth = 0;
        for directive in &self.found.directives.list {
            if !matches!(directive.kind, DirectiveKind::Other) {
                continue;
            }
            let words: Vec<_> = self.words_of(directive).collect();
            let has = |word: &str| words.iter().any(|known| **known == *word.as_bytes());
            if words.first().is_none_or(|word| **word != *b"pragma") || has("once") {
                continue;
            }
            match (has("push"), has("pop")) {
                (true, _) => depth += 1,
                (_, true) => depth -= 1,
                _ if depth == 0 => return true,
                _ => {}
            }
            if depth < 0 {
                return true;
            }
        }
        depth != 0
    }

    /// The words of a directive, from its name.
    fn words_of(&self, directive: &Directive) -> impl Iterator<Item = std::borrow::Cow<'_, [u8]>> {
        let tokens = &self.found.tokens;
        let first = tokens.partition_point(|token| token.start() <= directive.start);
        let end = directive.end;
        let tokens = tokens[first..].iter();
        let tokens = tokens.take_while(move |token| token.start() < end);
        let words = tokens.filter(|token| token.kind == TokenKind::Word);
        words.map(|token| self.source.text(token))
    }

    fn zones(&mut self) -> Vec<(u32, ConditionId)> {
        let directives = &self.found.directives;
        let mut zones: Vec<(u32, ConditionId)> = Vec::new();
        let mut add = |start: usize, branch| {
            let condition = self.conditions.add(&directives.full_condition(branch));
            let previous = zones.last().map_or(ConditionId::ALWAYS, |zone| zone.1);
            if condition != previous {
                zones.push((offset(start), condition));
            }
        };
        for Directive {
            kind,
            start,
            end,
            branch,
        } in &directives.list
        {
            match kind {
                DirectiveKind::Branch(id) => {
                    // The test of an `#elif` is not inside the side before it.
                    add(*start, *branch);
                    add(*end, Some(*id));
                }
                DirectiveKind::Endif => add(*end, *branch),
                _ => {}
            }
        }
        zones
    }
}

impl FileContent {
    /// Replaces the numbers of the names and of the conditions by those of the project.
    pub(crate) fn join(self, names: &mut Names, conditions: &mut Conditions) -> File {
        let Self {
            mut file,
            names: own_names,
            conditions: own_conditions,
        } = self;
        let ids = names.join(&own_names);
        let name = |id: &mut NameId| *id = ids[id.index()];
        let ids = conditions.join(&own_conditions);
        let condition = |id: &mut ConditionId| *id = ids[id.index()];
        for one in &mut file.declared {
            name(&mut one.name);
            one.alias.iter_mut().for_each(name);
            condition(&mut one.condition);
        }
        file.uses.iter_mut().for_each(|used| name(&mut used.name));
        file.used_names.iter_mut().for_each(name);
        file.fields.iter_mut().for_each(name);
        file.own_fields.iter_mut().for_each(name);
        file.other_words.iter_mut().for_each(name);
        file.stored.iter_mut().for_each(|(field, _)| name(field));
        for one in &mut file.texts {
            one.field.iter_mut().for_each(name);
            name(&mut one.text);
        }
        file.undefined.iter_mut().for_each(|(one, _)| name(one));
        file.zones.iter_mut().for_each(|(_, one)| condition(one));
        file.included
            .iter_mut()
            .for_each(|one| condition(&mut one.condition));
        file
    }
}

saved_enum!(Kind {
    Function = 0,
    Variable = 1,
    Macro = 2,
    Typedef = 3,
    Struct = 4,
    Union = 5,
    Enum = 6,
    EnumValue = 7,
});
saved_struct!(Declared {
    name,
    kind,
    flags,
    length,
    start,
    range,
    condition,
    alias,
    value
});
saved_struct!(Used {
    name,
    kind,
    flags,
    length,
    start
});
saved_struct!(GivenText { field, text, start });
saved_struct!(File {
    text,
    includes,
    included,
    computed,
    is_guarded,
    can_be_read_again,
    acts_alone,
    declared,
    uses,
    used_names,
    stored,
    texts,
    fields,
    own_fields,
    other_words,
    undefined,
    zones
});

/// It is any number, so it takes all its bytes.
impl Saved for TextHash {
    fn save(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    fn load(from: &mut &[u8]) -> Option<Self> {
        let (first, rest) = from.split_first_chunk()?;
        *from = rest;
        Some(Self(u64::from_le_bytes(*first)))
    }
}

saved_struct!(Included {
    condition,
    possible
});

impl File {
    /// All the numbers of names in it, some of them many times.
    pub(crate) fn names(&self) -> impl Iterator<Item = NameId> {
        let declared = self.declared.iter();
        let declared = declared.flat_map(|one| [Some(one.name), one.alias]);
        let uses = self.uses.iter().map(|used| used.name);
        let lists = [
            &self.used_names,
            &self.fields,
            &self.own_fields,
            &self.other_words,
        ];
        let lists = lists.into_iter().flatten().copied();
        let stored = self.stored.iter().chain(&self.undefined);
        let stored = stored.map(|(name, _)| *name);
        declared.flatten().chain(uses).chain(lists).chain(stored)
    }

    /// Whether no number leads outside the lists of the project.
    pub(crate) fn is_right(&self, names: usize, conditions: usize, headers: usize) -> bool {
        let mut possible = self.included.iter().flat_map(|one| &one.possible.headers);
        let is_known = |one: &ConditionId| one.index() < conditions;
        self.names().all(|name| name.index() < names)
            && self.declared.iter().all(|one| is_known(&one.condition))
            && self.included.iter().all(|one| is_known(&one.condition))
            && self.zones.iter().all(|(_, one)| is_known(one))
            && self
                .stored
                .iter()
                .all(|(_, used)| (*used as usize) < self.uses.len())
            && self.included.len() == self.includes.list.len()
            && possible.all(|header| (*header as usize) < headers)
    }
}
