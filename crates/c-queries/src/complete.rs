//! What can be written at the cursor.
//!
//! The text of the file is the one that the user is typing: the project can have an older one. Everything comes from the
//! text before the cursor, and from what the project knows of the other files.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use c_linker::{FileId, Kind, NameId, Place, Project, View};
use c_parser::{
    Condition, Cursor, CursorKind, Expected, FieldOf, OpenSwitch, UseKind, VisibleName, is_header,
};

use crate::Code;
use crate::attributes::Attributes;
use crate::definition::{Sure, shown_condition};
use crate::expected::{Expected as Wanted, Shape};
use crate::forms::{
    self, ATTRIBUTES, DIRECTIVES, DIRECTIVES_INSIDE, Form, STANDARD_ATTRIBUTES, Waiting,
};
use crate::include::{AddedInclude, Includer, is_for_here};
use crate::known::Known;
use crate::matching::Typed;
use crate::names::{FIRST, Names, tested_in};
use crate::text::Text;
use c_linker::system::is_always;
use c_linker::types::{EnumPlace, FileTypes, Follower, Spot};
use c_linker::words::word_at;

/// With more names than this, the editor has to ask again after the next letter.
const MOST: usize = 100;

/// What is worth a name that the same file declares.
const OWN: f32 = 1.5;

/// About thirty lines.
const NEAR: usize = 1000;

/// What is proposed at a place.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proposals {
    /// The part of the word that is already written: it is replaced.
    pub word: Range<usize>,
    /// The best one first.
    pub list: Vec<Proposal>,
    /// Whether all the names that match are there.
    pub is_complete: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    pub name: String,
    pub kind: ProposalKind,
    /// How a field or a local name is declared.
    pub code: Option<String>,
    /// When it is there, if it isn't always.
    pub when: Option<String>,
    pub place: Option<ProposalPlace>,
    /// The file doesn't include the header that declares it.
    pub is_missing: bool,
    /// The line to add then, when it is clear.
    pub include: Option<AddedInclude>,
    /// What to write instead of the name alone, with the places to fill: the parentheses of a call.
    pub form: Option<Form>,
    /// Its attribute says that something else should be used.
    pub is_old: bool,
}

/// Where a name is declared: [`hover`](crate::hover()) there says the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalPlace {
    pub path: String,
    /// The offset of the name.
    pub start: usize,
    /// The offset is in the text that is being typed, and not in the one that the project has.
    pub is_typed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalKind {
    Local,
    Field,
    Label,
    Function,
    Variable,
    Macro,
    Type,
    Struct,
    Enum,
    EnumValue,
    Keyword,
    /// `while (...) {...}`
    Statement,
    Directive,
    Attribute,
    File,
}

/// Those that start a type or a statement.
const KEYWORDS: [&str; 35] = [
    "auto", "bool", "break", "case", "char", "const", "continue", "default", "do", "double",
    "else", "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register",
    "restrict", "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef",
    "union", "unsigned", "void", "volatile", "while",
];

/// The folders where the compiler looks for the headers of this file, and what each one is worth. For a header, they are
/// those of the files that include it.
fn folders_in_reach(
    project: &Project,
    file: FileId,
    is_local: bool,
    [beside, others]: [f32; 2],
) -> Vec<(&str, f32)> {
    /// The files with the same header often have the same folders.
    const MOST_USERS: usize = 20;
    let path = project.file(file).path();
    let own = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let mut found: Vec<(&str, f32)> = Vec::new();
    if is_local {
        found.push((own, beside));
    }
    let headers = project.headers();
    let view = View::new(project, file);
    let users = view
        .includers()
        .take(MOST_USERS)
        .map(|user| project.file(user).path());
    for path in std::iter::once(path).chain(users) {
        for (folder, is_quoted) in headers.folders_of(path) {
            let is_known = found.iter().any(|(known, _)| *known == folder);
            if (is_local || !is_quoted) && !is_known {
                found.push((folder, others));
            }
        }
    }
    found
}

/// What decides the order.
struct Scored {
    score: f32,
    what: What,
}

/// The texts of the files that were read for a question.
type Texts = HashMap<Spot, Option<Arc<[u8]>>>;

/// A name, before its details are searched: there can be thousands of them.
enum What {
    Ready(Box<Proposal>),
    Project(Place),
    System(Place),
}

/// What is proposed at an offset of a file. `text` is what the editor has, even if the project doesn't know it yet. `None`
/// when nothing can be there, such as in a comment.
pub fn complete(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Proposals> {
    let around = code.around(path).filter(|around| !around.is_system)?;
    let start = c_linker::words::word_start(text, offset);
    if let Some(waiting) = Waiting::find(text, start) {
        let mut completer = Completer::new(code, around.file, text, &(start..offset));
        completer.words(&waiting);
        return Some(completer.end(start..offset));
    }
    let cursor = Cursor::read(text, offset, path, code.project.macros())?;
    let mut completer = Completer::new(code, around.file, text, &cursor.word);
    completer.is_condition = matches!(cursor.kind, CursorKind::Condition);
    let Cursor {
        word,
        kind,
        locals,
        types,
        expected,
    } = cursor;
    match kind {
        CursorKind::Include { is_local } => completer.files(is_local),
        CursorKind::Condition => completer.tested_macros(),
        CursorKind::Label(names) => completer.labels(names),
        CursorKind::Tag(kind) => {
            completer.global_names(&|own| if is_tag(own, kind) { 1.0 } else { 0.0 });
        }
        CursorKind::Name => {
            completer.cases(path, offset);
            completer.statements(word.start);
            completer.set_called(&word);
            completer.expect(offset);
            completer.names(&locals, expected);
        }
        CursorKind::Field(of) => {
            let own = Arc::new(FileTypes::new(types));
            completer.fields(&own, &of);
            // In a call, it is a value for most of the functions.
            if completer.found.is_empty() && matches!(of, FieldOf::Argument(..)) {
                completer.expect(offset);
                completer.set_called(&word);
                completer.names(&locals, expected);
            }
        }
    }
    Some(completer.end(word))
}

/// Whether a declaration is more than `struct a;`.
fn is_whole(project: &Project, place: Place) -> bool {
    let declared = project.declared(place);
    let is_type = matches!(declared.kind, Kind::Struct | Kind::Union | Kind::Enum);
    !is_type || declared.is_defined()
}

fn is_tag(own: Kind, kind: UseKind) -> bool {
    match kind {
        UseKind::Struct => own == Kind::Struct,
        UseKind::Union => own == Kind::Union,
        _ => own == Kind::Enum,
    }
}

/// What is used once in a file is often used again, above all a few lines later.
#[derive(Default)]
struct Written {
    count: u32,
    is_near: bool,
}

/// The words of a text.
fn written<'t>(text: &'t [u8], word: &Range<usize>) -> HashMap<&'t [u8], Written> {
    let mut found: HashMap<_, Written> = HashMap::new();
    let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_' || !byte.is_ascii();
    let mut at = 0;
    while at < text.len() {
        let length = text[at..].iter().take_while(|byte| is_word(byte)).count();
        // The word being typed is not one of them.
        if length > 0 && at != word.start {
            let one = found.entry(&text[at..at + length]).or_default();
            one.count += 1;
            one.is_near |= at < word.start && word.start - at < NEAR;
        }
        at += length.max(1);
    }
    found
}

struct Completer<'c, 'p, 't> {
    code: &'c Code<'p>,
    known: Known<'p>,
    file: FileId,
    text: &'t [u8],
    written: HashMap<&'t [u8], Written>,
    typed: Typed,
    found: Vec<Scored>,
    /// Some names that match are not in the list.
    is_cut: bool,
    /// Before the first letter, only the names that the file already uses: the others would hide them.
    only_written: bool,
    /// The local names: they hide the others.
    hidden: HashSet<Box<str>>,
    /// The type of the value that is being written.
    wanted: Option<Wanted>,
    is_condition: bool,
    /// A function that is accepted there is called.
    is_called: bool,
}

/// The values of the enum of the `switch` around a `case` that is just before an offset, and whether each one is already there.
pub fn values_of_switch(
    code: &Code,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<Vec<(Proposal, bool)>> {
    let around = code.around(path).filter(|around| !around.is_system)?;
    let completer = Completer::new(code, around.file, text, &(offset..offset));
    Some(completer.values_of_switch(path, offset))
}

impl<'c, 'p, 't> Completer<'c, 'p, 't> {
    fn new(code: &'c Code<'p>, file: FileId, text: &'t [u8], word: &Range<usize>) -> Self {
        let typed = String::from_utf8_lossy(&text[word.clone()]);
        Self {
            code,
            known: Known::new(*code),
            file,
            text,
            written: written(text, word),
            typed: Typed::new(&typed),
            found: Vec::new(),
            is_cut: false,
            only_written: false,
            hidden: HashSet::new(),
            wanted: None,
            is_condition: false,
            is_called: false,
        }
    }
}

impl Completer<'_, '_, '_> {
    /// Grows slowly with the number of files that use a name.
    fn frequency(files: usize) -> f32 {
        0.6 + 0.4 * (files.max(1) as f32).log10()
    }

    /// What a name is worth, from what is common to all of them. `None` when it doesn't match.
    fn score(&self, name: &str, files: usize) -> Option<f32> {
        Some(self.typed.quality(name)? * self.weight(name, files))
    }

    /// The same, whatever the letters are.
    fn weight(&self, name: &str, files: usize) -> f32 {
        let here = self.written.get(name.as_bytes()).map_or(1.0, |one| {
            let near = if one.is_near { 1.5 } else { 1.0 };
            near * (2.0 + (one.count as f32).log2())
        });
        let is_hidden = name.starts_with('_') && !self.typed.starts_with("_");
        let hidden = if is_hidden { 0.1 } else { 1.0 };
        Self::frequency(files) * here * hidden
    }

    fn is_wanted(&self, name: &str) -> bool {
        !self.hidden.contains(name)
            && (!self.only_written || self.written.contains_key(name.as_bytes()))
    }

    fn propose(&mut self, score: f32, proposal: Proposal) {
        let what = What::Ready(Box::new(proposal));
        self.found.push(Scored { score, what });
    }

    fn propose_word(&mut self, score: f32, name: &str, kind: ProposalKind) {
        let proposal = Proposal {
            name: name.to_owned(),
            kind,
            code: None,
            when: None,
            place: None,
            is_missing: false,
            include: None,
            form: None,
            is_old: false,
        };
        self.propose(score, proposal);
    }

    /// The paths that the project includes. The first ones are written in the same way, `<` or `"`. Then the others that this
    /// file can include.
    fn files(&mut self, is_local: bool) {
        /// What they are worth: nobody includes them yet.
        const BESIDE: f32 = 0.3;
        const IN_REACH: f32 = 0.05;
        const INSTALLED: f32 = 0.02;
        let included = self.known.cache().included(self.code.project);
        for one in &included.list {
            // The project can already have the start of the path that is being typed.
            if one.files == [self.file] {
                continue;
            }
            let same = one.counts[usize::from(!is_local)];
            let worth = if same > 0 {
                Self::frequency(same)
            } else {
                0.1 * Self::frequency(one.counts[usize::from(is_local)])
            };
            self.file_to_include(&one.path, worth);
        }
        let mut others: HashMap<&str, f32> = HashMap::new();
        for (folder, worth) in
            folders_in_reach(self.code.project, self.file, is_local, [BESIDE, IN_REACH])
        {
            let project = self.code.project;
            let headers = project.files().filter(|&header| header != self.file);
            for path in headers.map(|header| project.file(header).path()) {
                let end = match folder {
                    "" => Some(path),
                    _ => path
                        .strip_prefix(folder)
                        .and_then(|end| end.strip_prefix('/')),
                };
                let end = end.filter(|end| is_header(end) && !end.is_empty());
                if let Some(end) = end {
                    let known = others.entry(end).or_insert(worth);
                    *known = known.max(worth);
                }
            }
        }
        if let Some(system) = self.code.system {
            // Those of a framework are written with `"` too.
            let all = system.headers.keys().map(|path| &**path);
            let all = all.filter(|_| !is_local || system.framework.is_some());
            let installed = system.installed.iter().map(|path| &**path);
            for path in all.chain(installed.filter(|_| !is_local)) {
                others.entry(path).or_insert(INSTALLED);
            }
        }
        for one in &included.list {
            if one.files != [self.file] {
                others.remove(&*one.path);
            }
        }
        for (path, worth) in others {
            self.file_to_include(path, worth);
        }
    }

    fn file_to_include(&mut self, path: &str, worth: f32) {
        let last = path.rsplit('/').next().unwrap_or(path);
        let quality = self.typed.quality(path);
        let quality = quality.or_else(|| Some(self.typed.quality(last)? * 0.5));
        if let Some(quality) = quality {
            self.propose_word(quality * worth, path, ProposalKind::File);
        }
    }

    /// The directives, or the attributes.
    fn words(&mut self, waiting: &Waiting) {
        let typed = self.typed.text().to_owned();
        let typed = typed.as_bytes();
        let mut add = |name: &str, form: Option<Form>, kind: ProposalKind, number: usize| {
            if let Some(quality) = self.typed.quality(name) {
                // `if` is not `ifdef`.
                let whole = if name.as_bytes() == typed { 10.0 } else { 1.0 };
                let score = whole * quality / (1.0 + 0.05 * number as f32);
                self.propose_form(score, name, kind, form);
            }
        };
        match waiting {
            Waiting::Directive { is_inside } => {
                let inside = DIRECTIVES_INSIDE.iter().filter(|_| *is_inside);
                for (number, name) in inside.chain(&DIRECTIVES).enumerate() {
                    add(name, None, ProposalKind::Directive, number);
                }
            }
            Waiting::Attribute { is_standard } => {
                let all = match is_standard {
                    true => &STANDARD_ATTRIBUTES[..],
                    false => &ATTRIBUTES,
                };
                for (number, text) in all.iter().enumerate() {
                    let (name, form) = forms::attribute(text);
                    add(name, form, ProposalKind::Attribute, number);
                }
            }
        }
    }

    fn propose_form(&mut self, score: f32, name: &str, kind: ProposalKind, form: Option<Form>) {
        self.propose_word(score, name, kind);
        if let Some(Scored { what, .. }) = self.found.last_mut()
            && let What::Ready(proposal) = what
        {
            proposal.form = form;
            if kind == ProposalKind::Attribute {
                proposal.code = forms::about_attribute(name).map(str::to_owned);
            }
        }
    }

    /// `while (...) {...}`, where a statement can start.
    fn statements(&mut self, start: usize) {
        /// Just after the word alone.
        const WORTH: f32 = 1.4;
        let before = self.text[..start].trim_ascii_end();
        let is_start = matches!(before.last(), Some(b';' | b'{' | b'}' | b')' | b':'))
            || before.ends_with(b"else");
        if self.typed.is_empty() || !is_start {
            return;
        }
        for word in ["do", "for", "if", "switch", "while"] {
            let form = forms::of_statement(word);
            if let Some(quality) = self.typed.quality(word) {
                self.propose_form(WORTH * quality, word, ProposalKind::Statement, form);
            }
        }
    }

    /// Looks if a function that is written there is called.
    fn set_called(&mut self, word: &Range<usize>) {
        let own = Spot::own(self.file);
        let text = Text::new(self.known.path(own), self.text);
        let is_wanted = |wanted: &Wanted| forms::is_function_wanted(&self.known, own, wanted);
        self.is_called = forms::is_called(&text, word.start, word.end)
            && !self.wanted.as_ref().is_some_and(is_wanted);
    }

    /// Finds the type that is expected. When it is an enum, its values come first.
    fn expect(&mut self, offset: usize) {
        const WORTH: f32 = 20.0;
        self.wanted = Wanted::find(self.code, &self.known, self.file, self.text, offset);
        let enums = self.wanted.iter().flat_map(|wanted| &wanted.enums);
        let values: Vec<Proposal> = enums.flat_map(|place| self.values_in(place)).collect();
        for (number, value) in values.into_iter().enumerate() {
            let files = self.code.project.find_name(&value.name);
            let files = files.map_or(0, |id| self.code.project.used_in(id).len());
            if let Some(score) = self.score(&value.name, files) {
                // Some have hundreds of values, that would hide the variables.
                let order = 1.0 / (1.0 + 0.1 * number as f32);
                self.propose(WORTH * order * score, value);
            }
        }
    }

    /// What a name is worth with the type that is expected.
    fn worth_of_type(&self, wanted: &Wanted, what: &What, texts: &mut Texts) -> f32 {
        let shape = match what {
            What::Ready(proposal) if proposal.kind == ProposalKind::Local => {
                if wanted.declared.as_ref() == Some(&proposal.name) {
                    return 0.05;
                }
                let code = proposal.code.as_ref();
                code.and_then(|code| Shape::new(code, Some(&proposal.name)))
            }
            What::Ready(_) => None,
            What::Project(place) | What::System(place) => {
                let file = Spot {
                    is_system: matches!(what, What::System(_)),
                    file: place.file,
                };
                let project = self.known.project_of(file);
                let declared = project.declared(*place);
                if !matches!(declared.kind, Kind::Function | Kind::Variable) {
                    // The values of the right enum are already there.
                    let is_other = declared.kind == Kind::EnumValue && !wanted.enums.is_empty();
                    let is_null = wanted.is_pointer() && project.name_of(*place) == "NULL";
                    return match (is_other, is_null) {
                        (true, _) => 0.5,
                        (_, true) => 2.0,
                        _ => 1.0,
                    };
                }
                let text = texts.entry(file).or_insert_with(|| self.known.text(file));
                // An array has its brackets after the name.
                const AFTER: usize = 32;
                let end = declared.range().end.min(declared.word().end + AFTER);
                let code = text
                    .as_ref()
                    .and_then(|text| text.get(declared.range().start..end));
                let code = code.map(String::from_utf8_lossy);
                code.and_then(|code| Shape::new(&code, Some(project.name_of(*place))))
            }
        };
        wanted.worth(shape.as_ref())
    }

    /// After `case`: the values of the enum. Those that the `switch` already has come last.
    fn cases(&mut self, path: &str, offset: usize) {
        const FIRST: f32 = 1000.0;
        const USED: f32 = 0.01;
        for (number, (value, is_used)) in
            self.values_of_switch(path, offset).into_iter().enumerate()
        {
            let Some(quality) = self.typed.quality(&value.name) else {
                continue;
            };
            // The word that is being typed is one of them.
            let is_used = is_used && value.name != self.typed.text();
            let order = 1.0 / (1.0 + 0.01 * number as f32);
            let used = if is_used { USED } else { 1.0 };
            self.propose(FIRST * quality * order * used, value);
        }
    }

    /// The values of the enum of a `switch`, and whether each one already has its `case`.
    fn values_of_switch(&self, path: &str, offset: usize) -> Vec<(Proposal, bool)> {
        let Some(open) = OpenSwitch::read(self.text, offset) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for place in self.enums_of(path, &open.value) {
            found.extend(self.values_in(&place));
        }
        if found.is_empty() {
            // The value can be an `int`: the first `case` says which enum it is.
            let mut cases = open.cases.iter();
            found = cases
                .find_map(|name| self.with_same_enum(name))
                .unwrap_or_default();
        }
        let is_used = |value: &Proposal| open.cases.iter().any(|name| **name == value.name);
        found
            .into_iter()
            .map(|value| {
                let is_used = is_used(&value);
                (value, is_used)
            })
            .collect()
    }

    /// The enums that the value of a `switch` can be.
    fn enums_of(&self, path: &str, value: &Range<usize>) -> Vec<EnumPlace> {
        // `switch (a) {` becomes `(a).`: the reading of a field says what `a` is.
        let word = self.text[..value.start].trim_ascii_end().len();
        let Some(word) = word.checked_sub(b"switch".len()) else {
            return Vec::new();
        };
        let mut text = self.text[..value.end].to_vec();
        text[word..value.start].fill(b' ');
        text.push(b'.');
        let macros = self.code.project.macros();
        let cursor = Cursor::read(&text, text.len(), path, macros);
        let Some((CursorKind::Field(of), types)) = cursor.map(|found| (found.kind, found.types))
        else {
            return Vec::new();
        };
        let own = Spot::own(self.file);
        let types = Arc::new(FileTypes::new(types));
        Follower::new(&self.known, Some((own, types))).enums(own, &of)
    }

    fn values_in(&self, place: &EnumPlace) -> Vec<Proposal> {
        let path = self.known.path(place.file);
        let proposal = |name: String, start: usize, when: Option<String>| Proposal {
            name,
            kind: ProposalKind::EnumValue,
            code: None,
            when,
            place: Some(ProposalPlace {
                path: path.to_owned(),
                start,
                is_typed: place.is_typed,
            }),
            is_missing: false,
            include: None,
            form: None,
            is_old: false,
        };
        if place.is_typed {
            let text = Text::new(path, self.text);
            let found = text.words_of_list(place.range.clone()).into_iter();
            return found
                .map(|(start, name)| proposal(name, start, None))
                .collect();
        }
        let project = self.known.project_of(place.file);
        let values = project.places(place.file.file);
        let values = values.map(|place| (place, project.declared(place)));
        let values = values.filter(|(_, declared)| {
            declared.kind == Kind::EnumValue && place.range.contains(&declared.start())
        });
        let values = values.map(|(one, declared)| {
            let when = (!place.file.is_system).then(|| project.condition(one));
            let when = when.and_then(|when| shown_condition(&when));
            proposal(project.name_of(one).to_owned(), declared.start(), when)
        });
        values.collect()
    }

    /// The values of the enum that has this one.
    fn with_same_enum(&self, name: &str) -> Option<Vec<Proposal>> {
        let project = self.code.project;
        let mut places = project.declared_as(project.find_name(name)?).iter();
        let place = places.find(|&&place| project.declared(place).kind == Kind::EnumValue)?;
        let file = Spot::own(place.file);
        let bytes = self.known.text(file)?;
        let text = Text::new(self.known.path(file), &bytes);
        Some(self.values_in(&EnumPlace {
            file,
            range: text.braces_around(project.declared(*place).start())?,
            is_typed: false,
        }))
    }

    fn labels(&mut self, names: Vec<Box<str>>) {
        for name in names {
            if let Some(quality) = self.typed.quality(&name) {
                self.propose_word(quality, &name, ProposalKind::Label);
            }
        }
    }

    fn fields(&mut self, own: &Arc<FileTypes>, of: &FieldOf) {
        let own_file = Spot::own(self.file);
        let project = self.code.project;
        let follower = Follower::new(&self.known, Some((own_file, own.clone())));
        let all = follower.all_fields(own_file, of);
        let files: BTreeSet<Spot> = all.iter().map(|(file, ..)| *file).collect();
        let mut known: HashSet<Box<str>> = HashSet::new();
        let mut found: Vec<(f32, Box<str>, Spot, usize)> = Vec::new();
        let mut propose = |name: Box<str>, worth: f32, file: Spot, at: usize| {
            let used = project.find_name(&name);
            let used = used.map(|id| project.with_field(id).len());
            if let Some(score) = self.score(&name, used.unwrap_or_default()) {
                found.push((score * worth, name, file, at));
            }
        };
        for (number, (file, field, sure)) in all.into_iter().enumerate() {
            if let Some(name) = field.name.filter(|name| known.insert(name.clone())) {
                // The first ones of a structure are the most important ones.
                let order = 1.0 / (1.0 + 0.01 * number as f32);
                let sure = if sure == Sure::CantTell { 0.5 } else { 1.0 };
                propose(name, order * sure, file, field.at);
            }
        }
        // `#define sk_family __sk_common.skc_family`, next to the structure: it is written as a field.
        for file in files {
            let is_own = file == own_file;
            let types = if is_own {
                Some(own.clone())
            } else {
                self.known.file(file)
            };
            let text = if is_own {
                Some(self.text.into())
            } else {
                self.known.text(file)
            };
            let (Some(types), Some(text)) = (types, text) else {
                continue;
            };
            for (_, at) in types
                .macros_of_fields()
                .filter(|(field, _)| known.contains(*field))
            {
                let name = String::from_utf8_lossy(&text[word_at(&text, at)]);
                propose(name.into(), 0.8, file, at);
            }
        }
        found.sort_by(|(one, ..), (other, ..)| other.total_cmp(one));
        self.is_cut |= found.len() > MOST;
        found.truncate(MOST);
        // Cutting a big header into words takes longer than all the rest.
        let bytes: HashMap<Spot, Arc<[u8]>> = found
            .iter()
            .map(|(_, _, file, _)| *file)
            .collect::<HashSet<Spot>>()
            .into_iter()
            .filter_map(|file| {
                let is_own = file == own_file;
                let own = is_own.then(|| Arc::from(self.text));
                Some((file, own.or_else(|| self.known.text(file))?))
            })
            .collect();
        let texts: HashMap<Spot, Text> = bytes
            .iter()
            .map(|(&file, bytes)| (file, Text::new(self.known.path(file), bytes)))
            .collect();
        let proposals = found.into_iter().map(|(score, name, file, at)| {
            let is_known = !file.is_system && file != own_file;
            let when = is_known.then(|| project.condition_at(file.file, at));
            let proposal = Proposal {
                name: name.into(),
                kind: ProposalKind::Field,
                code: texts.get(&file).map(|text| text.of_local(at)),
                when: when.and_then(shown_condition),
                place: Some(ProposalPlace {
                    path: self.known.path(file).to_owned(),
                    start: at,
                    is_typed: file == own_file,
                }),
                is_missing: false,
                include: None,
                form: None,
                is_old: false,
            };
            (score, proposal)
        });
        for (score, proposal) in proposals.collect::<Vec<_>>() {
            self.propose(score, proposal);
        }
    }

    fn names(&mut self, locals: &[VisibleName], expected: Expected) {
        let path = self.code.project.file(self.file).path();
        let text = Text::new(path, self.text);
        for local in locals {
            let Some(score) = self.score(&local.name, 1) else {
                continue;
            };
            let start = local.declared.first().copied();
            let proposal = Proposal {
                name: local.name.to_string(),
                kind: if local.is_type {
                    ProposalKind::Type
                } else {
                    ProposalKind::Local
                },
                code: start.map(|start| text.of_local(start)),
                when: None,
                place: start.map(|start| ProposalPlace {
                    path: path.to_owned(),
                    start,
                    is_typed: true,
                }),
                is_missing: false,
                include: None,
                form: None,
                is_old: false,
            };
            self.propose(score * 4.0, proposal);
        }
        for keyword in KEYWORDS {
            if let Some(quality) = self.typed.quality(keyword) {
                self.propose_word(quality * 1.5, keyword, ProposalKind::Keyword);
            }
        }
        self.only_written = self.typed.is_empty();
        self.hidden = locals.iter().map(|one| one.name.clone()).collect();
        self.global_names(&|kind| kind_score(kind, expected));
    }

    /// The names that are declared outside the functions, in the project and in the system.
    fn global_names(&mut self, worth: &dyn Fn(Kind) -> f32) {
        let project = self.code.project;
        // The names of the headers that are not included come with the third letter.
        self.is_cut |= self.typed.len() < FIRST;
        let own = std::iter::once(self.file);
        let own = Names::declared_in(project, own, |_| true);
        let headers = self.known.cache().names_of_headers(project, self.file);
        for (names, near) in [(&own, OWN), (&*headers, 1.0)] {
            for (quality, name, one) in names.matching(&self.typed) {
                // The project can have an older text, or the start of the word that is being typed.
                let is_there = near != OWN || self.written.contains_key(name.as_bytes());
                let worth = worth(one.kind);
                if worth > 0.0 && is_there && self.is_wanted(name) {
                    let weight = self.weight(name, project.used_in(one.id).len());
                    let score = quality * weight * near * worth;
                    let what = What::Project(one.place);
                    self.found.push(Scored { score, what });
                }
            }
        }
        if self.typed.len() >= FIRST {
            self.missing_names(worth);
        }
        let Some(system) = self.code.system else {
            return;
        };
        let seen = self.known.seen_of_system(&system.linked(), self.file);
        let names = self.known.cache().names_of_system(&system, seen);
        for (quality, name, one) in names.matching(&self.typed) {
            let worth = worth(one.kind);
            if worth > 0.0 && self.is_wanted(name) {
                let score = quality * self.weight_in_system(name) * worth;
                let what = What::System(one.place);
                self.found.push(Scored { score, what });
            }
        }
    }

    /// Those that start with the letters, in the headers that the file doesn't include, or that only the build defines.
    fn missing_names(&mut self, worth: &dyn Fn(Kind) -> f32) {
        const FAR: f32 = 0.1;
        let project = self.code.project;
        let index = self.known.cache().index(project);
        let macros = worth(Kind::Macro);
        let tested = self.known.cache().tested(project);
        let mut in_project = HashSet::new();
        for id in index.starting_with(project, self.typed.text()) {
            let name = project.name(id);
            if !self.is_wanted(name) {
                continue;
            }
            let quality = self.typed.quality(name).unwrap_or_default();
            let users = project.used_in(id);
            let score = quality * self.weight(name, users.len());
            let declared = project.declared_as(id);
            // The build gives it: `CONFIG_SMP` is defined nowhere.
            if declared.is_empty() && macros > 0.0 && tested.binary_search(&id).is_ok() {
                self.propose_word(score * macros, name, ProposalKind::Macro);
                continue;
            }
            let mut places = declared.iter().filter(|place| {
                worth(project.declared(**place).kind) > 0.0
                    && is_header(project.file(place.file).path())
            });
            // `struct stat;` is not the one that is wanted, nor what is only for Windows.
            let is_here = |place: &&Place| is_for_here(project, **place);
            let mut best = places.clone().filter(is_here);
            let place = best.clone().find(|&&place| is_whole(project, place));
            let place = place.or_else(|| best.next());
            if place.is_some() {
                in_project.insert(name);
            }
            if let Some(&place) = place.or_else(|| places.next()) {
                let score = score * worth(project.declared(place).kind) * FAR;
                let what = What::Project(place);
                self.found.push(Scored { score, what });
            }
        }
        let Some(system) = self.code.system else {
            return;
        };
        // Those of the headers that no file includes yet.
        let is_new = |header: &str| {
            let mut installed = system.installed.iter();
            system.header(header).is_none() && installed.any(|one| **one == *header)
        };
        let new: HashSet<&str> = forms::headers().filter(|one| is_new(one)).collect();
        for one in forms::library().filter(|one| new.contains(one.header)) {
            let kind = match one.call {
                Some(_) => Kind::Function,
                None => Kind::Macro,
            };
            let is_known = [project, system.project].iter().any(|project| {
                let id = project.find_name(one.name);
                id.is_some_and(|id| !project.declared_as(id).is_empty())
            });
            if is_known || !self.typed.is_start_of(one.name) || !self.is_wanted(one.name) {
                continue;
            }
            let quality = self.typed.quality(one.name).unwrap_or_default();
            let score = quality * self.weight_in_system(one.name) * worth(kind) * FAR;
            if score <= 0.0 {
                continue;
            }
            let form = one.call.filter(|_| self.is_called);
            let form = form.map(|takes| forms::of_call(one.name, takes));
            self.propose_form(score, one.name, kind_of(kind), form);
            if let Some(Scored { what, .. }) = self.found.last_mut()
                && let What::Ready(proposal) = what
            {
                proposal.is_missing = true;
            }
        }
        for (id, name) in system.project.names_from(0) {
            let is_wanted = self.typed.is_start_of(name) && self.is_wanted(name);
            if !is_wanted || in_project.contains(name) {
                continue;
            }
            let places = system.project.declared_as(id).iter().filter(|&&place| {
                worth(system.project.declared(place).kind) > 0.0
                    && is_for_here(system.project, place)
            });
            // A header can have a macro in front of the function of another one.
            let place = places.max_by_key(|&&place| {
                let is_macro = system.project.declared(place).kind == Kind::Macro;
                (!is_macro, std::cmp::Reverse(place))
            });
            if let Some(&place) = place {
                let quality = self.typed.quality(name).unwrap_or_default();
                let worth = worth(system.project.declared(place).kind);
                let score = quality * self.weight_in_system(name) * worth * FAR;
                let what = What::System(place);
                self.found.push(Scored { score, what });
            }
        }
    }

    /// The headers of the system have thousands of names that the project never uses.
    fn weight_in_system(&self, name: &str) -> f32 {
        let project = self.code.project;
        let used = project.find_name(name);
        let used = used.map_or(0, |id| project.used_in(id).len());
        let framework = self.code.system.and_then(|system| system.framework);
        let used = used + framework.map_or(0, |one| one.count_uses(name));
        let rare = if used == 0 { 0.3 } else { 1.0 };
        rare * self.weight(name, used)
    }

    fn tested_macros(&mut self) {
        let project = self.code.project;
        if let Some(quality) = self.typed.quality("defined") {
            self.propose_word(2.0 * quality, "defined", ProposalKind::Keyword);
        }
        let everywhere = self.known.cache().tested(project);
        let mut tested: Vec<NameId> = everywhere.to_vec();
        // Those of this file can be newer.
        let here: HashSet<NameId> = tested_in(project, self.file).collect();
        tested.extend(&here);
        tested.sort();
        tested.dedup();
        for &id in &tested {
            let name = project.name(id);
            let Some(quality) = self.typed.quality(name) else {
                continue;
            };
            // The project can already have the start of the word that is being typed.
            let users = project.used_in(id);
            let is_there = users.iter().any(|&user| user != self.file);
            if !is_there && !self.written.contains_key(name.as_bytes()) {
                continue;
            }
            // Whether the file uses the name elsewhere says nothing.
            let near = if here.contains(&id) { 2.0 } else { 1.0 };
            let score = quality * Self::frequency(users.len()) * near * 3.0;
            let mut places = project.declared_as(id).iter();
            match places.find(|&&place| project.declared(place).kind == Kind::Macro) {
                Some(&place) => {
                    let what = What::Project(place);
                    self.found.push(Scored { score, what });
                }
                None => self.propose_word(score, name, ProposalKind::Macro),
            }
        }
        let own = std::iter::once(self.file);
        let own = Names::declared_in(project, own, |_| true);
        let headers = self.known.cache().names_of_headers(project, self.file);
        for names in [&own, &*headers] {
            for (quality, name, one) in names.matching(&self.typed) {
                if one.kind == Kind::Macro && tested.binary_search(&one.id).is_err() {
                    let score = quality * self.weight(name, project.used_in(one.id).len()) * 0.3;
                    let what = What::Project(one.place);
                    self.found.push(Scored { score, what });
                }
            }
        }
    }

    fn end(mut self, word: Range<usize>) -> Proposals {
        let found = std::mem::take(&mut self.found);
        let mut found: Vec<(f32, &str, &What)> = found
            .iter()
            .map(|one| (one.score, self.name_of(&one.what), &one.what))
            .collect();
        let is_form =
            |what: &What| matches!(what, What::Ready(one) if one.kind == ProposalKind::Statement);
        // With the same score, the shortest name, then the order of the letters: always the same list. What the project
        // has is before what the system has.
        let order = |one: &(f32, &str, &What), other: &(f32, &str, &What)| {
            let key = |(_, name, what): &(f32, &str, &What)| (name.len(), rank(what));
            let by_name = key(one).cmp(&key(other)).then(one.1.cmp(other.1));
            other.0.total_cmp(&one.0).then(by_name)
        };
        // The same name can be there several times: as a local name, as a macro and as a function...
        let some = 4 * MOST;
        let mut count = found.len();
        if count > some {
            found.select_nth_unstable_by(some, order);
            found.truncate(some);
        }
        if let Some(wanted) = &self.wanted {
            let mut texts = Texts::new();
            for (score, _, what) in &mut found {
                *score *= self.worth_of_type(wanted, what, &mut texts);
            }
        }
        found.sort_by(order);
        let mut known = HashSet::new();
        found.retain(|(_, name, what)| known.insert((*name, is_form(what))));
        if count <= some {
            count = found.len();
        }
        found.truncate(MOST);
        // An old name comes after the others.
        const OLD: f32 = 0.3;
        let attributes = Attributes::new(&self.known);
        let found = found.into_iter().map(|(score, _, what)| {
            let is_old = self.is_old(&attributes, what);
            (if is_old { OLD * score } else { score }, is_old, what)
        });
        let mut found: Vec<_> = found.collect();
        found.sort_by(|one, other| other.0.total_cmp(&one.0));
        let includer = Includer::new(&self.known, self.file, self.text, word.start);
        let list = found.into_iter().map(|(_, is_old, what)| Proposal {
            is_old,
            ..self.ready(what, &includer)
        });
        Proposals {
            word,
            list: list.collect(),
            is_complete: count <= MOST && !self.is_cut,
        }
    }

    fn name_of<'w>(&'w self, what: &'w What) -> &'w str {
        match what {
            What::Ready(proposal) => &proposal.name,
            What::Project(place) => self.code.project.name_of(*place),
            What::System(place) => {
                let system = self.code.system.expect("it has the place");
                system.project.name_of(*place)
            }
        }
    }

    /// Whether the attribute of a name says that something else should be used.
    fn is_old(&self, attributes: &Attributes, what: &What) -> bool {
        let (place, is_system) = match what {
            What::Ready(_) => return false,
            What::Project(place) => (*place, false),
            What::System(place) => (*place, true),
        };
        let file = Spot {
            is_system,
            file: place.file,
        };
        let project = self.known.project_of(file);
        let declared = project.declared(place);
        // The header can say it, and not the definition.
        let same = project.declared_as(declared.name()).iter();
        let same = same
            .filter(|other| other.file == place.file || project.sees(place.file, other.file))
            .take(4);
        same.copied().chain([place]).any(|place| {
            let file = Spot {
                file: place.file,
                ..file
            };
            attributes.is_old(file, place, self.file)
        })
    }

    fn ready(&self, what: &What, includer: &Includer) -> Proposal {
        let (project, place) = match what {
            What::Ready(proposal) => {
                let mut proposal = Proposal::clone(proposal);
                if proposal.is_missing {
                    let one = forms::library().find(|one| one.name == proposal.name);
                    proposal.include = one.and_then(|one| includer.for_installed(one.header));
                }
                return proposal;
            }
            What::Project(place) => (self.code.project, *place),
            What::System(place) => {
                let system = self.code.system.expect("it has the place");
                (system.project, *place)
            }
        };
        let declared = project.declared(place);
        let is_missing = match what {
            What::System(_) => {
                let system = self.code.system.expect("it has the place");
                !self
                    .known
                    .seen_of_system(&system.linked(), self.file)
                    .contains(&place.file)
            }
            _ => !declared.is_from_build() && !project.sees(self.file, place.file),
        };
        // In an `#if`, a macro is often tested because it can be missing.
        let include = Some(()).filter(|()| is_missing && !self.is_condition);
        let include = include.and_then(|()| match what {
            What::System(_) => {
                let found = includer.for_standard(project.name_of(place));
                found.or_else(|| includer.for_system(&self.code.system?, place))
            }
            _ => {
                let found = includer.for_project(place);
                found.or_else(|| includer.for_standard(project.name_of(place)))
            }
        });
        let is_written = include
            .as_ref()
            .is_some_and(|include| includer.has(include));
        let is_missing = is_missing && !is_written;
        let file = Spot {
            is_system: matches!(what, What::System(_)),
            file: place.file,
        };
        let form = Some(()).filter(|()| self.is_called);
        let form = form.and_then(|()| forms::takes_something(&self.known, file, place));
        let form = form.map(|takes| forms::of_call(project.name_of(place), takes));
        Proposal {
            is_old: false,
            name: project.name_of(place).to_owned(),
            kind: kind_of(declared.kind),
            code: None,
            when: matches!(what, What::Project(_))
                .then(|| self.condition(declared.name()))
                .flatten()
                .filter(|_| !is_missing),
            place: Some(ProposalPlace {
                path: project.file(place.file).path().to_owned(),
                start: declared.start(),
                is_typed: false,
            }),
            is_missing,
            include: include.filter(|_| is_missing),
            form,
        }
    }

    /// When a name is there, in the files that this one sees. Only for those that are shown: it takes longer.
    fn condition(&self, id: NameId) -> Option<String> {
        let project = self.code.project;
        let places = project.declared_as(id).iter();
        let seen = places.filter(|place| project.sees(self.file, place.file));
        let conditions: Vec<Condition> = seen
            .map(|&place| project.condition(place).into_owned())
            .collect();
        if conditions.is_empty() {
            return None;
        }
        let when = Condition::any(conditions);
        let is_always = is_always(&when, &mut Vec::new());
        (!is_always).then(|| shown_condition(&when)).flatten()
    }
}

fn rank(what: &What) -> u8 {
    match what {
        What::Ready(_) => 0,
        What::Project(_) => 1,
        What::System(_) => 2,
    }
}

/// How likely a kind of name is at a place. 0 when it is never there: `struct a` is not `a`.
fn kind_score(kind: Kind, expected: Expected) -> f32 {
    let is_type = kind == Kind::Typedef;
    match kind {
        Kind::Struct | Kind::Union | Kind::Enum => 0.0,
        Kind::Macro => 0.7,
        _ => match expected {
            Expected::Any => 1.0,
            Expected::Type => {
                if is_type {
                    1.5
                } else {
                    0.2
                }
            }
            Expected::Value => {
                if is_type {
                    0.2
                } else {
                    1.2
                }
            }
        },
    }
}

fn kind_of(kind: Kind) -> ProposalKind {
    match kind {
        Kind::Function => ProposalKind::Function,
        Kind::Variable => ProposalKind::Variable,
        Kind::Macro => ProposalKind::Macro,
        Kind::Typedef => ProposalKind::Type,
        Kind::Struct | Kind::Union => ProposalKind::Struct,
        Kind::Enum => ProposalKind::Enum,
        Kind::EnumValue => ProposalKind::EnumValue,
    }
}
