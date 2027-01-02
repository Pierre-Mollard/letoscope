//! What is declared twice, or in two different ways, and the `switch`es that forget a value of their `enum`.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use c_linker::types::{EnumPlace, FileTypes, Follower, Spot};
use c_linker::{Declared, FileId, Kind, Place, View, can_be_true};
use c_parser::{Condition, FieldOf, Source, Token, TokenKind};

use super::{Diagnostic, DiagnosticKind, with_condition};
use crate::highlight::Words;
use crate::known::Known;
use crate::measure::{Measurer, Signature, Target};
use crate::text::Text;

/// The functions, the types and the values that the file defines twice in the same build.
pub fn twice(known: &Known, file: FileId, text: &[u8]) -> Vec<Diagnostic> {
    let project = known.code.project;
    if crate::ways::is_other_language(project.file(file).path(), text) {
        return Vec::new();
    }
    let mut first: HashMap<_, Vec<Place>> = HashMap::new();
    let mut found = Vec::new();
    for place in project.places(file) {
        let declared = project.declared(place);
        // A tag has its own names.
        let space = match declared.kind {
            Kind::Function | Kind::EnumValue => 0,
            Kind::Struct | Kind::Union | Kind::Enum => 1,
            _ => continue,
        };
        // Something else than what is written: a macro makes it.
        // `late_initcall(init);` is one too.
        let after = text.get(declared.word().end..).unwrap_or_default();
        let is_right =
            declared.kind != Kind::Function || after.trim_ascii_start().starts_with(b"(");
        let is_macro = |name| {
            let mut all = project.declared_as(name).iter();
            all.any(|&place| project.declared(place).kind == Kind::Macro)
        };
        // `START_TEST(a)`, from a library that isn't there.
        let is_loud = !project
            .name_of(place)
            .contains(|one: char| one.is_ascii_lowercase());
        // `struct __packed { ... };`
        let is_written = is_right
            && !(is_loud && declared.kind == Kind::Function)
            && !is_macro(declared.name())
            && text.get(declared.word()) == Some(project.name_of(place).as_bytes());
        if !declared.is_defined() || declared.is_alias() || !is_written {
            continue;
        }
        let others = first.entry((space, declared.name())).or_default();
        let when = project.condition(place).for_c();
        let same = others.iter().find(|&&other| {
            let before = project.condition(other).for_c();
            let is_other = project.declared(other).start() != declared.start();
            // `#ifdef __FreeBSD__`, then `#ifdef __NetBSD__`: nobody has both, and we don't know it.
            let is_sure =
                before == when || before == Condition::Always || when == Condition::Always;
            is_other && is_sure && can_be_true(&[&before, &when], &[])
        });
        if let Some(&same) = same {
            let when = Condition::all([project.condition(same).for_c(), when.clone()]);
            let name = project.name_of(place);
            found.push(Diagnostic {
                range: declared.word(),
                kind: DiagnosticKind::Repeated,
                message: with_condition(format!("`{name}` is already defined in this file"), &when),
                is_always: when == Condition::Always,
                other: Some((
                    project.declared(same).word(),
                    "the first one is here".to_owned(),
                )),
                fix: None,
            });
        }
        others.push(place);
    }
    found
}

/// The variables and the `typedef`s that the file declares twice: with another type, or with two values. And the functions
/// that are `static` after a declaration that isn't.
pub fn variables(known: &Known, file: FileId, text: &[u8]) -> Vec<Diagnostic> {
    let project = known.code.project;
    if crate::ways::is_other_language(project.file(file).path(), text) {
        return Vec::new();
    }
    let target = Target::all(known.code.build.map(|build| &**build))[0];
    let measurer = Measurer::new(known, target);
    let mut first: HashMap<_, Vec<Place>> = HashMap::new();
    let mut found = Vec::new();
    for place in project.places(file) {
        let declared = project.declared(place);
        let is_written = text.get(declared.word()) == Some(project.name_of(place).as_bytes());
        let is_wanted = matches!(
            declared.kind,
            Kind::Variable | Kind::Typedef | Kind::Function
        );
        if !is_wanted || declared.is_alias() || !is_written {
            continue;
        }
        let others = first.entry(declared.name()).or_default();
        let when = project.condition(place).for_c();
        let same = others.iter().find(|&&other| {
            let one = project.declared(other);
            one.kind == declared.kind
                && one.start() != declared.start()
                && project.condition(other).for_c() == when
        });
        let name = project.name_of(place);
        let has_value = |one: &Declared| {
            let rest = text.get(one.word().end..one.range().end);
            let end = |byte: &u8| matches!(byte, b'=' | b',' | b';' | b'(');
            let next = rest.and_then(|rest| rest.iter().find(|byte| end(byte)).copied());
            next == Some(b'=')
        };
        let message = same.and_then(|&same| {
            let one = project.declared(same);
            if declared.kind == Kind::Function {
                // `INLINE int f(void);`, when nobody knows what this macro gives.
                let head = text.get(one.range().start..one.word().start);
                let head = String::from_utf8_lossy(head.unwrap_or_default()).into_owned();
                let mut words = head.split(|one: char| !one.is_alphanumeric() && one != '_');
                let has_macro = words.any(|word| {
                    let id = project.find_name(word);
                    let mut all = id.map_or(&[][..], |id| project.declared_as(id)).iter();
                    let is_loud = !word.contains(|one: char| one.is_ascii_lowercase());
                    !word.is_empty() && is_loud
                        || all.any(|&place| project.declared(place).kind == Kind::Macro)
                });
                let is_late =
                    declared.is_static() && !one.is_static() && !has_macro && declared.is_defined();
                return is_late.then(|| {
                    format!("`{name}` is `static` here, and not where it is declared first")
                });
            }
            if declared.kind == Kind::Variable && has_value(declared) && has_value(one) {
                return Some(format!("`{name}` already has a value in this file"));
            }
            measurer.start_again();
            let is_other = measurer.is_other_type(Spot::own(file), same, place);
            is_other.then(|| format!("`{name}` is already declared with another type"))
        });
        if let Some((message, &same)) = message.zip(same) {
            found.push(Diagnostic {
                range: declared.word(),
                kind: DiagnosticKind::Repeated,
                message: with_condition(message, &when),
                is_always: when == Condition::Always,
                other: Some((
                    project.declared(same).word(),
                    "the first one is here".to_owned(),
                )),
                fix: None,
            });
        }
        others.push(place);
    }
    found
}

/// The functions that the file defines, and that a header declares in another way.
pub fn different(known: &Known, file: FileId) -> Vec<Diagnostic> {
    let project = known.code.project;
    let view = View::new(project, file);
    let mut found: Vec<Diagnostic> = Vec::new();
    for target in Target::all(known.code.build.map(|build| &**build)) {
        for place in project.places(file) {
            let declared = project.declared(place);
            let is_known = found.iter().any(|one| one.range == declared.word());
            if declared.kind != Kind::Function
                || !declared.is_defined()
                || declared.is_alias()
                || is_known
            {
                continue;
            }
            let when = project.condition(place);
            let others: Vec<Place> = view
                .links_of(declared)
                .declared
                .into_iter()
                .filter(|&other| {
                    let one = project.declared(other);
                    // When it is `static`, the header is for another build.
                    let is_seen = other.file == file
                        || !declared.is_static() && project.sees(file, other.file);
                    one.kind == Kind::Function
                        && !one.is_defined()
                        && is_seen
                        && can_be_true(&[&when, &project.condition(other)], &[])
                })
                .collect();
            // Each chip can have its own one, with its own header.
            let mut all = project.declared_as(declared.name()).iter();
            let is_alone = all.all(|other| {
                let one = project.declared(*other);
                one.kind == Kind::Function && (other.file == file || !one.is_defined())
            });
            if others.is_empty() || !is_alone {
                continue;
            }
            let Some(own) = Head::read(known, place) else {
                continue;
            };
            // One that is right is enough: the other headers are then for something else.
            let mut different = others.into_iter().map(|other| {
                let one = Head::read(known, other).filter(|one| !own.is_same(one))?;
                Some((other, own.difference(&one, target)?))
            });
            let first = different.next().flatten();
            let other = first.filter(|_| different.all(|one| one.is_some()));
            if let Some((other, what)) = other {
                let name = project.name_of(place);
                let path = project.file(other.file).path();
                let start = project.declared(other).start();
                let line = known.text(Spot::own(other.file)).map_or(0, |text| {
                    text[..start].iter().filter(|byte| **byte == b'\n').count() + 1
                });
                let message = format!("{what} of `{name}` isn't the same in `{path}:{line}`");
                found.push(Diagnostic {
                    range: declared.word(),
                    kind: DiagnosticKind::Different,
                    message: with_condition(message, &when),
                    is_always: *when == Condition::Always,
                    other: None,
                    fix: None,
                });
            }
        }
    }
    found
}

/// The code of a function before its `{`, as it is written.
struct Head<'p> {
    place: Place,
    range: Range<usize>,
    result: Vec<String>,
    /// Without their names.
    parameters: Vec<Vec<String>>,
    known: &'p Known<'p>,
}

impl<'p> Head<'p> {
    fn read(known: &'p Known<'p>, place: Place) -> Option<Self> {
        let declared = known.code.project.declared(place);
        let bytes = known.text(Spot::own(place.file))?;
        let (range, word) = (declared.range(), declared.word());
        let end = match declared.is_defined() {
            true => {
                word.end
                    + bytes
                        .get(word.end..range.end)?
                        .iter()
                        .position(|byte| *byte == b'{')?
            }
            false => range.end,
        };
        let words = |code: &[u8]| -> Vec<(String, TokenKind)> {
            let source = Source::new(code);
            let tokens = source.tokens().into_iter();
            let tokens = tokens.filter(|token| token.kind.is_significant());
            let text = |token: &Token| String::from_utf8_lossy(source.raw_text(token)).into_owned();
            tokens.map(|token| (text(&token), token.kind)).collect()
        };
        const NOTHING: [&str; 7] = [
            "extern",
            "static",
            "inline",
            "__inline",
            "__inline__",
            "const",
            "register",
        ];
        let result = words(bytes.get(range.start..word.start)?).into_iter();
        let result = result
            .map(|(text, _)| text)
            // Without the macros such as `EXPORT`, that only one of them has.
            .filter(|text| {
                !NOTHING.contains(&&**text)
                    && text.contains(|one: char| one.is_ascii_lowercase() || one == '*')
            });
        let mut parameters = vec![Vec::new()];
        let mut depth = 0;
        for (text, kind) in words(bytes.get(word.end..end)?) {
            depth += match &*text {
                "(" | "[" => 1,
                ")" | "]" => -1,
                _ => 0,
            };
            match &*text {
                "(" if depth == 1 => continue,
                ")" if depth == 0 => break,
                "," if depth == 1 => parameters.push(Vec::new()),
                _ if NOTHING.contains(&&*text) => {}
                _ => parameters.last_mut()?.push((text, kind)),
            }
        }
        let without_name = |mut one: Vec<(String, TokenKind)>| {
            let is_type = |text: &str| crate::expected::NUMBERS.contains(&text) || text == "void";
            let has_name = one.len() > 1
                && one
                    .last()
                    .is_some_and(|(text, kind)| *kind == TokenKind::Word && !is_type(text))
                && !["struct", "union", "enum"].contains(&&*one[one.len() - 2].0);
            one.truncate(one.len() - usize::from(has_name));
            one.into_iter().map(|(text, _)| text).collect()
        };
        Some(Self {
            place,
            range: range.start..end,
            result: result.collect(),
            parameters: parameters.into_iter().map(without_name).collect(),
            known,
        })
    }

    fn signature(&self, target: Target) -> Option<Signature> {
        // Another one could be too long to read: each one has its own time.
        let measurer = Measurer::new(self.known, target);
        let file = Spot::own(self.place.file);
        measurer
            .signature(file, self.range.clone(), self.place)
            .ok()
    }

    fn is_same(&self, other: &Self) -> bool {
        self.result == other.result && self.parameters == other.parameters
    }

    /// What isn't the same. What is written in the same way is the same, even if a macro says something else later.
    fn difference(&self, other: &Self, target: Target) -> Option<String> {
        let (own, one) = (self.signature(target)?, other.signature(target)?);
        if !own.result.is_same(&one.result) && self.result != other.result {
            return Some("the result".to_owned());
        }
        let (own_list, list) = (own.parameters?, one.parameters?);
        if own_list.len() != list.len() || own.is_open != one.is_open {
            return Some("the number of parameters".to_owned());
        }
        let mut both = own_list.iter().zip(&list).enumerate();
        let at = both.position(|(at, (one, other_one))| {
            !one.is_same(other_one) && self.parameters.get(at) != other.parameters.get(at)
        })?;
        Some(format!("the parameter {}", at + 1))
    }
}

/// A value of an `enum`.
struct Value {
    name: String,
    /// As the `enum` that has it.
    is_always: bool,
    /// `LAST = BLUE` is the same number.
    same: Option<String>,
}

fn values_of(known: &Known, place: &EnumPlace, typed: &[u8]) -> Vec<Value> {
    let same_after = |text: &[u8]| {
        let rest = text.trim_ascii_start().strip_prefix(b"=")?;
        let end = rest
            .iter()
            .position(|byte| matches!(byte, b',' | b'}' | b'/' | b'\n'));
        let value = rest[..end.unwrap_or(rest.len())].trim_ascii();
        Some(String::from_utf8_lossy(value).into_owned())
    };
    if place.is_typed {
        let text = Text::new(known.path(place.file), typed);
        let list = text.words_of_list(place.range.clone()).into_iter();
        let values = list.map(|(start, name)| Value {
            same: same_after(&typed[start + name.len()..]),
            name,
            is_always: true,
        });
        return values.collect();
    }
    let project = known.project_of(place.file);
    let Some(text) = known.text(place.file) else {
        return Vec::new();
    };
    let around = project.condition_at(place.file.file, place.range.start);
    let values = project.places(place.file.file).filter(|&one| {
        let declared = project.declared(one);
        declared.kind == Kind::EnumValue && place.range.contains(&declared.start())
    });
    let values = values.map(|one| Value {
        name: project.name_of(one).to_owned(),
        is_always: *project.condition(one) == *around,
        same: text
            .get(project.declared(one).word().end..)
            .and_then(same_after),
    });
    values.collect()
}

/// The `switch`es without `default` that forget some values of their `enum`.
pub fn missing_cases(known: &Known, file: FileId, text: &[u8]) -> Vec<Diagnostic> {
    let project = known.code.project;
    let path = project.file(file).path();
    let source = Source::of_file(path, text);
    let words = Words::new(&source);
    let word = |at: usize| words.list.get(at).map(|token| token.start()..token.end());
    // Each `switch`, and what is between its parentheses and its braces.
    let mut switches: Vec<(usize, Range<usize>, Range<usize>)> = Vec::new();
    for at in 0..words.list.len() {
        if !words.is(at, &["switch"]) || !words.is(at + 1, &["("]) {
            continue;
        }
        let open = words.after_bracket(at + 1);
        if !words.is(open, &["{"]) {
            continue;
        }
        let end = words.after_bracket(open) - 1;
        switches.push((at, at + 1..open, open + 1..end));
    }
    // The names of the `case`s. `None` when there is a `default`, or something else than a name.
    let cases = |body: &Range<usize>| -> Option<Vec<String>> {
        let is_inside = |at: usize| {
            let mut inner = switches.iter().map(|(_, _, inner)| inner);
            inner.any(|inner| {
                inner.start > body.start && inner.end < body.end && inner.contains(&at)
            })
        };
        let mut found = Vec::new();
        for at in body.clone().filter(|&at| !is_inside(at)) {
            if words.is(at, &["default"]) && words.is(at + 1, &[":"]) {
                return None;
            }
            if words.is(at, &["case"]) {
                let name = word(at + 1).filter(|_| words.is(at + 2, &[":"]))?;
                found.push(String::from_utf8_lossy(&text[name]).into_owned());
            }
        }
        (!found.is_empty()).then_some(found)
    };
    let all: Vec<_> = switches
        .iter()
        .filter_map(|(at, value, body)| Some((*at, value.clone(), cases(body)?)))
        .collect();
    if all.is_empty() {
        return Vec::new();
    }
    // `switch (a) {` becomes `(a).NAME; {`: the reading of the fields says what `a` is.
    const NAME: &str = "letoscope_switch_";
    let mut typed = Vec::with_capacity(text.len());
    let mut last = 0;
    for (number, (at, value, _)) in all.iter().enumerate() {
        let (Some(switch), Some(close)) = (word(*at), word(value.end - 1)) else {
            continue;
        };
        // One in the value of another one can't be.
        if switch.start < last {
            continue;
        }
        typed.extend_from_slice(&text[last..switch.start]);
        typed.extend_from_slice(b"      ");
        typed.extend_from_slice(&text[switch.end..close.end]);
        typed.extend_from_slice(format!(".{NAME}{number};").as_bytes());
        last = close.end;
    }
    typed.extend_from_slice(&text[last..]);
    let own = Spot::own(file);
    let types = Arc::new(FileTypes::read(project, file, &typed));
    let follower = Follower::new(known, Some((own, types.clone())));
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for used in &types.types.fields {
        let name = String::from_utf8_lossy(&typed[used.name.start()..used.name.end()]).into_owned();
        let number = name
            .strip_prefix(NAME)
            .and_then(|text| text.parse::<usize>().ok());
        let Some((at, _, cases)) = number.and_then(|number| all.get(number)) else {
            continue;
        };
        if !matches!(used.of, FieldOf::Value(_)) || !seen.insert(*at) {
            continue;
        }
        let enums = follower.enums(own, &used.of);
        let [place] = &enums[..] else { continue };
        let values = values_of(known, place, &typed);
        // `COLOR_NB`, `COLOR_COUNT`, `LAST_COLOR`: how many there are.
        let is_count = |name: &str| {
            const WORDS: [&str; 10] = [
                "NB", "NUM", "MAX", "COUNT", "LAST", "END", "NUMBER", "SENTINEL", "TOTAL", "SIZE",
            ];
            let mut parts = name.split('_');
            parts.any(|part| WORDS.contains(&&*part.to_uppercase()))
        };
        // With only a few of them, it is probably wanted.
        const FEW: usize = 6;
        let is_whole = values.len() <= FEW || 2 * cases.len() >= values.len();
        // Another `enum`, or a macro.
        if !is_whole
            || values.is_empty()
            || !cases
                .iter()
                .all(|one| values.iter().any(|value| value.name == *one))
        {
            continue;
        }
        let is_there = |name: &str| cases.iter().any(|one| one == name);
        let missing: Vec<String> = values
            .iter()
            .filter(|one| one.is_always && !is_there(&one.name) && !is_count(&one.name))
            // `LAST = BLUE`
            .filter(|one| one.same.as_deref().is_none_or(|same| !is_there(same)))
            .map(|one| format!("`{}`", one.name))
            .collect();
        let Some(range) = word(*at).filter(|_| !missing.is_empty()) else {
            continue;
        };
        const MOST: usize = 3;
        let left = missing.len().saturating_sub(MOST);
        let mut shown = missing[..missing.len().min(MOST)].join(", ");
        if left > 0 {
            shown += &format!(" and {left} more");
        }
        let when = project.condition_at(file, range.start);
        found.push(Diagnostic {
            range,
            kind: DiagnosticKind::MissingCase,
            message: with_condition(format!("no `case` for {shown}"), when),
            is_always: *when == Condition::Always,
            other: None,
            fix: None,
        });
    }
    found
}
