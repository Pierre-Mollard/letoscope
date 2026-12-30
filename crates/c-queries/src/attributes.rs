//! What the attributes say of a function, a variable or a type: `__attribute__((deprecated))`, `[[nodiscard]]`, or a macro
//! of the project such as `__must_check`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use c_linker::system::value;
use c_linker::types::Spot;
use c_linker::{FileId, Kind, Place, Project, Used, View};
use c_parser::{Condition, Source, Token, TokenKind};

use crate::known::Known;

/// What an attribute means, when it changes how the name is used.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Meaning {
    /// With the text that says what to use instead, when there is one.
    Old(Option<String>),
    /// The result of the function can't be ignored.
    MustUse,
    /// The function never gives the hand back.
    NoReturn,
    /// The text of `printf` or of `scanf`, and the first value for it, counted from 1. No value for `vprintf`.
    Format {
        is_read: bool,
        text: usize,
        first: Option<usize>,
    },
}

impl Meaning {
    /// As a sentence of `K`.
    pub fn shown(&self) -> Option<String> {
        Some(match self {
            Self::Old(None) => "Old: something else should be used.".to_owned(),
            Self::Old(Some(text)) => format!("Old: {text}"),
            Self::MustUse => "Its result must be used.".to_owned(),
            Self::NoReturn => "It never returns.".to_owned(),
            Self::Format { .. } => return None,
        })
    }

    fn new(name: &str, arguments: Option<&str>) -> Option<Self> {
        let list = || -> Vec<&str> {
            let list = arguments.unwrap_or_default().split(',');
            list.map(str::trim).collect()
        };
        Some(match plain(name) {
            "deprecated" => Self::Old(arguments.and_then(text_of)),
            "warn_unused_result" | "nodiscard" => Self::MustUse,
            "noreturn" | "_Noreturn" => Self::NoReturn,
            "format" => {
                let list = list();
                let kind = plain(list.first()?);
                // `gnu_printf`, `ms_printf`
                let is_read = kind.ends_with("scanf");
                if !is_read && !kind.ends_with("printf") {
                    return None;
                }
                let number = |at: usize| list.get(at)?.parse::<usize>().ok();
                Self::Format {
                    is_read,
                    text: number(1)?,
                    first: number(2).filter(|first| *first > 0),
                }
            }
            _ => return None,
        })
    }
}

/// `deprecated` for `__deprecated__`.
pub fn plain(name: &str) -> &str {
    let inside = name.strip_prefix("__");
    inside
        .and_then(|name| name.strip_suffix("__"))
        .unwrap_or(name)
}

/// The text in some arguments: `"since " "7.76.0. " "Use curl_mime_init()"`.
fn text_of(code: &str) -> Option<String> {
    let source = Source::new(code.as_bytes());
    let mut text = String::new();
    for token in source.tokens() {
        if token.kind == TokenKind::String {
            let one = source.text(&token);
            let one = String::from_utf8_lossy(&one);
            text.push_str(one.trim_start_matches('L').trim_matches('"'));
        }
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

impl Attribute {
    pub fn is_old(&self) -> bool {
        matches!(self.meaning, Meaning::Old(_))
    }

    /// Whether a file, or one of its headers, turns it off.
    fn is_off(&self, project: &Project, user: FileId) -> bool {
        self.unless
            .iter()
            .any(|name| is_defined(project, user, name))
    }
}

/// The attributes of a declaration.
type AttributeList = Rc<Vec<Attribute>>;

/// More macros than this in each other is a mistake.
const DEEPEST: usize = 6;

/// Finds the attributes, and keeps what each macro means.
pub struct Attributes<'c, 'p> {
    known: &'c Known<'p>,
    /// The macros that are attributes, by their name: their parameters, and their texts.
    macros: RefCell<HashMap<String, Macros>>,
    places: RefCell<HashMap<(Spot, Place), AttributeList>>,
    texts: RefCell<HashMap<Spot, Option<Arc<[u8]>>>>,
}

type Macros = Rc<Vec<AsMacro>>;

/// A macro that can be an attribute.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AsMacro {
    parameters: Option<Vec<String>>,
    text: String,
    unless: Vec<String>,
}

/// An attribute of a declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    pub meaning: Meaning,
    /// The macros that turn it off when they are defined: `OPENSSL_SUPPRESS_DEPRECATED`.
    pub unless: Vec<String>,
}

impl<'c, 'p> Attributes<'c, 'p> {
    pub fn new(known: &'c Known<'p>) -> Self {
        Self {
            known,
            macros: RefCell::default(),
            places: RefCell::default(),
            texts: RefCell::default(),
        }
    }

    pub(crate) fn text(&self, file: Spot) -> Option<Arc<[u8]>> {
        let mut texts = self.texts.borrow_mut();
        let found = texts.entry(file).or_insert_with(|| self.known.text(file));
        found.clone()
    }

    /// What the attributes of a declaration say. The one of another `#if` side of a macro counts too.
    pub fn of(&self, file: Spot, place: Place) -> AttributeList {
        if let Some(found) = self.places.borrow().get(&(file, place)) {
            return found.clone();
        }
        let found = Rc::new(self.find(file, place).unwrap_or_default());
        self.places
            .borrow_mut()
            .insert((file, place), found.clone());
        found
    }

    /// Whether something else should be used instead of what a place declares. `user` is a file of the project that uses it.
    pub fn is_old(&self, file: Spot, place: Place, user: FileId) -> bool {
        let project = self.known.code.project;
        let found = self.of(file, place);
        found
            .iter()
            .any(|one| one.is_old() && !one.is_off(project, user))
    }

    fn find(&self, file: Spot, place: Place) -> Option<Vec<Attribute>> {
        /// The attributes are not far from the name.
        const FAR: usize = 3000;
        let declared = self.known.project_of(file).declared(place);
        if matches!(declared.kind, Kind::Macro) {
            return None;
        }
        let bytes = self.text(file)?;
        let (range, word) = (declared.range(), declared.word());
        let mut start = range.start.max(word.start.saturating_sub(FAR));
        // `[[nodiscard]] int name(void);`
        let ahead = &bytes[..start];
        let double = |code: &[u8], bracket: u8| {
            let inside = code.trim_ascii_end().strip_suffix(&[bracket]);
            let is_double = inside.is_some_and(|code| code.trim_ascii_end().ends_with(&[bracket]));
            inside
                .filter(|_| is_double)
                .map(|code| code.trim_ascii_end().len() - 1)
        };
        if double(ahead, b']').is_some() {
            let least = start.saturating_sub(FAR);
            let mut open = (least..start).rev();
            let open = open.find_map(|end| double(&bytes[..end], b'['));
            start = open.unwrap_or(start);
        }
        // `typedef struct { ... } name;`
        let before = bytes.get(start..word.start)?;
        if let Some(last) = before.iter().rposition(|byte| *byte == b'}')
            && declared.kind == Kind::Typedef
        {
            start += last + 1;
        }
        let is_value = declared.kind == Kind::EnumValue;
        // What is after the name of a value isn't in its range.
        let last = if is_value { bytes.len() } else { range.end };
        let end = last.min(word.end + FAR);
        if is_value {
            start = word.start;
            let next = bytes.get(word.end..end)?.trim_ascii_start().first();
            if matches!(next, None | Some(b',' | b'=' | b'}')) {
                return None;
            }
        }
        let code = bytes.get(start..end)?;
        Some(self.in_code(file, code, word.start - start..word.end - start))
    }

    /// `name` is where the name that they describe is.
    pub(crate) fn in_code(&self, file: Spot, code: &[u8], name: Range<usize>) -> Vec<Attribute> {
        let code = String::from_utf8_lossy(code);
        let mut found = Vec::new();
        self.read(file, &code, name, DEEPEST, &mut found);
        let mut kept: Vec<Attribute> = Vec::new();
        for one in found {
            // Two sides of an `#if`: one of them can have no text.
            let same = kept
                .iter_mut()
                .find(|other| match (&other.meaning, &one.meaning) {
                    (Meaning::Old(_), Meaning::Old(_)) => true,
                    (other, one) => other == one,
                });
            match same {
                Some(same) if same.meaning == Meaning::Old(None) => *same = one,
                Some(_) => {}
                None => kept.push(one),
            }
        }
        kept
    }

    /// What the declarations that the file sees say of a name.
    pub fn of_use(&self, view: &View, used: &Used) -> Vec<Attribute> {
        let project = self.known.code.project;
        let Some(links) = view.links(used) else {
            return Vec::new();
        };
        let places = links.list.iter().map(|link| link.place);
        let mut found: Vec<Attribute> = Vec::new();
        let mut is_known = false;
        for place in places.chain(links.declared.iter().copied()) {
            is_known = true;
            if !project.sees(view.id(), place.file) && place.file != view.id() {
                continue;
            }
            for one in self.of(Spot::own(place.file), place).iter() {
                if !found.contains(one) {
                    found.push(one.clone());
                }
            }
        }
        if !is_known {
            let name = project.name(used.name());
            let system = self
                .known
                .in_system(Spot::own(view.id()), name, used.kind, |_| true);
            for (place, _) in system.places.iter().filter(|_| system.is_seen) {
                let file = Spot {
                    is_system: true,
                    file: place.file,
                };
                found.extend(self.of(file, *place).iter().cloned());
            }
            found.dedup();
        }
        found.retain(|one| !one.is_off(project, view.id()));
        found
    }

    /// What a macro means when it is written as an attribute. Nothing for a macro that isn't one.
    pub fn of_macro(&self, file: Spot, name: &str) -> Vec<Attribute> {
        self.in_code(file, name.as_bytes(), usize::MAX..usize::MAX)
    }

    /// Finds the attributes of a declaration.
    fn read(
        &self,
        file: Spot,
        code: &str,
        name: Range<usize>,
        deepest: usize,
        found: &mut Vec<Attribute>,
    ) {
        let source = Source::new(code.as_bytes());
        let tokens: Vec<Token> = source
            .tokens()
            .into_iter()
            .filter(|token| token.kind.is_significant() || token.kind == TokenKind::Newline)
            .collect();
        let raw = |at: usize| &code[tokens[at].start()..tokens[at].end()];
        // The place of the bracket that closes the one of a place.
        let close = |open: usize| {
            let mut depth = 0;
            (open..tokens.len()).find(|&at| {
                match raw(at) {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    _ => {}
                }
                depth == 0
            })
        };
        let next =
            |at: usize| (at + 1..tokens.len()).find(|&at| tokens[at].kind != TokenKind::Newline);
        let is = |at: Option<usize>, text: &str| at.is_some_and(|at| raw(at) == text);
        let mut at = 0;
        let mut is_line_start = true;
        // Those of the type, before the first comma.
        let mut of_type = None;
        while at < tokens.len() {
            let token = &tokens[at];
            let is_first = std::mem::replace(&mut is_line_start, false);
            if token.kind == TokenKind::Newline {
                is_line_start = true;
                at += 1;
                continue;
            }
            // The lines of an `#if` around a part.
            if raw(at) == "#" && is_first {
                let is_end = |token: &Token| token.kind == TokenKind::Newline;
                let length = tokens[at..].iter().position(is_end);
                at += length.unwrap_or(tokens.len() - at);
                continue;
            }
            let is_after = token.start() >= name.end;
            let after = next(at);
            match raw(at) {
                ";" | "=" | "}" if is_after => return,
                "," if is_after => return,
                // `int a, __attribute__((deprecated)) b, name;`
                "," => {
                    let count = *of_type.get_or_insert(found.len());
                    found.truncate(count);
                    at += 1;
                }
                "{" if is_after => return,
                "(" | "{" => {
                    // `int (*name)(void)`, but not the parameters.
                    let Some(end) = close(at) else {
                        return;
                    };
                    let has_name = token.start() < name.start && tokens[end].start() >= name.end;
                    at = if has_name { at } else { end } + 1;
                }
                "[" => {
                    let end = close(at).unwrap_or(at);
                    if is(after, "[") {
                        let inside = after.map_or(at, |after| after + 1)..end.saturating_sub(1);
                        if inside.start < inside.end {
                            let from = tokens[inside.start].start();
                            list(&code[from..tokens[inside.end - 1].end()], found);
                        }
                    }
                    at = end + 1;
                }
                "__attribute__" | "__attribute" | "__declspec" if is(after, "(") => {
                    let open = after.unwrap_or(at);
                    let end = close(open).unwrap_or(open);
                    let mut inside =
                        &code[tokens[open].end()..tokens[end].start().max(tokens[open].end())];
                    let trimmed = inside.trim();
                    if raw(at) != "__declspec"
                        && let Some(one) = trimmed.strip_prefix('(')
                    {
                        inside = one.strip_suffix(')').unwrap_or(one);
                    }
                    list(inside, found);
                    at = end + 1;
                }
                "_Noreturn" | "noreturn" => {
                    list("noreturn", found);
                    at += 1;
                }
                word if token.kind == TokenKind::Word && token.start() != name.start => {
                    let is_call = is(after, "(");
                    let macros = self.macros_of(file, word, deepest);
                    let end = after.filter(|_| is_call).and_then(close);
                    let nowhere = usize::MAX..usize::MAX;
                    for one in macros.iter() {
                        let text = match (&one.parameters, end, after) {
                            (None, ..) => one.text.clone(),
                            (Some(parameters), Some(end), Some(open)) => {
                                let inside = &code[tokens[open].end()..tokens[end].start()];
                                replaced(&one.text, parameters, inside)
                            }
                            _ => continue,
                        };
                        let first = found.len();
                        self.read(file, &text, nowhere.clone(), deepest - 1, found);
                        for other in &mut found[first..] {
                            other.unless.extend(one.unless.iter().cloned());
                        }
                    }
                    let has_parameters = macros.iter().any(|one| one.parameters.is_some());
                    at = end.filter(|_| has_parameters).unwrap_or(at) + 1;
                }
                _ => at += 1,
            }
        }
    }

    /// The texts of a macro that can be an attribute.
    fn macros_of(&self, file: Spot, name: &str, deepest: usize) -> Macros {
        if deepest == 0 {
            return Rc::default();
        }
        if let Some(found) = self.macros.borrow().get(name) {
            return found.clone();
        }
        /// Each part of a big project can have its own one, that says the same thing.
        const MOST: usize = 8;
        let project = self.known.project_of(file);
        let id = project.find_name(name);
        let places = id.map_or(&[][..], |id| project.declared_as(id));
        let places = places
            .iter()
            .filter(|&&place| project.declared(place).kind == Kind::Macro)
            // What the system only does for another compiler, or with an option.
            .filter(|&&place| !file.is_system || value(&project.condition(place)) == Some(true))
            .take(MOST);
        let found = places.filter_map(|&place| {
            let declared = project.declared(place);
            let file = Spot {
                file: place.file,
                ..file
            };
            let bytes = self.text(file)?;
            let text = bytes.get(declared.word().end..declared.range().end)?;
            let text = String::from_utf8_lossy(text).replace("\\\n", " ");
            let (parameters, body) = match text.strip_prefix('(') {
                Some(rest) => {
                    let (inside, body) = rest.split_once(')')?;
                    let names = inside.split(',').map(|one| one.trim().to_owned());
                    (Some(names.collect()), body)
                }
                None => (None, &*text),
            };
            // An attribute, or the name of another macro: not a value, nor some code.
            let is_long = body.len() > 1000;
            let is_code = body.contains(['{', ';']);
            let has_word = body.contains(|one: char| one.is_ascii_alphabetic());
            let mut unless = Vec::new();
            never_with(&project.condition(place), &mut unless);
            (has_word && !is_long && !is_code).then(|| AsMacro {
                parameters,
                text: body.to_owned(),
                unless,
            })
        });
        let mut found: Vec<_> = found.collect();
        found.sort();
        found.dedup();
        let found = Rc::new(found);
        self.macros
            .borrow_mut()
            .insert(name.to_owned(), found.clone());
        found
    }
}

/// The macros that must not be defined.
fn never_with(when: &Condition, found: &mut Vec<String>) {
    match when {
        Condition::All(parts) => parts.iter().for_each(|one| never_with(one, found)),
        Condition::Not(one) => {
            if let Condition::Defined(name) = &**one {
                found.push(name.to_string());
            }
        }
        _ => {}
    }
}

/// Whether the file, one of its headers or its build defines a macro.
fn is_defined(project: &Project, file: FileId, name: &str) -> bool {
    project.find_name(name).is_some_and(|id| {
        let is_there = |place: &Place| {
            project.declared(*place).kind == Kind::Macro
                && (place.file == file || project.sees(file, place.file))
        };
        project.is_given(id, file) || project.declared_as(id).iter().any(is_there)
    })
}

/// `format(printf, 1, 2), cold`
fn list(code: &str, found: &mut Vec<Attribute>) {
    for one in split(code) {
        // `gnu::format(...)`
        let one = one.trim();
        let end = one.find('(').unwrap_or(one.len());
        let (name, rest) = one.split_at(end);
        let name = name.rsplit("::").next().unwrap_or(name).trim();
        let inside = rest.strip_prefix('(').map(|rest| rest.trim_end());
        let inside = inside.map(|rest| rest.strip_suffix(')').unwrap_or(rest));
        if !name.is_empty() {
            found.extend(Meaning::new(name, inside).map(|meaning| Attribute {
                meaning,
                unless: Vec::new(),
            }));
        }
    }
}

/// What is between the commas, outside of the parentheses and of the texts.
fn split(code: &str) -> Vec<&str> {
    let source = Source::new(code.as_bytes());
    let mut found = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for token in source.tokens() {
        match &code[token.start()..token.end()] {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => {
                found.push(&code[start..token.start()]);
                start = token.end();
            }
            _ => {}
        }
    }
    found.push(&code[start..]);
    found
}

/// The text of a macro, with what is given for its parameters.
fn replaced(text: &str, parameters: &[String], given: &str) -> String {
    let given = split(given);
    let rest = || {
        // `...`
        let first = given.get(parameters.len() - 1..).unwrap_or_default();
        first.join(",")
    };
    let source = Source::new(text.as_bytes());
    let mut found = String::new();
    let mut is_text = false;
    for token in source.tokens() {
        let word = &text[token.start()..token.end()];
        let at = parameters.iter().position(|one| one == word);
        let value = match at {
            Some(at) => given.get(at).map(|one| one.trim().to_owned()),
            None if word == "__VA_ARGS__" => Some(rest()),
            None => None,
        };
        match value {
            Some(value) if is_text => {
                found.push_str(&format!("\"{}\"", value.replace('"', "")));
            }
            Some(value) => found.push_str(&value),
            None if word == "#" => {
                is_text = true;
                continue;
            }
            None if word == "##" => {
                found.truncate(found.trim_end().len());
                continue;
            }
            None => found.push_str(word),
        }
        is_text &= token.kind == TokenKind::Space;
    }
    found
}
