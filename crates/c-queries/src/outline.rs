//! What a file declares, for the outline of the editor.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::ops::Range;

use c_linker::{Declared, Kind, Project};
use c_parser::{Base, Condition, Structure};

use crate::Code;
use crate::definition::shown_condition;
use crate::known::Known;
use crate::text::Text;
use c_linker::types::{FileTypes, Spot};
use c_linker::words::word_at;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    Function,
    Variable,
    Macro,
    Typedef,
    Struct,
    Union,
    Enum,
    EnumValue,
    Field,
}

/// Something that a file defines or declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: SymbolKind,
    /// The offsets of the name, then of the whole declaration, in bytes.
    pub word: Range<usize>,
    pub range: Range<usize>,
    /// Its type, as it is written: `int (int a)`. The parameters of a macro, and the value of an `enum`.
    pub detail: Option<String>,
    /// It is defined somewhere else, as for a prototype.
    pub is_declaration: bool,
    /// When it is compiled, if what is around it doesn't already say it.
    pub when: Option<String>,
    /// The fields, the values of an enum, and what is declared inside.
    pub inside: Vec<Symbol>,
}

impl From<Kind> for SymbolKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Function => Self::Function,
            Kind::Variable => Self::Variable,
            Kind::Macro => Self::Macro,
            Kind::Typedef => Self::Typedef,
            Kind::Struct => Self::Struct,
            Kind::Union => Self::Union,
            Kind::Enum => Self::Enum,
            Kind::EnumValue => Self::EnumValue,
        }
    }
}

/// A symbol whose place in the others is not known yet.
struct Open {
    symbol: Symbol,
    when: Condition,
}

/// What a file declares outside its functions, in the order of the file. `None` when the file is not known.
pub fn outline(code: &Code, path: &str) -> Option<Vec<Symbol>> {
    let around = code.around(path)?;
    let (project, file) = (around.code.project, around.file);
    let known = Known::new(around.code);
    let spot = Spot::own(file);
    let types = known.file(spot);
    let text = known.text(spot);
    let types = types.as_deref().zip(text.as_deref());
    let code = text.as_deref().map(|text| Text::new(path, text));
    let mut seen = HashSet::new();
    let all = project.places(file).filter_map(|place| {
        let declared = project.declared(place);
        let (word, name) = (declared.word(), project.name(declared.name()));
        // The sides of an `#if` inside a declaration can give the same name several times.
        let is_new = seen.insert((declared.name(), declared.kind, word.start));
        let when = project.condition(place).into_owned();
        let range = declared.range();
        let symbol = Symbol {
            name: name.to_owned(),
            kind: declared.kind.into(),
            range: range.start.min(word.start)..range.end.max(word.end),
            detail: code.as_ref().and_then(|code| detail(code, declared)),
            is_declaration: !declared.is_defined(),
            when: shown_condition(&when),
            inside: Vec::new(),
            word,
        };
        is_new.then_some(Open { symbol, when })
    });
    let mut all: Vec<Open> = all.collect();
    all.sort_by_key(|one| (one.symbol.range.start, Reverse(one.symbol.range.end)));
    if let Some(((types, text), code)) = types.zip(code.as_ref()) {
        for one in &mut all {
            let fields = Fields {
                project,
                file: spot,
                types,
                text,
                code,
            };
            fields.add(one);
        }
    }
    Some(nested(all))
}

fn detail(code: &Text, declared: &Declared) -> Option<String> {
    let word = declared.word();
    let range = declared.range();
    match declared.kind {
        Kind::Function | Kind::Variable | Kind::Typedef => code.type_of(range, word.start),
        Kind::Macro => {
            let bytes = code.source.bytes();
            let after = bytes.get(word.end..range.end)?;
            let end = after.iter().position(|byte| *byte == b')')?;
            let list = after.starts_with(b"(").then(|| &after[..=end])?;
            Some(
                String::from_utf8_lossy(list)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }
        Kind::EnumValue => {
            let end = code.next_of(word.end, &[","])?.start();
            let value = code.string(word.end..end).trim().to_owned();
            let is_short = value.starts_with('=') && !value.contains('\n') && value.len() < 40;
            is_short.then_some(value)
        }
        Kind::Struct | Kind::Union | Kind::Enum => None,
    }
}

/// Puts each symbol in the one that contains it.
fn nested(all: Vec<Open>) -> Vec<Symbol> {
    let mut found = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    let mut close = |open: &mut Vec<Open>| {
        let Some(mut last) = open.pop() else {
            return;
        };
        last.symbol.inside.sort_by_key(|one| one.word.start);
        let inside = open.last_mut().map(|around| &mut around.symbol.inside);
        inside.unwrap_or(&mut found).push(last.symbol);
    };
    for mut one in all {
        while let Some(last) = open.last()
            && !can_contain(&last.symbol, &one.symbol)
        {
            close(&mut open);
        }
        if open.last().is_some_and(|around| around.when == one.when) {
            one.symbol.when = None;
        }
        open.push(one);
    }
    while !open.is_empty() {
        close(&mut open);
    }
    found
}

fn can_contain(around: &Symbol, one: &Symbol) -> bool {
    let is_inside = around.range.start <= one.range.start && one.range.end <= around.range.end;
    let is_right = match around.kind {
        // `typedef struct a { } a_t;` declares both. The values of an `enum` without a name belong to its `typedef`.
        SymbolKind::Typedef | SymbolKind::Variable => one.kind == SymbolKind::EnumValue,
        SymbolKind::Macro | SymbolKind::EnumValue | SymbolKind::Field => false,
        SymbolKind::Function | SymbolKind::Struct | SymbolKind::Union | SymbolKind::Enum => true,
    };
    // A macro can make several things: they are at the same place.
    is_inside && is_right && around.range != one.range
}

struct Fields<'a> {
    project: &'a Project,
    file: Spot,
    types: &'a FileTypes,
    text: &'a [u8],
    code: &'a Text<'a>,
}

impl Fields<'_> {
    /// Adds the fields of a structure, or those of the structure without a name that a `typedef` contains.
    fn add(&self, one: &mut Open) {
        let symbol = &one.symbol;
        let at = symbol.word.start;
        let structure = match symbol.kind {
            SymbolKind::Struct | SymbolKind::Union => self.types.structure(at),
            SymbolKind::Typedef | SymbolKind::Variable => {
                let mut kinds = self.types.kinds(at, &symbol.name);
                kinds.find_map(|kind| self.without_name(&kind.base))
            }
            _ => None,
        };
        let structure = structure.filter(|_| !symbol.is_declaration);
        if let Some(structure) = structure {
            one.symbol.inside = self.of(structure, &one.when);
        }
    }

    fn without_name(&self, base: &Base) -> Option<&Structure> {
        let Base::Structure(at) = base else {
            return None;
        };
        let structure = self.types.structure(*at);
        structure.filter(|structure| structure.name.is_none())
    }

    fn of(&self, structure: &Structure, around: &Condition) -> Vec<Symbol> {
        let mut found = Vec::new();
        for field in &structure.fields {
            let inner = self.without_name(&field.kind.base);
            let Some(name) = &field.name else {
                // Its fields are used as the other ones.
                found.extend(inner.into_iter().flat_map(|inner| self.of(inner, around)));
                continue;
            };
            let when = self.project.condition_at(self.file.file, field.at);
            let word = word_at(self.text, field.at);
            found.push(Symbol {
                name: name.to_string(),
                kind: SymbolKind::Field,
                range: word.clone(),
                word,
                detail: self.code.type_of(self.code.around(field.at), field.at),
                is_declaration: false,
                when: shown_condition(when).filter(|_| when != around),
                inside: inner.map_or_else(Vec::new, |inner| self.of(inner, when)),
            });
        }
        // The sides of an `#if` can give the same field.
        found.dedup_by(|one, other| one.word == other.word && one.name == other.name);
        found
    }
}
