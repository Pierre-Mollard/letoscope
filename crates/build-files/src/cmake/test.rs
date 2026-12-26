//! What `if` and `while` test.

use std::cmp::Ordering;
use std::rc::Rc;

use super::evaluator::{Evaluator, Level};
use super::regex::Regex;
use super::syntax::{Argument, Kind};
use super::value::{compare_versions, constant, plain, shown};
use crate::conditions::{Test, When};
use crate::text::{Text, Word, are_same, has_unknown, only_unknown, partial};

/// Two values that are compared, in two operators that say the same: `A LESS B` is not `A GREATER_EQUAL B`.
const COMPARED: [(&str, &str, Ordering, bool); 15] = [
    ("LESS", "", Ordering::Less, true),
    ("GREATER", "", Ordering::Greater, true),
    ("EQUAL", "", Ordering::Equal, true),
    ("LESS_EQUAL", "", Ordering::Greater, false),
    ("GREATER_EQUAL", "", Ordering::Less, false),
    ("STRLESS", "STR", Ordering::Less, true),
    ("STRGREATER", "STR", Ordering::Greater, true),
    ("STREQUAL", "STR", Ordering::Equal, true),
    ("STRLESS_EQUAL", "STR", Ordering::Greater, false),
    ("STRGREATER_EQUAL", "STR", Ordering::Less, false),
    ("VERSION_LESS", "VERSION_", Ordering::Less, true),
    ("VERSION_GREATER", "VERSION_", Ordering::Greater, true),
    ("VERSION_EQUAL", "VERSION_", Ordering::Equal, true),
    ("VERSION_LESS_EQUAL", "VERSION_", Ordering::Greater, false),
    ("VERSION_GREATER_EQUAL", "VERSION_", Ordering::Less, false),
];

/// With more pieces than this, a list is only `OFF` when it is empty.
const MOST_PIECES: usize = 12;

const OTHERS: [&str; 4] = ["MATCHES", "IN_LIST", "IS_NEWER_THAN", "PATH_EQUAL"];

/// A part of a test.
enum Part {
    /// `NOT`, `AND`, a name... A name can be the one of a variable.
    Word(Rc<str>),
    Value {
        text: Text,
        is_quoted: bool,
    },
    Open,
    Close,
}

impl Part {
    fn is(&self, word: &str) -> bool {
        matches!(self, Self::Word(known) if **known == *word)
    }

    fn word(&self) -> Option<&str> {
        match self {
            Self::Word(word) => Some(word),
            _ => None,
        }
    }
}

impl Evaluator<'_, '_> {
    /// When a test is true. What it says outside of `now` doesn't matter.
    pub fn test(&mut self, arguments: &[Argument], now: When) -> When {
        let mut parts = Vec::with_capacity(arguments.len());
        for argument in arguments {
            parts.push(match argument.kind {
                Kind::Open => Part::Open,
                Kind::Close => Part::Close,
                Kind::Bare if !argument.text.contains(['$', '\\', ';']) => {
                    Part::Word(argument.text.clone())
                }
                kind => {
                    let text = self.argument(argument, now);
                    // `if(${A})` with a list is several parts, and none when it is empty.
                    let known = text.always().filter(|_| kind == Kind::Bare);
                    match known {
                        Some(known) => {
                            let words = known.split_whitespace();
                            parts.extend(words.map(|word| match word {
                                "(" => Part::Open,
                                ")" => Part::Close,
                                _ if has_unknown(word) => Part::Value {
                                    text: Text::literal(word),
                                    is_quoted: false,
                                },
                                _ => Part::Word(word.into()),
                            }));
                            continue;
                        }
                        None => Part::Value {
                            text,
                            is_quoted: kind != Kind::Bare,
                        },
                    }
                }
            });
        }
        let mut at = 0;
        let found = self.any(&parts, &mut at, now);
        if at < parts.len() {
            self.report("a test that is not understood");
        }
        found
    }

    fn any(&mut self, parts: &[Part], at: &mut usize, now: When) -> When {
        // `AND` and `OR` have the same strength in CMake: from the left to the right.
        let mut found = self.not(parts, at, now);
        while let Some(part) = parts.get(*at) {
            let is_and = part.is("AND");
            if !is_and && !part.is("OR") {
                break;
            }
            *at += 1;
            let next = self.not(parts, at, now);
            found = match is_and {
                true => self.conditions.and(found, next),
                false => self.conditions.or(found, next),
            };
        }
        found
    }

    fn not(&mut self, parts: &[Part], at: &mut usize, now: When) -> When {
        match parts.get(*at) {
            Some(part) if part.is("NOT") => {
                *at += 1;
                let found = self.not(parts, at, now);
                self.conditions.not(found)
            }
            Some(Part::Open) => {
                *at += 1;
                let found = self.any(parts, at, now);
                *at += usize::from(matches!(parts.get(*at), Some(Part::Close)));
                found
            }
            Some(_) => self.simple(parts, at, now),
            None => When::NEVER,
        }
    }

    fn simple(&mut self, parts: &[Part], at: &mut usize, now: When) -> When {
        let one = &parts[*at];
        let next = parts.get(*at + 1);
        let is_end = |part: Option<&Part>| {
            part.is_none_or(|part| part.is("AND") || part.is("OR") || matches!(part, Part::Close))
        };
        let operator = next.and_then(Part::word);
        let is_operator = |name: &str| {
            COMPARED.iter().any(|(known, ..)| *known == name) || OTHERS.contains(&name)
        };
        if let Some(operator) = operator.filter(|name| is_operator(name)) {
            let Some(other) = parts.get(*at + 2) else {
                *at += 2;
                return When::NEVER;
            };
            *at += 3;
            return self.compared(one, operator, other, now);
        }
        if let (Some(name), Some(value)) = (one.word(), next)
            && !is_end(next)
            && let Some(found) = self.about(name, value, now)
        {
            *at += 2;
            return found;
        }
        *at += 1;
        match one {
            Part::Word(word) => match constant(word) {
                Some(true) => When::ALWAYS,
                Some(false) => When::NEVER,
                None => self.is_on(word, now),
            },
            // With quotes, only a constant is true.
            Part::Value { text, is_quoted } => self.is_text_on(text, *is_quoted, now),
            Part::Open | Part::Close => When::NEVER,
        }
    }

    /// `DEFINED A`, `TARGET a`...
    fn about(&mut self, what: &str, value: &Part, now: When) -> Option<When> {
        let known = [
            "DEFINED",
            "TARGET",
            "COMMAND",
            "EXISTS",
            "IS_DIRECTORY",
            "IS_ABSOLUTE",
        ];
        let others = [
            "POLICY",
            "TEST",
            "IS_SYMLINK",
            "IS_READABLE",
            "IS_WRITABLE",
            "IS_EXECUTABLE",
        ];
        if !known.contains(&what) && !others.contains(&what) {
            return None;
        }
        let text = match value {
            Part::Word(word) => Text::literal(super::value::hidden(word)),
            Part::Value { text, .. } => text.clone(),
            _ => return None,
        };
        let mut found = When::NEVER;
        for choice in self.exact_choices(&text) {
            let here = self.conditions.and(choice.when, now);
            if here == When::NEVER {
                continue;
            }
            let name = &*choice.text;
            let one = match what {
                "DEFINED" => self.is_defined(name, here),
                "TARGET" => self.is_target(name),
                "COMMAND" => self.when_function(name),
                "EXISTS" | "IS_DIRECTORY" => self.is_there(name),
                "IS_ABSOLUTE" => match name.starts_with('/') || has_unknown(name) {
                    true => When::ALWAYS,
                    false => When::NEVER,
                },
                "POLICY" => When::ALWAYS,
                _ => self.unknown_test(format!("{what} {}", shown(self.conditions, name))),
            };
            let one = self.conditions.and(one, choice.when);
            found = self.conditions.or(found, one);
        }
        Some(found)
    }

    pub fn unknown_test(&mut self, text: String) -> When {
        self.conditions.test(Test::Other(text.into()))
    }

    fn is_defined(&mut self, name: &str, now: When) -> When {
        let inside = name
            .strip_prefix("CACHE{")
            .and_then(|name| name.strip_suffix('}'));
        let name = inside.unwrap_or(name);
        self.when_known(name, now)
    }

    fn is_target(&mut self, name: &str) -> When {
        if let Some(target) = self.target_names.get(name) {
            let when = self.targets[*target].when;
            return self.known_test(when);
        }
        // The one of another project, which `find_package` gives.
        match name.contains("::") || has_unknown(name) {
            true => {
                let shown = shown(self.conditions, name);
                self.unknown_test(format!("the target {shown} exists"))
            }
            false => When::NEVER,
        }
    }

    fn is_there(&mut self, path: &str) -> When {
        let folder = self.folder.clone();
        if let Some(found) = self.path_from(&folder, path) {
            return match self.files.has(&found) || self.files.has_folder(&found) {
                true => When::ALWAYS,
                false => When::NEVER,
            };
        }
        let shown = shown(self.conditions, path);
        self.unknown_test(format!("{shown} exists"))
    }

    /// `if(NAME)`
    pub fn is_on(&mut self, name: &str, now: When) -> When {
        let value = self.value(name, now);
        self.is_value_on(&value, now)
    }

    /// Whether the value of a variable is not one of those that say "no".
    fn is_value_on(&mut self, value: &Text, now: When) -> When {
        // A list of files can have many different values, and none of them is `OFF`.
        if value.pieces.len() > 1 {
            let is_always = |one: &Word| {
                one.when == When::ALWAYS
                    && !has_unknown(&one.text)
                    && crate::conditions::is_on(one.text.trim())
            };
            if value.pieces.iter().any(is_always) {
                return When::ALWAYS;
            }
        }
        if value.pieces.len() > MOST_PIECES {
            let mut found = When::NEVER;
            for piece in &value.pieces {
                // An option alone can be `OFF`, but not in the middle of so many others.
                let is_there =
                    has_unknown(&piece.text) || crate::conditions::is_on(piece.text.trim());
                if is_there && !self.conditions.are_never_both(piece.when, now) {
                    found = self.conditions.or(found, piece.when);
                }
            }
            return found;
        }
        let mut found = When::NEVER;
        for choice in self.exact_choices(value) {
            if self.conditions.are_never_both(choice.when, now) {
                continue;
            }
            let text = choice.text.trim();
            let one = match self.only_option(text) {
                Some(option) => self.conditions.is_on(option, false),
                None => match crate::conditions::is_on(text) {
                    true => When::ALWAYS,
                    false => When::NEVER,
                },
            };
            let one = self.conditions.and(one, choice.when);
            found = self.conditions.or(found, one);
        }
        found
    }

    /// `if(${A})`: the text is a constant, or the name of a variable.
    fn is_text_on(&mut self, text: &Text, is_quoted: bool, now: When) -> When {
        let mut found = When::NEVER;
        for choice in self.exact_choices(text) {
            if self.conditions.are_never_both(choice.when, now) {
                continue;
            }
            let text = choice.text.trim();
            let one = match (self.only_option(text), constant(text)) {
                (Some(option), _) => self.conditions.is_on(option, false),
                (None, Some(true)) => When::ALWAYS,
                (None, Some(false)) => When::NEVER,
                (None, None) if is_quoted || has_unknown(text) => When::NEVER,
                (None, None) => self.is_on(text, now),
            };
            let one = self.conditions.and(one, choice.when);
            found = self.conditions.or(found, one);
        }
        found
    }

    /// The text of a side of a comparison. A name without quotes can be the one of a variable, or only a text.
    fn side(&mut self, part: &Part, is_first: bool, now: When) -> Text {
        match part {
            Part::Word(word) => {
                let word = super::value::hidden(word);
                self.variable_or_text(&word, is_first, now)
            }
            Part::Value {
                text,
                is_quoted: true,
            } => text.clone(),
            Part::Value { text, .. } => {
                let mut found = Text::default();
                for choice in self.exact_choices(text) {
                    let value = self.variable_or_text(&choice.text, false, now);
                    found.append(value.when(self.conditions, choice.when));
                }
                found
            }
            Part::Open | Part::Close => Text::default(),
        }
    }

    fn variable_or_text(&mut self, word: &str, is_first: bool, now: When) -> Text {
        let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
        let is_name = word.chars().all(is_part) && constant(word).is_none();
        // Nobody sets the first one: it is an option, such as `CMAKE_SYSTEM_NAME`. The second one is a text.
        let is_known = self.has(word);
        if !is_name || !is_known && !is_first && !word.starts_with("CMAKE_") {
            return Text::literal(word);
        }
        let defined = self.when_known(word, now);
        let missing = self.conditions.without(now, defined);
        if missing == When::NEVER {
            return self.value(word, now);
        }
        let mut value = self.value(word, now).when(self.conditions, defined);
        value.append(Text::literal(word).when(self.conditions, missing));
        value
    }

    fn compared(&mut self, one: &Part, operator: &str, other: &Part, now: When) -> When {
        let left = self.side(one, true, now);
        if operator == "IN_LIST" {
            let list = match other {
                Part::Word(name) => self.value(name, now),
                Part::Value { text, .. } => text.clone(),
                _ => return When::NEVER,
            };
            let mut found = When::NEVER;
            for word in self.words(&list) {
                let is_same = match only_unknown(&word.text) {
                    // The user can give several values.
                    Some(_) => self.is_in_option(&word.text, &left),
                    None => self.are_same(&left, &Text::literal(word.text)),
                };
                let here = self.conditions.and(is_same, word.when);
                found = self.conditions.or(found, here);
            }
            return found;
        }
        if operator == "MATCHES" {
            let regex = match other {
                Part::Word(word) => Text::literal(super::value::hidden(word)),
                Part::Value { text, .. } => text.clone(),
                _ => return When::NEVER,
            };
            return self.matches(&left, &regex, now);
        }
        let right = self.side(other, false, now);
        if matches!(operator, "STREQUAL" | "PATH_EQUAL") {
            return self.are_same(&left, &right);
        }
        let known = COMPARED.iter().find(|(name, ..)| *name == operator);
        let Some(&(_, kind, order, is_positive)) = known else {
            return self.unknown_test(format!("a {operator} b"));
        };
        let mut found = When::NEVER;
        let rights = self.exact_choices(&right);
        for left in self.exact_choices(&left) {
            for right in &rights {
                let both = self.conditions.and(left.when, right.when);
                if self.conditions.are_never_both(both, now) {
                    continue;
                }
                let one = self.compare(&left, kind, right, order);
                let here = self.conditions.and(one, both);
                found = self.conditions.or(found, here);
            }
        }
        match is_positive {
            true => found,
            false => self.conditions.not(found),
        }
    }

    /// Whether the list that an option gives has a value.
    fn is_in_option(&mut self, option: &str, value: &Text) -> When {
        let mut found = When::NEVER;
        for choice in self.exact_choices(value) {
            let one = match has_unknown(&choice.text) {
                true => are_same(self.conditions, option, &choice.text),
                false => {
                    let list = partial(self.conditions, option);
                    let value = partial(self.conditions, &plain(&choice.text));
                    self.conditions.test(Test::Contains(list, value))
                }
            };
            let one = self.conditions.and(one, choice.when);
            found = self.conditions.or(found, one);
        }
        found
    }

    fn compare(&mut self, left: &Word, kind: &str, right: &Word, order: Ordering) -> When {
        if has_unknown(&left.text) || has_unknown(&right.text) {
            let sign = match order {
                Ordering::Less => "<",
                Ordering::Equal => "=",
                Ordering::Greater => ">",
            };
            let (left, right) = (
                shown(self.conditions, &left.text),
                shown(self.conditions, &right.text),
            );
            return self.unknown_test(format!("{left} {sign} {right}"));
        }
        let number = |text: &str| text.trim().parse::<f64>().ok();
        let is_true = match kind {
            "STR" => plain(&left.text).cmp(&plain(&right.text)) == order,
            "VERSION_" => compare_versions(&left.text, &right.text) == order,
            _ => match (number(&left.text), number(&right.text)) {
                (Some(left), Some(right)) => left.partial_cmp(&right) == Some(order),
                _ => false,
            },
        };
        if is_true { When::ALWAYS } else { When::NEVER }
    }

    /// When two texts are the same.
    pub fn are_same(&mut self, one: &Text, other: &Text) -> When {
        let mut found = When::NEVER;
        let others = self.exact_choices(other);
        for one in self.exact_choices(one) {
            for other in &others {
                let is_same = are_same(self.conditions, one.text.trim(), other.text.trim());
                let is_same = self.conditions.and(is_same, one.when);
                let is_same = self.conditions.and(is_same, other.when);
                found = self.conditions.or(found, is_same);
            }
        }
        found
    }

    /// When a text has the form of a regular expression. Sets `CMAKE_MATCH_1`, as CMake does.
    pub fn matches(&mut self, text: &Text, regex: &Text, now: When) -> When {
        let mut found = When::NEVER;
        let regexes = self.exact_choices(regex);
        for text in self.exact_choices(text) {
            for regex in &regexes {
                let both = self.conditions.and(text.when, regex.when);
                let here = self.conditions.and(both, now);
                if here == When::NEVER {
                    continue;
                }
                let one = self.matches_one(&text.text, &regex.text, here);
                let one = self.conditions.and(one, both);
                found = self.conditions.or(found, one);
            }
        }
        found
    }

    fn matches_one(&mut self, text: &str, regex: &str, now: When) -> When {
        let (text, regex) = (text.trim(), plain(regex));
        if has_unknown(text) || has_unknown(&regex) {
            let is_simple = |text: &str| {
                let is_usual = |one: char| one.is_alphanumeric() || matches!(one, '_' | '-' | ' ');
                !text.is_empty() && text.chars().all(is_usual)
            };
            let name = partial(self.conditions, &plain(text));
            // `Clang`, `Clang|GNU` and `^Linux$` are the usual ones.
            let choices: Vec<_> = regex.trim_matches(['(', ')']).split('|').collect();
            let is_known = |choice: &&str| is_simple(choice.trim_matches(['^', '$']));
            if !choices.iter().all(is_known) {
                let shown = shown(self.conditions, text);
                return self.unknown_test(format!("{shown} is like {regex}"));
            }
            let mut found = When::NEVER;
            for choice in choices {
                let known = choice.trim_matches(['^', '$']);
                let one = if choice.starts_with('^') && choice.ends_with('$') {
                    let known = super::value::hidden(known);
                    are_same(self.conditions, text, &known)
                } else {
                    let known = partial(self.conditions, known);
                    self.conditions.test(Test::Contains(name.clone(), known))
                };
                found = self.conditions.or(found, one);
            }
            return found;
        }
        let Some(regex) = Regex::new(&regex) else {
            self.report("a regular expression that is not understood");
            return When::NEVER;
        };
        let text = plain(text);
        let Some(places) = regex.find(&text, 0) else {
            self.set_groups("", &Vec::new(), now);
            return When::NEVER;
        };
        self.set_groups(&text, &places, now);
        When::ALWAYS
    }

    /// `CMAKE_MATCH_0`, and the next ones. Those of the search before are lost.
    pub fn set_groups(&mut self, text: &str, places: &super::regex::Places, now: When) {
        const MOST: usize = 10;
        for number in 0..MOST {
            let name = format!("CMAKE_MATCH_{number}");
            let place = places.get(number).copied().flatten();
            let value = place.map_or("", |(start, end)| &text[start..end]);
            if !value.is_empty() || self.has(&name) {
                let value = Text::literal(super::value::hidden(value));
                self.assign(&name, value, now, Level::Here);
            }
        }
        if !places.is_empty() || self.has("CMAKE_MATCH_COUNT") {
            let last = places
                .iter()
                .rposition(|place| place.is_some_and(|(start, end)| end > start));
            let count = last.unwrap_or(0).to_string();
            self.assign("CMAKE_MATCH_COUNT", Text::literal(count), now, Level::Here);
        }
    }
}
