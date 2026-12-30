//! More ways to look at a file: what can be folded, what can be selected step by
//! step, the files of the `#include`s, and the names that a simple coloring can't know.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use c_linker::types::Spot;
use c_linker::{FileId, Kind, NameId, Place, View};
use c_parser::{DirectiveKind, Directives, Locals, Source, Token, TokenKind, UseKind};

use crate::Code;
use crate::attributes::{Attribute, Attributes};
use crate::known::Known;
use crate::text::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoldKind {
    Code,
    Comment,
    Includes,
}

/// Some lines that can be folded, from their first offset to their last one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fold {
    pub range: Range<usize>,
    pub kind: FoldKind,
}

/// The tokens of a file, with what goes together.
struct Parts<'t> {
    text: &'t [u8],
    tokens: Vec<Token>,
    directives: Directives,
    /// Both offsets of each pair of brackets: the first one, and after the last one.
    brackets: Vec<Range<usize>>,
}

impl<'t> Parts<'t> {
    fn read(path: &str, text: &'t [u8]) -> Self {
        let source = Source::of_file(path, text);
        let tokens = source.tokens();
        let directives = Directives::read(&source, &tokens);
        let mut open: Vec<(u8, usize)> = Vec::new();
        let mut brackets = Vec::new();
        for token in tokens
            .iter()
            .filter(|token| token.kind == TokenKind::Symbol)
        {
            let one = text[token.start()];
            match one {
                _ if token.end() - token.start() != 1 => {}
                b'(' | b'[' | b'{' => open.push((one, token.start())),
                b')' | b']' | b'}' => {
                    let other = match one {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    // Another side of an `#if` can have opened it.
                    if let Some(&(last, start)) = open.last()
                        && last == other
                    {
                        open.pop();
                        brackets.push(start..token.end());
                    }
                }
                _ => {}
            }
        }
        Self {
            text,
            tokens,
            directives,
            brackets,
        }
    }

    fn line(&self, offset: usize) -> usize {
        self.text[..offset]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1)
    }

    /// The sides of the `#if`s: the lines between two directives.
    fn sides(&self) -> Vec<Range<usize>> {
        let mut open: Vec<usize> = Vec::new();
        let mut found = Vec::new();
        for directive in &self.directives.list {
            match directive.kind {
                DirectiveKind::Branch(id) => {
                    if !self.directives.branch(id).is_first
                        && let Some(start) = open.pop()
                    {
                        found.push(start..self.line(directive.start));
                    }
                    open.push(directive.end);
                }
                DirectiveKind::Endif => {
                    let start = open.pop();
                    found.extend(start.map(|start| start..self.line(directive.start)));
                }
                _ => {}
            }
        }
        found
    }
}

/// What can be folded in a file, in order. It only needs the text.
pub fn folds(path: &str, text: &[u8]) -> Vec<Fold> {
    let parts = Parts::read(path, text);
    let is_long = |range: &Range<usize>| text[range.clone()].contains(&b'\n');
    let code = parts
        .brackets
        .iter()
        .filter(|range| text[range.start] == b'{')
        .cloned();
    let sides = parts
        .sides()
        .into_iter()
        .map(|side| side.start..side.end.saturating_sub(1).max(side.start));
    let mut found: Vec<Fold> = code
        .chain(sides)
        .filter(is_long)
        .map(|range| Fold {
            range,
            kind: FoldKind::Code,
        })
        .collect();
    // The comments of several lines, and the ones that follow each other.
    let mut last: Option<Range<usize>> = None;
    let mut add = |range: Option<Range<usize>>, kind: FoldKind| {
        found.extend(range.filter(is_long).map(|range| Fold { range, kind }));
    };
    for token in parts
        .tokens
        .iter()
        .filter(|token| token.kind != TokenKind::Space)
    {
        let range = token.start()..token.end();
        match token.kind {
            TokenKind::BlockComment => add(Some(range), FoldKind::Comment),
            TokenKind::LineComment => match &mut last {
                Some(last)
                    if text[last.end..range.start]
                        .iter()
                        .filter(|byte| **byte == b'\n')
                        .count()
                        == 1 =>
                {
                    last.end = range.end;
                }
                _ => {
                    let is_alone = text[parts.line(range.start)..range.start]
                        .iter()
                        .all(u8::is_ascii_whitespace);
                    add(last.take(), FoldKind::Comment);
                    last = is_alone.then_some(range);
                }
            },
            TokenKind::Newline => {}
            _ => add(last.take(), FoldKind::Comment),
        }
    }
    add(last.take(), FoldKind::Comment);
    // The `#include`s without anything else between them.
    let mut group: Option<Range<usize>> = None;
    for directive in &parts.directives.list {
        let is_include = matches!(directive.kind, DirectiveKind::Include(_));
        let between = group
            .as_ref()
            .map(|group| &text[group.end..directive.start]);
        let is_next = between.is_some_and(|between| between.iter().all(u8::is_ascii_whitespace));
        match &mut group {
            Some(group) if is_include && is_next => group.end = directive.end,
            _ => {
                add(group.take(), FoldKind::Includes);
                group = is_include.then_some(directive.start..directive.end);
            }
        }
    }
    add(group.take(), FoldKind::Includes);
    // `#pragma region NAME`, up to `#pragma endregion`.
    let mut regions = Vec::new();
    for directive in &parts.directives.list {
        let line = String::from_utf8_lossy(&text[directive.start..directive.end]).into_owned();
        let mut words = line.trim_start_matches('#').split_whitespace();
        if words.next() != Some("pragma") {
            continue;
        }
        match words.next() {
            Some("region") => regions.push(directive.end),
            Some("endregion") => {
                let range = regions.pop().map(|start| start..directive.end);
                found.extend(range.filter(is_long).map(|range| Fold {
                    range,
                    kind: FoldKind::Code,
                }));
            }
            _ => {}
        }
    }
    found.sort_by_key(|one| (one.range.start, std::cmp::Reverse(one.range.end)));
    found
}

/// What is around an offset, from the smallest: the word, what is between two commas, the inside of the brackets, the
/// statement, the block, the side of an `#if`, and the file. Each one contains the one before.
pub fn around(path: &str, text: &[u8], offset: usize) -> Vec<Range<usize>> {
    let parts = Parts::read(path, text);
    let significant = |token: &&Token| token.kind.is_significant();
    let mut found: Vec<Range<usize>> = Vec::new();
    let is_there = |range: &Range<usize>| range.start <= offset && offset <= range.end;
    let token = parts.tokens.iter().find(|token| {
        let is_word = !matches!(
            token.kind,
            TokenKind::Space | TokenKind::Newline | TokenKind::Symbol
        );
        is_word && is_there(&(token.start()..token.end()))
    });
    if let Some(token) = token {
        let range = token.start()..token.end();
        if token.kind == TokenKind::String && range.len() > 1 {
            found.push(range.start + 1..range.end - 1);
        }
        found.push(range);
    }
    let mut brackets: Vec<&Range<usize>> = parts
        .brackets
        .iter()
        .filter(|range| range.start < offset && offset < range.end)
        .collect();
    brackets.sort_by_key(|range| range.len());
    let ends: HashMap<usize, usize> = parts
        .brackets
        .iter()
        .map(|range| (range.start, range.end))
        .collect();
    let whole = brackets.iter().map(|range| Some(*range)).chain([None]);
    for bracket in whole {
        let inside = bracket.map_or(0..text.len(), |range| range.start + 1..range.end - 1);
        let is_block = bracket.is_none_or(|range| text[range.start] == b'{');
        // The pieces at this level: what is in another pair of brackets is one of them.
        let mut skip = inside.start;
        let mut start = None;
        let mut last_end = inside.start;
        let mut part = None;
        let first = parts
            .tokens
            .partition_point(|token| token.start() < inside.start);
        let last = parts
            .tokens
            .partition_point(|token| token.start() < inside.end);
        for token in parts.tokens[first..last].iter().filter(significant) {
            if token.start() < skip {
                continue;
            }
            let all = &parts.directives.list;
            let after = all.partition_point(|one| one.start <= token.start());
            let directive = after.checked_sub(1).map(|at| &all[at]);
            if let Some(directive) = directive.filter(|one| token.start() < one.end) {
                skip = directive.end;
                if bracket.is_none() || is_block {
                    start = None;
                }
                continue;
            }
            let own = ends.get(&token.start()).copied();
            let end = own.unwrap_or(token.end());
            skip = end;
            let first = *start.get_or_insert(token.start());
            let one = text[token.start()];
            let is_end = match is_block {
                true => one == b';' || one == b'}' || own.is_some() && one == b'{',
                false => one == b',',
            };
            if one == b',' && !is_block {
                if (first..=last_end).contains(&offset) && last_end > first {
                    part = Some(first..last_end);
                }
                start = None;
                last_end = end;
                continue;
            }
            last_end = end;
            if is_end {
                // `} a;`, `} while (b);`
                if first <= offset && offset <= end {
                    part = Some(first..end);
                }
                start = None;
            }
        }
        if let Some(first) = start
            && (first..=last_end).contains(&offset)
        {
            part = Some(first..last_end);
        }
        found.extend(part);
        let trimmed = |range: Range<usize>| {
            let inside = &text[range.clone()];
            let before = inside.len() - inside.trim_ascii_start().len();
            range.start + before..range.start + before + inside.trim_ascii().len()
        };
        match bracket {
            Some(range) => {
                found.push(trimmed(inside));
                found.push((*range).clone());
            }
            None => found.push(0..text.len()),
        }
    }
    found.extend(parts.sides().into_iter().filter(is_there));
    // Each one contains the one before: a side of an `#if` can cut a block.
    found.retain(|range| is_there(range));
    found.sort_by_key(|range| (range.len(), range.start));
    let mut kept: Vec<Range<usize>> = Vec::new();
    for range in found {
        let is_around = kept
            .last()
            .is_none_or(|last| range.start <= last.start && last.end <= range.end);
        if is_around && kept.last() != Some(&range) && !range.is_empty() {
            kept.push(range);
        }
    }
    kept
}

/// The path of an `#include`, and the file that it opens. Only when there is one.
pub fn includes(code: &Code, path: &str, text: &[u8]) -> Vec<(Range<usize>, String)> {
    let Some(file) = code
        .project
        .find_file(path)
        .filter(|&file| code.project.has_text(file, text))
    else {
        return Vec::new();
    };
    let view = View::new(code.project, file);
    let includes = view.file().includes().iter();
    let found = includes.filter(|include| !include.is_given);
    let found = found.filter_map(|include| {
        let line = &text[include.start..];
        let line = &line[..line
            .iter()
            .position(|byte| *byte == b'\n')
            .unwrap_or(line.len())];
        let find = |path: &[u8]| {
            let mut parts = line.windows(path.len().max(1));
            Some((parts.position(|part| part == path)?, path.len()))
        };
        // `#include NAME`
        let name = || {
            let computed = &view.file().computed_names();
            let (_, name) = computed.iter().find(|(start, _)| *start == include.start)?;
            find(name.as_bytes())
        };
        let (at, length) = find(include.path.as_bytes()).or_else(name)?;
        let start = include.start + at;
        let target = match &view.include_at(include.start)?.1[..] {
            [(file, _)] => code.project.file(*file).path().to_owned(),
            [] => code.system?.header(&include.path)?.to_owned(),
            _ => return None,
        };
        Some((start..start + length, target))
    });
    found.collect()
}

/// What a name is, when its form doesn't say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NameKind {
    Macro,
    EnumValue,
    Type,
    Parameter,
    Function,
    /// A variable outside of the functions.
    Variable,
    Field,
}

/// What else is worth a color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NameMarks {
    /// Nothing can change it: `const int a`, or `char *const a`.
    pub is_constant: bool,
    /// Only its file has it.
    pub is_static: bool,
    /// It comes with the system.
    pub is_system: bool,
    /// Its attribute says that something else should be used.
    pub is_old: bool,
}

/// A name in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeenName {
    pub word: Range<usize>,
    pub kind: NameKind,
    pub marks: NameMarks,
}

fn name_kind(kind: Kind) -> Option<NameKind> {
    Some(match kind {
        Kind::Macro => NameKind::Macro,
        Kind::EnumValue => NameKind::EnumValue,
        Kind::Typedef => NameKind::Type,
        Kind::Function => NameKind::Function,
        Kind::Variable => NameKind::Variable,
        Kind::Struct | Kind::Union | Kind::Enum => return None,
    })
}

/// Finds what each name of a file is.
struct Colors<'c, 'p> {
    known: &'c Known<'p>,
    attributes: Attributes<'c, 'p>,
    file: FileId,
    /// Those that were already looked for.
    places: HashMap<Place, NameMarks>,
    system: HashMap<(NameId, UseKind), Option<NameKind>>,
}

impl Colors<'_, '_> {
    fn marks(&mut self, place: Place) -> NameMarks {
        if let Some(known) = self.places.get(&place) {
            return *known;
        }
        let project = self.known.code.project;
        let declared = project.declared(place);
        let is_constant = || {
            let bytes = self.known.text(Spot::own(place.file))?;
            // Only what is before the name: the header can be long.
            let before = bytes.get(declared.range().start..declared.start())?;
            let text = Text::new(project.file(place.file).path(), before);
            Some(text.is_constant(0..before.len(), before.len()))
        };
        let marks = NameMarks {
            is_static: declared.is_static(),
            is_constant: declared.kind == Kind::Variable && is_constant() == Some(true),
            is_system: false,
            is_old: self
                .attributes
                .is_old(Spot::own(place.file), place, self.file),
        };
        self.places.insert(place, marks);
        marks
    }

    /// What a name of the system is.
    fn of_system(&mut self, name: NameId, kind: UseKind) -> Option<NameKind> {
        let (known, file) = (self.known, Spot::own(self.file));
        *self.system.entry((name, kind)).or_insert_with(|| {
            let project = known.code.project;
            let found = known.in_system(file, project.name(name), kind, |_| true);
            let (place, _) = found.places.first().filter(|_| found.is_seen)?;
            let system = known.code.system?.project;
            name_kind(system.declared(*place).kind)
        })
    }
}

/// The names of a file whose kind is known only by reading the other files, and the fields. In order.
pub fn kinds(code: &Code, path: &str, text: &[u8]) -> Vec<SeenName> {
    let project = code.project;
    let Some(file) = project
        .find_file(path)
        .filter(|&file| project.has_text(file, text))
    else {
        return Vec::new();
    };
    let view = View::new(project, file);
    let known = Known::new(*code);
    let mut colors = Colors {
        known: &known,
        attributes: Attributes::new(&known),
        file,
        places: HashMap::new(),
        system: HashMap::new(),
    };
    let mut found = Vec::new();
    let mut old = HashMap::new();
    for used in view.file().uses() {
        let is_name = matches!(
            used.kind,
            UseKind::Value | UseKind::Call | UseKind::Macro | UseKind::Type
        );
        if used.is_local() || !is_name {
            continue;
        }
        let Some(links) = view.links(used) else {
            continue;
        };
        let is_old = *old.entry((used.name(), used.kind)).or_insert_with(|| {
            colors
                .attributes
                .of_use(&view, used)
                .iter()
                .any(Attribute::is_old)
        });
        // The prototype of a function, when its code isn't in the project.
        let places = match links.list.is_empty() {
            true => links.declared.clone(),
            false => links.list.iter().map(|link| link.place).collect(),
        };
        let mut kinds = places.iter().map(|&place| project.declared(place).kind);
        let (kind, marks) = match kinds.next() {
            // A macro on one side, and a function on the other one.
            Some(first) if kinds.any(|kind| kind != first) => continue,
            Some(first) => (name_kind(first), colors.marks(places[0])),
            None => {
                let marks = NameMarks {
                    is_system: true,
                    ..NameMarks::default()
                };
                (colors.of_system(used.name(), used.kind), marks)
            }
        };
        found.extend(kind.map(|kind| SeenName {
            word: used.word(),
            kind,
            marks: NameMarks { is_old, ..marks },
        }));
    }
    // Where the file declares them.
    for place in project.places(file) {
        let declared = project.declared(place);
        let kind = name_kind(declared.kind);
        let kind = kind.filter(|kind| matches!(kind, NameKind::Function | NameKind::Variable));
        found.extend(kind.map(|kind| SeenName {
            word: declared.word(),
            kind,
            marks: colors.marks(place),
        }));
    }
    let source = Source::of_file(path, text);
    let locals = Locals::read(&source, path, project.macros());
    let functions = project.places(file).map(|place| project.declared(place));
    let functions: Vec<_> = functions
        .filter(|one| one.kind == Kind::Function && one.is_defined())
        .collect();
    // Before its first brace, a local name is a parameter.
    let is_parameter = |at: usize| {
        functions.iter().any(|one| {
            let range = one.word().end..one.range().end;
            range.contains(&at) && !text[range.start..at].contains(&b'{')
        })
    };
    let own = Text::new(path, text);
    let mut parameters: HashMap<usize, Option<NameMarks>> = HashMap::new();
    for one in &locals.names {
        let mut all = one.declared.iter().map(|&at| {
            *parameters.entry(at).or_insert_with(|| {
                is_parameter(at).then(|| NameMarks {
                    is_constant: own.is_constant(own.around(at), at),
                    ..NameMarks::default()
                })
            })
        });
        let first = all.next().unwrap_or(Some(NameMarks::default()));
        if let Some(marks) = first.filter(|_| all.all(|one| one.is_some())) {
            found.push(SeenName {
                word: one.name.start()..one.name.end(),
                kind: NameKind::Parameter,
                marks,
            });
        }
    }
    // `a.b`, `a->b`, and `{ .b = 1 }`.
    let mut before = None;
    for token in own
        .tokens
        .iter()
        .filter(|token| token.kind.is_significant())
    {
        let is_access = matches!(before.replace(token), Some(last) if [&b"."[..], b"->"].contains(&source.raw_text(last)));
        if is_access && token.kind == TokenKind::Word {
            found.push(SeenName {
                word: token.start()..token.end(),
                kind: NameKind::Field,
                marks: NameMarks::default(),
            });
        }
    }
    found.sort_by_key(|one| (one.word.start, one.kind));
    let mut seen = HashSet::new();
    found.retain(|one| seen.insert(one.word.start));
    found
}
