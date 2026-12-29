//! The structures that have some fields: their names, and the files that can use them.
//!
//! Reading the types of a file takes milliseconds, and in Linux 20,000 files have a field `name`. Most of them can be left out from
//! their text. To use a field of `struct net_device`, a file has to write its name, or the name of something with this type: a
//! variable, a function, a macro, or a field of another structure, as in `skb->dev->name`.

use std::cell::OnceCell;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use c_parser::UseKind;

use crate::types::{FieldPlace, FileTypes, Spot, Typed};
use crate::words::{all_words, find, is_letter, open_before, word_at, words};
use crate::{FileId, Kind, NameId, Project, Used, View};

/// With more names than this, nothing is left out.
const MOST_NAMES: usize = 5000;

/// The structures that have some fields with the same name.
pub struct Owners {
    /// The name of the fields.
    field: Box<str>,
    /// Where they are declared.
    files: Vec<Spot>,
    /// The number of each field in its structure.
    pub numbers: Vec<usize>,
    /// The names of the structures, as a `struct` or a `typedef`.
    pub names: Vec<NameId>,
    /// The files that write one of these names, or the one of something with this type, except the fields.
    users: HashSet<FileId>,
    /// The fields of other structures that have this type.
    through: HashSet<Box<[u8]>>,
    /// The files that write the name of one of these other structures.
    around: HashSet<FileId>,
    /// Nothing is known: all the files can use them.
    is_anywhere: bool,
}

impl Owners {
    /// `None` when a file can't be read any more.
    pub fn new(known: &Typed, field: &str, places: &[FieldPlace]) -> Option<Self> {
        let project = known.project;
        let mut found = Self {
            field: field.into(),
            files: places.iter().map(|place| place.file).collect(),
            numbers: Vec::new(),
            names: Vec::new(),
            users: HashSet::new(),
            through: HashSet::new(),
            around: HashSet::new(),
            is_anywhere: false,
        };
        for place in places {
            let mut types = known.file(place.file)?;
            let is_there = |types: &FileTypes| {
                let mut all = types.types.structures.iter().flat_map(|one| &one.fields);
                all.any(|field| field.at == place.at)
            };
            // Inside a function, only its own file knows it.
            if !place.file.is_system && !is_there(&types) {
                let text = known.text(place.file)?;
                types = Arc::new(FileTypes::read_with(project, place.file.file, &text, field));
            }
            for one in &types.types.structures {
                if let Some(number) = one.fields.iter().position(|field| field.at == place.at) {
                    found.numbers.push(number);
                    found.names.extend(names_of(project, place.file, one.at));
                }
            }
        }
        found.names.sort();
        found.names.dedup();
        // `#define w_p_bri w_options.wo_bri`: it is written after what has `w_options`.
        let is_macro = |place: &FieldPlace| {
            let mut own = project
                .places(place.file.file)
                .map(|one| project.declared(one));
            own.any(|one| one.kind == Kind::Macro && one.range().contains(&place.at))
        };
        found.is_anywhere = places
            .iter()
            .any(|place| place.file.is_system || is_macro(place));
        if !found.is_anywhere {
            found.follow(known, places);
        }
        Some(found)
    }

    /// Finds what has the type of these structures in the headers. The other files write the names of the types themselves.
    fn follow(&mut self, known: &Typed, places: &[FieldPlace]) {
        let project = known.project;
        let mut left = self.names.clone();
        for place in places {
            self.users.insert(place.file.file);
            let text = known.text(place.file).unwrap_or_default();
            for (tag, after) in structures_around(&text, place.at) {
                // `struct { int a; } info;`: a field, a variable or a type.
                let name = |word: &Range<usize>| {
                    let word = std::str::from_utf8(&text[word.clone()]).ok()?;
                    project.find_name(word)
                };
                left.extend(after.iter().chain(&tag).filter_map(name));
                let fields = after.into_iter().map(|word| text[word].into());
                self.through.extend(fields);
            }
        }
        let mut seen = HashSet::new();
        while let Some(name) = left.pop() {
            if !seen.insert(name) {
                continue;
            }
            if seen.len() > MOST_NAMES {
                self.is_anywhere = true;
                return;
            }
            let declared = project.declared_as(name).iter().map(|place| place.file);
            self.users.extend(declared);
            for &file in project.used_in(name) {
                self.users.insert(file);
                // Only the macros of a source file can be used in another one, that it includes after them.
                let is_header = project.header_of(file).is_some();
                let view = View::new(project, file);
                let mut text = None;
                let uses = view.file().uses().iter();
                let uses = uses.filter(|used| used.name() == name);
                for used in uses.filter(|used| is_header || used.is_in_macro()) {
                    let Some(around) = view.around_use(used) else {
                        continue;
                    };
                    let around = project.declared(around);
                    let mut own = || {
                        let own = || known.text(Spot::own(file)).unwrap_or_default();
                        text.get_or_insert_with(own).clone()
                    };
                    // `typedef struct { struct a *b; } c_t;`
                    let is_inside = |text: &[u8]| {
                        let before = text.get(around.range().start..used.start());
                        before.is_some_and(|before| before.contains(&b'{'))
                    };
                    match around.kind {
                        Kind::Typedef if is_inside(&own()) => {
                            self.through.extend(fields_after(&own(), used.word().end));
                            self.around.extend(project.used_in(around.name()));
                        }
                        Kind::Macro | Kind::Typedef => left.push(around.name()),
                        // `struct a *f(int b)`: what is after the name is not what it gives.
                        Kind::Function | Kind::Variable if used.start() < around.start() => {
                            left.push(around.name());
                        }
                        Kind::Struct | Kind::Union => {
                            self.through.extend(fields_after(&own(), used.word().end));
                            self.around.extend(project.used_in(around.name()));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// Whether a file can see one of the structures, from what it includes.
    pub fn can_be_seen_from(&self, project: &Project, file: FileId) -> bool {
        let is_seen = |place: &Spot| place.is_system || project.sees(file, place.file);
        // `kernel/sched/build_policy.c` includes `rt.c`, that has nothing by itself. A header is the same.
        let is_part = || !project.included_by(file).is_empty();
        !project.file(file).path().ends_with(".c") || self.files.iter().any(is_seen) || is_part()
    }

    /// Whether a file writes the name of the structures, or of something with this type, except the fields.
    fn is_user(&self, project: &Project, file: FileId) -> bool {
        // `kernel/sched/build_policy.c` includes `rt.c`, that has nothing by itself.
        let is_part =
            || project.header_of(file).is_some() && project.file(file).path().ends_with(".c");
        self.is_anywhere || self.users.contains(&file) || is_part()
    }

    /// Whether a file can have one of the structures, from its text.
    pub fn can_be_in(&self, project: &Project, file: FileId, text: &[u8]) -> bool {
        self.is_user(project, file) || self.has_field(text)
    }

    /// Whether a file can use one of the fields, from its text.
    pub fn can_be_used_in(&self, project: &Project, file: FileId, text: &[u8]) -> bool {
        self.is_user(project, file) || {
            let looked = Looked::new(self, project, file, text);
            let mut words = words(text, self.field.as_bytes());
            words.any(|word| looked.can_be_at(word.start))
        }
    }

    /// Whether one of the fields that have this type is written.
    fn has_field(&self, text: &[u8]) -> bool {
        all_words(text).any(|word| self.through.contains(word))
    }
}

/// The text of a file, for one question.
struct Looked<'t> {
    owners: &'t Owners,
    project: &'t Project,
    file: FileId,
    text: &'t [u8],
    braces: OnceCell<Option<Braces>>,
    has_typeof: OnceCell<bool>,
}

impl<'t> Looked<'t> {
    fn new(owners: &'t Owners, project: &'t Project, file: FileId, text: &'t [u8]) -> Self {
        Self {
            owners,
            project,
            file,
            text,
            braces: OnceCell::new(),
            has_typeof: OnceCell::new(),
        }
    }

    fn is_macro(&self, word: &[u8]) -> bool {
        is_macro(self.project, self.file, word)
    }

    /// Whether the name of the field, at a place where it is written, can be the one of these structures.
    fn can_be_at(&self, at: usize) -> bool {
        let (owners, text) = (self.owners, self.text);
        let before = text[..at].trim_ascii_end();
        let (mut before, is_dot) = match before {
            [before @ .., b'-', b'>'] => (before.trim_ascii_end(), false),
            [before @ .., b'.'] => (before.trim_ascii_end(), true),
            // `container_of(a, struct b, name)` has the name of the structure.
            _ => return false,
        };
        let is_it = |word: &[u8]| owners.through.contains(word) || self.is_macro(word);
        while let [.., b']'] = before {
            match open_before(before) {
                Some(open) => before = before[..open].trim_ascii_end(),
                None => return true,
            }
        }
        match before.last() {
            Some(b')') => {
                let Some(open) = open_before(before) else {
                    return true;
                };
                // `get(a)->name`, or `(*a)->name`
                match last_word(before[..open].trim_ascii_end()) {
                    Some(word) if !is_keyword(word) => is_it(word),
                    _ => all_words(&before[open..]).any(is_it),
                }
            }
            Some(&byte) if is_letter(byte) => {
                let word = last_word(before).unwrap_or_default();
                let start = before[..before.len() - word.len()].trim_ascii_end();
                let is_field = start.ends_with(b"->") || start.ends_with(b".");
                // `offsetof(foo_t, a.name)`
                let is_argument = start.ends_with(b",") && owners.through.contains(word);
                match is_field {
                    true => is_it(word),
                    false if is_argument => true,
                    // A variable of this file, whose type is written there. Or a parameter of a macro: it can be anything.
                    false => self.is_macro(word) || is_in_define(text, at) || self.has_typeof(),
                }
            }
            // `{ .name = 1 }`
            Some(b'{' | b',') if is_dot => {
                let braces = self.braces.get_or_init(|| Braces::read(text)).as_ref();
                braces.is_none_or(|braces| self.can_be_listed(braces, at))
            }
            _ => true,
        }
    }

    /// Whether the braces around a place can be the ones of a structure with one of the fields, from what gets their value.
    fn can_be_listed(&self, braces: &Braces, at: usize) -> bool {
        let (owners, text) = (self.owners, self.text);
        let mut place = at;
        while let Some(open) = braces.around(place) {
            place = open;
            let before = text[..open].trim_ascii_end();
            match before.last() {
                Some(b'=') => {
                    let mut before = before[..before.len() - 1].trim_ascii_end();
                    while let [.., b']'] = before {
                        match open_before(before) {
                            Some(open) => before = before[..open].trim_ascii_end(),
                            None => return true,
                        }
                    }
                    let Some(word) = last_word(before) else {
                        // `[2] = {`, in a list.
                        match before.last() {
                            Some(b'{' | b',') => continue,
                            _ => return true,
                        }
                    };
                    let start = before[..before.len() - word.len()].trim_ascii_end();
                    return match start.last() {
                        // `.driver = {`
                        Some(b'.') => owners.through.contains(word),
                        // `struct a b = {`: its type is written there.
                        _ => self.has_typeof(),
                    };
                }
                // A value of a list, or the first field of a structure.
                Some(b'{' | b',') if owners.around.contains(&self.file) => return true,
                Some(b'{' | b',') => {}
                // `(struct a){`
                Some(b')') => return self.has_typeof(),
                _ => return true,
            }
        }
        true
    }

    /// `typeof(skb->dev) dev;`
    fn has_typeof(&self) -> bool {
        *self.has_typeof.get_or_init(|| {
            let is_there = |name: &[u8]| find(self.text, name).is_some();
            (is_there(b"typeof") || is_there(b"__auto_type")) && self.owners.has_field(self.text)
        })
    }
}

/// The braces of a text, in order: where each one starts and ends, and the number of the one around it.
struct Braces(Vec<(usize, usize, Option<usize>)>);

impl Braces {
    /// `None` when they don't go in pairs: the sides of an `#if` can share one.
    fn read(text: &[u8]) -> Option<Self> {
        let mut all: Vec<(usize, usize, Option<usize>)> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        let mut at = 0;
        while let Some(&byte) = text.get(at) {
            match byte {
                b'{' => {
                    all.push((at, text.len(), open.last().copied()));
                    open.push(all.len() - 1);
                }
                b'}' => all[open.pop()?].1 = at,
                b'"' | b'\'' => {
                    at += 1;
                    while text.get(at).is_some_and(|&one| one != byte && one != b'\n') {
                        at += if text[at] == b'\\' { 2 } else { 1 };
                    }
                }
                b'/' if text.get(at + 1) == Some(&b'*') => {
                    let mut end = text[at + 2..].windows(2);
                    at += 3 + end.position(|end| end == b"*/")?;
                }
                b'/' if text.get(at + 1) == Some(&b'/') => {
                    let mut end = text[at..].iter();
                    at += end.position(|&byte| byte == b'\n')?;
                }
                _ => {}
            }
            at += 1;
        }
        open.is_empty().then_some(Self(all))
    }

    /// Where the closest braces around a place start.
    fn around(&self, at: usize) -> Option<usize> {
        let mut number = self.0.partition_point(|one| one.0 < at).checked_sub(1)?;
        while self.0[number].1 < at {
            number = self.0[number].2?;
        }
        Some(self.0[number].0)
    }
}

/// Whether a name can be a macro in a file.
fn is_macro(project: &Project, file: FileId, word: &[u8]) -> bool {
    let name = std::str::from_utf8(word).ok();
    let name = name.and_then(|name| project.find_name(name));
    let places = name.map_or(&[][..], |name| project.declared_as(name));
    let mut macros = places
        .iter()
        .filter(|place| project.declared(**place).kind == Kind::Macro);
    macros.any(|place| project.sees(file, place.file))
}

/// Whether a place is in a `#define`, that can have several lines.
fn is_in_define(text: &[u8], at: usize) -> bool {
    let mut lines = text[..at].rsplit(|&byte| byte == b'\n');
    let mut first = lines.next().unwrap_or_default();
    for line in lines {
        if !line.trim_ascii_end().ends_with(b"\\") {
            break;
        }
        first = line;
    }
    first.trim_ascii_start().starts_with(b"#")
}

fn is_keyword(word: &[u8]) -> bool {
    matches!(
        word,
        b"return" | b"if" | b"while" | b"for" | b"switch" | b"sizeof" | b"case" | b"else" | b"do"
    )
}

/// The word at the end of a text.
fn last_word(text: &[u8]) -> Option<&[u8]> {
    let length = text
        .iter()
        .rev()
        .take_while(|&&byte| is_letter(byte))
        .count();
    (length > 0).then(|| &text[text.len() - length..])
}

/// The names of the fields that are declared after a type. Nothing in the parameters of a pointer to a function.
fn fields_after(text: &[u8], start: usize) -> Vec<Box<[u8]>> {
    let mut depth = 0;
    let rest = text.get(start..).unwrap_or_default();
    for (at, byte) in rest.iter().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' if depth == 0 => return Vec::new(),
            b')' => depth -= 1,
            b';' | b'}' => return all_words(&rest[..at]).map(Into::into).collect(),
            _ => {}
        }
    }
    Vec::new()
}

/// The name of a structure, and the words after its last brace.
type Around = (Option<Range<usize>>, Vec<Range<usize>>);

/// The structures around a field, until one that has a name.
fn structures_around(text: &[u8], at: usize) -> Vec<Around> {
    let mut found = Vec::new();
    let field = at.min(text.len());
    let (mut start, mut end) = (field, field);
    loop {
        let Some(open) = brace_around(text[..start].iter().enumerate().rev(), b'}', b'{') else {
            return found;
        };
        let after = text.iter().enumerate().skip(end);
        let Some(close) = brace_around(after, b'{', b'}') else {
            return found;
        };
        (start, end) = (open, close + 1);
        let last = text[end..].iter().position(|&byte| byte == b';');
        let last = last.map_or(text.len(), |last| end + last);
        let mut words = Vec::new();
        let mut from = end;
        while let Some(at) = text[from..last].iter().position(|&byte| is_letter(byte)) {
            let word = word_at(text, from + at);
            from = word.end.min(last);
            words.push(word);
        }
        // `struct a {`
        let before = text[..open].trim_ascii_end();
        let tag = last_word(before).filter(|tag| {
            let before = before[..before.len() - tag.len()].trim_ascii_end();
            matches!(last_word(before), Some(b"struct" | b"union"))
        });
        let tag = tag.map(|tag| before.len() - tag.len()..before.len());
        // `struct_group(headers, int a;)`: a macro can put it in another one, that has this name.
        words.extend(groups_around(text, open..field));
        let has_name = tag.is_some();
        found.push((tag, words));
        if has_name {
            return found;
        }
    }
}

/// The first word of the parentheses that are still open at the end of a part of a text.
fn groups_around(text: &[u8], part: Range<usize>) -> Vec<Range<usize>> {
    let mut depth = 0;
    let mut found = Vec::new();
    for at in part.rev() {
        match text[at] {
            b')' => depth += 1,
            b'(' if depth > 0 => depth -= 1,
            b'(' => {
                let rest = &text[at + 1..];
                let word = word_at(text, at + 1 + rest.len() - rest.trim_ascii_start().len());
                found.extend((!word.is_empty()).then_some(word));
            }
            _ => {}
        }
    }
    found
}

/// The brace around a place, from the bytes that lead to it: `same` opens another block on the way.
fn brace_around<'t>(
    bytes: impl Iterator<Item = (usize, &'t u8)>,
    same: u8,
    wanted: u8,
) -> Option<usize> {
    let mut depth = 0;
    for (at, &byte) in bytes {
        if byte == same {
            depth += 1;
        } else if byte == wanted {
            if depth == 0 {
                return Some(at);
            }
            depth -= 1;
        }
    }
    None
}

/// The names of a structure.
fn names_of(project: &Project, file: Spot, structure: usize) -> Vec<NameId> {
    if file.is_system {
        return Vec::new();
    }
    let mut names: Vec<NameId> = Vec::new();
    for place in project.places(file.file) {
        let one = project.declared(place);
        let is_it = one.start() == structure
            || one.kind == Kind::Typedef && one.range().contains(&structure);
        if is_it {
            names.push(one.name());
        }
    }
    // `typedef struct a a_t;` can be anywhere.
    for tag in names.clone() {
        names.extend(users_of(project, tag, Kind::Typedef));
    }
    names
}

/// The types that a name is written in, or the macros, when they can store an argument or are only another name for it.
pub(crate) fn users_of(project: &Project, name: NameId, kind: Kind) -> Vec<NameId> {
    let mut found = Vec::new();
    for &user in project.used_in(name) {
        let uses = project.file(user).uses().iter();
        let is_it = |used: &&Used| {
            let is_in_macro = kind == Kind::Macro;
            let is_there = used.is_in_macro() == is_in_macro;
            used.name() == name && is_there && (is_in_macro || used.kind != UseKind::Value)
        };
        // The macros of a source file are not in the ones of the project.
        let is_source = project.file(user).path().ends_with(".c");
        for used in uses.filter(is_it) {
            let around = View::new(project, user).around_use(used);
            let around = around.map(|place| project.declared(place));
            let around = around.filter(|one| one.kind == kind).map(|one| one.name());
            let can_store = |name: &NameId| {
                let is_other_name = is_source || used.is_whole_value();
                kind != Kind::Macro
                    || is_other_name
                    || project.macros().can_store(project.name(*name))
            };
            found.extend(around.filter(can_store));
        }
    }
    found.sort();
    found.dedup();
    found
}
