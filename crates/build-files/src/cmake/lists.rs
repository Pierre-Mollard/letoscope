//! The commands that change the texts and the lists: `list`, `string`, `math`, `file` and those on the paths.

use std::rc::Rc;

use super::evaluator::{Evaluator, Level};
use super::regex::Regex;
use super::syntax::Argument;
use super::value::{Item, hidden, list, plain, shown};
use crate::conditions::When;
use crate::text::{Text, Word, has_unknown, only_unknown};

/// The longest file that `file(READ)` gives.
const MOST_READ: usize = 1 << 20;

/// `@NAME@` is the same as `${NAME}` in the texts that are configured.
fn with_dollars(text: &str) -> String {
    let mut found = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('@') {
        let name = after.split_once('@');
        let is_name = |name: &str| {
            let mut letters = name.chars();
            !name.is_empty() && letters.all(|one| one.is_ascii_alphanumeric() || one == '_')
        };
        found += before;
        match name.filter(|(name, _)| is_name(name)) {
            Some((name, after)) => {
                found += &format!("${{{name}}}");
                rest = after;
            }
            None => {
                found.push('@');
                rest = after;
            }
        }
    }
    found + rest
}

impl Evaluator<'_, '_> {
    /// Changes each different text, or gives an unknown with the name of the command.
    fn changed(
        &mut self,
        what: &str,
        text: &Text,
        mut act: impl FnMut(&str) -> Option<String>,
    ) -> Text {
        let mut found = Text::default();
        for choice in self.exact_choices(text) {
            let new = match has_unknown(&choice.text) {
                true => None,
                false => act(&plain(&choice.text)),
            };
            let new = match new {
                Some(new) => hidden(&new),
                None => {
                    let shown = shown(self.conditions, &choice.text);
                    self.unknown_text(format!("{what} of {shown}"))
                }
            };
            found.push(choice.when, new);
        }
        found
    }

    pub fn list_command(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let text = |at: usize| items.get(at).and_then(Item::always);
        let (Some(what), Some(name)) = (text(0), text(1)) else {
            return self.report("a list whose name is not known");
        };
        let rest = &items[2..];
        // Where the result goes.
        let output = |at: usize| rest.get(at).and_then(Item::always);
        match &*what {
            "APPEND" => {
                let value = list(self.conditions, rest);
                // Without any value, the list doesn't exist after this either.
                if self.when_empty(&value) != When::ALWAYS {
                    self.append(&name, value, now);
                }
                return;
            }
            "PREPEND" | "INSERT" => {
                let is_first = &*what == "PREPEND";
                let number = output(0).and_then(|text| text.parse::<i64>().ok());
                let new = if is_first {
                    rest
                } else {
                    rest.get(1..).unwrap_or_default()
                };
                let new = list(self.conditions, new);
                if self.when_empty(&new) == When::ALWAYS {
                    return;
                }
                let value = self.value(&name, now);
                if is_first || number == Some(0) {
                    let mut all = new;
                    all.push(When::ALWAYS, " ");
                    all.append(value);
                    return self.assign(&name, all, now, Level::Here);
                }
                let mut words = self.words(&value);
                let at = number.map(|number| at_number(number, words.len()));
                let new = self.words(&new);
                let at = at.unwrap_or(words.len()).min(words.len());
                words.splice(at..at, new);
                return self.assign(&name, Text::list(words), now, Level::Here);
            }
            _ => {}
        }
        let value = self.value(&name, now);
        let mut words = self.words(&value);
        let is_same = [
            "REMOVE_ITEM",
            "REMOVE_DUPLICATES",
            "SORT",
            "REVERSE",
            "FILTER",
        ];
        if words.is_empty() && is_same.contains(&&*what) {
            return;
        }
        let is_always = words.iter().all(|word| word.when == When::ALWAYS);
        match &*what {
            "REMOVE_ITEM" => {
                let removed = self.values(rest, now);
                let mut kept = Vec::with_capacity(words.len());
                for mut word in words {
                    for other in removed.iter().filter(|other| other.text == word.text) {
                        word.when = self.conditions.without(word.when, other.when);
                    }
                    kept.push(word);
                }
                kept.retain(|word| word.when != When::NEVER);
                self.assign(&name, Text::list(kept), now, Level::Here);
            }
            "REMOVE_DUPLICATES" => {
                let mut kept: Vec<Word> = Vec::with_capacity(words.len());
                for mut word in words {
                    for other in kept.iter().filter(|other| other.text == word.text) {
                        word.when = self.conditions.without(word.when, other.when);
                    }
                    if word.when != When::NEVER {
                        kept.push(word);
                    }
                }
                self.assign(&name, Text::list(kept), now, Level::Here);
            }
            "SORT" | "REVERSE" => {
                let mut words = words;
                match &*what {
                    "SORT" => words.sort_by(|one, other| one.text.cmp(&other.text)),
                    _ => words.reverse(),
                }
                self.assign(&name, Text::list(words), now, Level::Here);
            }
            "FILTER" => {
                let (is_kept, regex) = (output(0), output(2));
                let is_kept = is_kept.is_some_and(|word| &*word == "INCLUDE");
                let regex = regex.and_then(|regex| Regex::new(&plain(&regex)));
                let Some(regex) = regex else {
                    return self.report("a regular expression that is not known");
                };
                let mut words = words;
                words.retain(|word| regex.find(&plain(&word.text), 0).is_some() == is_kept);
                self.assign(&name, Text::list(words), now, Level::Here);
            }
            "TRANSFORM" => self.transform(&name, words, rest, now),
            "LENGTH" => {
                let Some(output) = output(0) else { return };
                if has_many_optional(&words) {
                    return self.assign_unknown(&output, now);
                }
                // The user can give several items at once, or none.
                let mut given = When::NEVER;
                for word in words
                    .iter()
                    .filter(|word| only_unknown(&word.text).is_some())
                {
                    let mut text = Text::default();
                    text.push(word.when, word.text.clone());
                    let filled = text.is_filled(self.conditions);
                    given = self.conditions.or(given, filled);
                }
                words.retain(|word| only_unknown(&word.text).is_none());
                let mut counts = vec![When::ALWAYS];
                for word in &words {
                    counts.push(When::NEVER);
                    for at in (0..counts.len() - 1).rev() {
                        let here = self.conditions.and(counts[at], word.when);
                        counts[at] = self.conditions.without(counts[at], word.when);
                        counts[at + 1] = self.conditions.or(counts[at + 1], here);
                    }
                }
                let mut value = Text::default();
                for (count, when) in counts.into_iter().enumerate() {
                    let when = self.conditions.without(when, given);
                    value.push(when, count.to_string());
                }
                if given != When::NEVER {
                    let number = self.unknown_text(format!("the number of items of {name}"));
                    value.push(given, number);
                }
                self.assign(&output, value, now, Level::Here);
            }
            "JOIN" => {
                let (Some(between), Some(output)) = (output(0), output(1)) else {
                    return;
                };
                // The first one that is there has nothing before it.
                let mut value = Text::default();
                let mut before = When::NEVER;
                let has_many = has_many_optional(&words);
                for word in words {
                    if has_many {
                        value.push(When::ALWAYS, between.clone());
                        value.push(word.when, word.text);
                        continue;
                    }
                    let both = self.conditions.and(before, word.when);
                    value.push(both, between.clone());
                    before = self.conditions.or(before, word.when);
                    value.push(word.when, word.text);
                }
                self.assign(&output, value, now, Level::Here);
            }
            "GET" | "SUBLIST" | "FIND" | "POP_BACK" | "POP_FRONT" => {
                let numbers = rest.iter().map(|item| item.always()?.parse::<i64>().ok());
                let numbers: Vec<_> = numbers.collect();
                let last = if what.starts_with("POP") {
                    None
                } else {
                    rest.len().checked_sub(1)
                };
                let output = last.and_then(output);
                let is_found = &*what == "FIND";
                if !is_always || is_found && words.iter().any(|word| has_unknown(&word.text)) {
                    if let Some(output) = output {
                        self.assign_unknown(&output, now);
                    }
                    return self.report("a place in a list that depends on the configuration");
                }
                let mut words = words;
                let value = match &*what {
                    "GET" => {
                        let numbers = numbers[..numbers.len().saturating_sub(1)].iter().flatten();
                        let found =
                            numbers.filter_map(|number| words.get(at_number(*number, words.len())));
                        Text::list(found.cloned())
                    }
                    "SUBLIST" => {
                        let get = |at: usize| numbers.get(at).copied().flatten();
                        let (from, count) = (get(0).unwrap_or(0), get(1).unwrap_or(-1));
                        let from = at_number(from, words.len()).min(words.len());
                        let to = match usize::try_from(count) {
                            Ok(count) => words.len().min(from + count),
                            Err(_) => words.len(),
                        };
                        Text::list(words[from..to].iter().cloned())
                    }
                    "FIND" => {
                        let wanted = self.values(&rest[..1], now);
                        let wanted = wanted
                            .first()
                            .map(|word| word.text.clone())
                            .unwrap_or_default();
                        let at = words.iter().position(|word| word.text == wanted);
                        Text::literal(at.map_or("-1".to_owned(), |at| at.to_string()))
                    }
                    _ => {
                        let outputs: Vec<_> = rest.iter().filter_map(Item::always).collect();
                        let count = outputs.len().max(1);
                        for number in 0..count {
                            if words.is_empty() {
                                break;
                            }
                            let at = if &*what == "POP_FRONT" {
                                0
                            } else {
                                words.len() - 1
                            };
                            let word = words.remove(at);
                            if let Some(output) = outputs.get(number) {
                                self.assign(output, Text::literal(word.text), now, Level::Here);
                            }
                        }
                        return self.assign(&name, Text::list(words), now, Level::Here);
                    }
                };
                if let Some(output) = output {
                    self.assign(&output, value, now, Level::Here);
                }
            }
            _ => self.report(format!("list({what}) is not read")),
        }
    }

    /// `list(TRANSFORM files PREPEND "src/")`
    fn transform(&mut self, name: &str, words: Vec<Word>, rest: &[Item], now: When) {
        let texts: Vec<_> = rest.iter().map(|item| item.always()).collect();
        let get = |at: usize| texts.get(at).cloned().flatten().unwrap_or_default();
        let output = texts
            .iter()
            .position(|text| text.as_deref() == Some("OUTPUT_VARIABLE"));
        let selects = ["AT", "FOR", "REGEX"];
        let is_selected = texts
            .iter()
            .flatten()
            .any(|text| selects.contains(&&**text));
        let regex = Regex::new(&plain(&get(1)));
        let what = get(0);
        let mut found = Vec::with_capacity(words.len());
        for word in words {
            let text = match &*what {
                "PREPEND" => format!("{}{}", get(1), word.text),
                "APPEND" => format!("{}{}", word.text, get(1)),
                "TOLOWER" => word.text.to_lowercase(),
                "TOUPPER" => word.text.to_uppercase(),
                "STRIP" => hidden(plain(&word.text).trim()),
                "REPLACE" if regex.is_some() => {
                    let regex = regex.as_ref().expect("just tested");
                    hidden(&regex.replace(&plain(&word.text), &plain(&get(2))))
                }
                _ => return self.report(format!("list(TRANSFORM {what}) is not read")),
            };
            found.push(Word::new(word.when, text));
        }
        if is_selected {
            return self.report("list(TRANSFORM) on some values only");
        }
        let output = output.map(|at| get(at + 1));
        let output = output.as_deref().unwrap_or(name);
        self.assign(output, Text::list(found), now, Level::Here);
    }

    pub fn string_command(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let text = |at: usize| items.get(at).and_then(Item::always);
        let value = |at: usize| {
            items
                .get(at)
                .map(|item| item.value.clone())
                .unwrap_or_default()
        };
        let Some(what) = text(0) else { return };
        let (output, result) = match &*what {
            // These ones change each letter alone: the text doesn't have to be whole.
            "TOUPPER" | "TOLOWER" if !value(1).pieces.iter().any(|one| has_unknown(&one.text)) => {
                let mut found = value(1);
                for piece in &mut found.pieces {
                    piece.text = match &*what {
                        "TOUPPER" => piece.text.to_uppercase().into(),
                        _ => piece.text.to_lowercase().into(),
                    };
                }
                (text(2), found)
            }
            "TOUPPER" => (
                text(2),
                self.changed("upper case", &value(1), |one| Some(one.to_uppercase())),
            ),
            "TOLOWER" => (
                text(2),
                self.changed("lower case", &value(1), |one| Some(one.to_lowercase())),
            ),
            "STRIP" => (
                text(2),
                self.changed("strip", &value(1), |one| Some(one.trim().to_owned())),
            ),
            "MAKE_C_IDENTIFIER" => (
                text(2),
                self.changed("identifier", &value(1), |one| {
                    let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
                    let name: String = one
                        .chars()
                        .map(|one| if is_part(one) { one } else { '_' })
                        .collect();
                    let is_number = name.starts_with(|one: char| one.is_ascii_digit());
                    Some(if is_number { format!("_{name}") } else { name })
                }),
            ),
            "LENGTH" => (
                text(2),
                self.changed("length", &value(1), |one| Some(one.len().to_string())),
            ),
            "APPEND" | "PREPEND" => {
                let Some(name) = text(1) else { return };
                let mut new = Text::default();
                for item in &items[2..] {
                    new.append(item.value.clone().when(self.conditions, item.when));
                }
                if &*what == "APPEND" {
                    return self.append_text(&name, new, now);
                }
                let known = self.value(&name, now);
                new.append(known);
                (Some(name), new)
            }
            "CONCAT" | "JOIN" => {
                let at = if &*what == "JOIN" { 2 } else { 1 };
                let between = if at == 2 { text(1) } else { None }.unwrap_or_default();
                let mut found = Text::default();
                for (number, item) in items.iter().skip(at + 1).enumerate() {
                    if number > 0 {
                        found.push(item.when, between.clone());
                    }
                    found.append(item.value.clone().when(self.conditions, item.when));
                }
                (text(at), found)
            }
            "REPLACE" => {
                let (from, to) = (text(1), text(2));
                let mut input = Text::default();
                for item in items.iter().skip(4) {
                    input.append(item.value.clone().when(self.conditions, item.when));
                }
                let (Some(from), Some(to)) = (from, to) else {
                    let Some(output) = text(3) else { return };
                    return self.assign_unknown(&output, now);
                };
                if from.chars().count() == 1 {
                    for piece in &mut input.pieces {
                        piece.text = piece.text.replace(&*from, &to).into();
                    }
                    let Some(output) = text(3) else { return };
                    return self.assign(&output, input, now, Level::Here);
                }
                let (from, to) = (plain(&from), plain(&to));
                (
                    text(3),
                    self.changed("replace", &input, |one| Some(one.replace(&from, &to))),
                )
            }
            "REGEX" => return self.regex_command(&items, now),
            "SUBSTRING" => {
                let numbers = (text(2), text(3));
                let numbers = (numbers.0, numbers.1);
                let get = |text: Option<Rc<str>>| text.and_then(|text| text.parse::<i64>().ok());
                let (from, count) = (get(numbers.0), get(numbers.1));
                let (Some(from), Some(count)) = (from, count) else {
                    let Some(output) = text(4) else { return };
                    return self.assign_unknown(&output, now);
                };
                let result = self.changed("a part", &value(1), |one| {
                    let from = usize::try_from(from).ok()?.min(one.len());
                    let end = usize::try_from(count)
                        .map_or(one.len(), |count| one.len().min(from + count));
                    one.get(from..end).map(str::to_owned)
                });
                (text(4), result)
            }
            "FIND" => {
                let is_last = text(4).is_some_and(|text| &*text == "REVERSE");
                let Some(wanted) = text(2) else { return };
                let wanted = plain(&wanted);
                let result = self.changed("a place", &value(1), |one| {
                    let at = if is_last {
                        one.rfind(&wanted)
                    } else {
                        one.find(&wanted)
                    };
                    Some(at.map_or("-1".to_owned(), |at| at.to_string()))
                });
                (text(3), result)
            }
            "COMPARE" => {
                let (one, other) = (value(2), value(3));
                let is_same = self.are_same(&one, &other);
                let result = match text(1).as_deref() {
                    Some("EQUAL") => is_same,
                    Some("NOTEQUAL") => self.conditions.not(is_same),
                    _ => return self.report("string(COMPARE) is not read"),
                };
                let mut value = Text::default();
                value.push(result, "1");
                let not = self.conditions.not(result);
                value.push(not, "0");
                (text(4), value)
            }
            "GENEX_STRIP" => (text(2), value(1)),
            // The variables of the text are replaced once more.
            "CONFIGURE" => {
                let mut found = Text::default();
                for one in self.exact_choices(&value(1)) {
                    let when = self.conditions.and(one.when, now);
                    if when == When::NEVER {
                        continue;
                    }
                    let input = with_dollars(&plain(&one.text));
                    let result = self.expand(&input, when);
                    found.append(result.when(self.conditions, one.when));
                }
                (text(2), found)
            }
            "ASCII" | "HEX" | "REPEAT" => {
                let result = match (&*what, text(2).and_then(|text| text.parse::<usize>().ok())) {
                    ("REPEAT", Some(count)) if count < 1000 => {
                        self.changed("repeat", &value(1), |one| Some(one.repeat(count)))
                    }
                    _ => {
                        let name = if &*what == "ASCII" {
                            text(items.len() - 1)
                        } else {
                            text(2)
                        };
                        let Some(output) = name else { return };
                        return self.assign_unknown(&output, now);
                    }
                };
                (text(3), result)
            }
            // `TIMESTAMP`, `RANDOM`, `SHA256`, `JSON`...
            "RANDOM" => (
                text(items.len() - 1),
                Text::literal(self.unknown_text("a random text".into())),
            ),
            _ => {
                let Some(output) = text(1) else { return };
                return self.assign_unknown(&output, now);
            }
        };
        if let Some(output) = output {
            self.assign(&output, result, now, Level::Here);
        }
    }

    /// `string(REGEX REPLACE "a" "b" output input...)`
    fn regex_command(&mut self, items: &[Item], now: When) {
        let text = |at: usize| items.get(at).and_then(Item::always);
        let (Some(what), Some(regex)) = (text(1), text(2)) else {
            return self.report("a regular expression that is not known");
        };
        let is_replace = &*what == "REPLACE";
        let at = if is_replace { 4 } else { 3 };
        let Some(output) = text(at) else { return };
        let mut input = Text::default();
        for item in items.iter().skip(at + 1) {
            input.append(item.value.clone().when(self.conditions, item.when));
        }
        let Some(regex) = Regex::new(&plain(&regex)) else {
            self.assign_unknown(&output, now);
            return self.report("a regular expression that is not understood");
        };
        let new = plain(&text(3).unwrap_or_default());
        let mut groups = None;
        let result = self.changed("a part", &input, |one| match &*what {
            "REPLACE" => Some(regex.replace(one, &new)),
            "MATCH" => {
                let places = regex.find(one, 0);
                let (start, end) = places
                    .as_ref()
                    .and_then(|places| places[0])
                    .unwrap_or((0, 0));
                groups = Some((one.to_owned(), places.unwrap_or_default()));
                Some(one[start..end].to_owned())
            }
            "MATCHALL" => {
                let (mut found, mut from) = (Vec::new(), 0);
                while let Some((start, end)) = regex.find(one, from).and_then(|places| places[0]) {
                    if start == end {
                        break;
                    }
                    found.push(&one[start..end]);
                    from = end;
                }
                Some(found.join(";"))
            }
            _ => None,
        });
        if let Some((text, places)) = groups {
            self.set_groups(&text, &places, now);
        }
        self.assign(&output, result, now, Level::Here);
    }

    /// `math(EXPR output "1 + 2")`
    pub fn math_command(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let Some(output) = items.get(1).and_then(Item::always) else {
            return;
        };
        let value = items
            .get(2)
            .map(|item| item.value.clone())
            .unwrap_or_default();
        let result = self.changed("the value", &value, |one| {
            let letters: Vec<char> = one.chars().filter(|one| !one.is_whitespace()).collect();
            let mut at = 0;
            let value = number(&letters, &mut at, 0)?;
            (at == letters.len()).then(|| value.to_string())
        });
        self.assign(&output, result, now, Level::Here);
    }

    /// `get_filename_component(output path NAME_WE)`
    pub fn path_command(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let text = |at: usize| items.get(at).and_then(Item::always);
        let (Some(output), Some(what)) = (text(0), text(2)) else {
            return;
        };
        let base = items.iter().position(|item| item.is("BASE_DIR"));
        let base = base.and_then(|at| text(at + 1));
        let folder = match base {
            Some(base) => base.to_string(),
            None => self.absolute(&self.folder),
        };
        let value = items
            .get(1)
            .map(|item| item.value.clone())
            .unwrap_or_default();
        let mut found = Text::default();
        for choice in self.exact_choices(&value) {
            let path = &*choice.text;
            let (before, name) = path.rsplit_once('/').unwrap_or(("", path));
            // Of `a.tar.gz`: the whole end, or the last part only.
            let first = name.char_indices().skip(1).find(|(_, one)| *one == '.');
            let first = first.map_or(name.len(), |(at, _)| at);
            let last = name.rfind('.').filter(|at| *at > 0).unwrap_or(name.len());
            let part = match &*what {
                "DIRECTORY" | "PATH" => before.to_owned(),
                "NAME" => name.to_owned(),
                "NAME_WE" => name[..first].to_owned(),
                "NAME_WLE" => name[..last].to_owned(),
                "EXT" => name[first..].to_owned(),
                "LAST_EXT" => name[last..].to_owned(),
                "ABSOLUTE" | "REALPATH" => self.whole_path(&folder, path),
                _ => self.unknown_text(format!("${{{output}}}")),
            };
            found.push(choice.when, part);
        }
        self.assign(&output, found, now, Level::Here);
    }

    /// `cmake_path(GET path PARENT_PATH output)`
    pub fn cmake_path(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let text = |at: usize| items.get(at).and_then(Item::always);
        let (Some(what), Some(name)) = (text(0), text(1)) else {
            return self.report("a path that is not known");
        };
        let after = |word: &str| {
            let at = items.iter().position(|item| item.is(word))?;
            text(at + 1)
        };
        let is_there = |word: &str| items.iter().any(|item| item.is(word));
        let folder = after("BASE_DIRECTORY").map(|folder| folder.to_string());
        let folder = folder.unwrap_or_else(|| self.absolute(&self.folder));
        let last = text(items.len() - 1).unwrap_or_default();
        let given = match &*what {
            "SET" => items
                .last()
                .map(|item| item.value.clone())
                .unwrap_or_default(),
            _ => self.value(&name, now),
        };
        let output = match &*what {
            "SET" => name,
            "GET" => last,
            "APPEND" | "APPEND_STRING" | "REMOVE_FILENAME" | "REPLACE_FILENAME"
            | "REMOVE_EXTENSION" | "REPLACE_EXTENSION" | "NORMAL_PATH" | "RELATIVE_PATH"
            | "ABSOLUTE_PATH" => after("OUTPUT_VARIABLE").unwrap_or(name),
            _ => return self.assign_unknown(&last, now),
        };
        let part = text(2).unwrap_or_default();
        let mut found = Text::default();
        for choice in self.exact_choices(&given) {
            let path = &*choice.text;
            let (before, own) = path.rsplit_once('/').unwrap_or(("", path));
            let is_last = is_there("LAST_ONLY");
            let end = match is_last {
                true => own.rfind('.').filter(|at| *at > 0),
                false => own
                    .char_indices()
                    .skip(1)
                    .find(|(_, one)| *one == '.')
                    .map(|(at, _)| at),
            };
            let end = end.unwrap_or(own.len());
            let start = &path[..path.len() - own.len()];
            // The paths that come after the first name, up to a word such as `OUTPUT_VARIABLE`.
            let added = items.iter().skip(2).take_while(|item| {
                !["OUTPUT_VARIABLE", "NORMALIZE"]
                    .iter()
                    .any(|word| item.is(word))
            });
            let added: Vec<_> = added.filter_map(Item::always).collect();
            let new = match (&*what, &*part) {
                ("SET", _) if is_there("NORMALIZE") => self.simple_path(path),
                ("SET", _) => path.to_owned(),
                ("GET", "PARENT_PATH") => before.to_owned(),
                ("GET", "FILENAME") => own.to_owned(),
                ("GET", "EXTENSION") => own[end..].to_owned(),
                ("GET", "STEM") => own[..end].to_owned(),
                ("APPEND", _) => {
                    let mut all = path.to_owned();
                    for one in added {
                        let is_whole =
                            one.starts_with('/') || one.starts_with(crate::text::is_unknown);
                        all = if is_whole {
                            one.to_string()
                        } else {
                            format!("{all}/{one}")
                        };
                    }
                    all.trim_start_matches(if path.is_empty() { "/" } else { "" })
                        .to_owned()
                }
                ("APPEND_STRING", _) => format!("{path}{}", added.concat()),
                ("REMOVE_FILENAME", _) => start.to_owned(),
                ("REPLACE_FILENAME", _) => format!("{start}{part}"),
                ("REMOVE_EXTENSION", _) => format!("{start}{}", &own[..end]),
                ("REPLACE_EXTENSION", _) => {
                    let new = added.last().cloned().unwrap_or_default();
                    format!("{start}{}.{}", &own[..end], new.trim_start_matches('.'))
                }
                ("NORMAL_PATH", _) => self.simple_path(path),
                ("ABSOLUTE_PATH", _) => self.whole_path(&folder, path),
                ("RELATIVE_PATH", _) => {
                    let path = self.path_from("", &self.whole_path(&folder, path));
                    match (self.path_from("", &folder), path) {
                        (Some(from), Some(to)) => hidden(&crate::make::relative(&from, &to)),
                        _ => self.unknown_text(format!("${{{output}}}")),
                    }
                }
                _ => self.unknown_text(format!("${{{output}}}")),
            };
            found.push(choice.when, new);
        }
        self.assign(&output, found, now, Level::Here);
    }

    /// A path without `..`. A relative one stays relative.
    fn simple_path(&self, path: &str) -> String {
        if path.starts_with('/') || path.starts_with(crate::text::is_unknown) {
            return self.whole_path("", path);
        }
        let path = self.whole_path("", &format!("/{path}"));
        path.trim_start_matches('/').to_owned()
    }

    /// A path without `..`, from a folder.
    pub fn whole_path(&self, folder: &str, path: &str) -> String {
        let is_whole =
            path.starts_with('/') || path.chars().next().is_some_and(crate::text::is_unknown);
        let path = if is_whole {
            path.to_owned()
        } else {
            format!("{folder}/{path}")
        };
        // What is first is `/`, or a folder that is not known.
        let start = path.find('/').unwrap_or(path.len());
        let mut names: Vec<&str> = Vec::new();
        for name in path[start..].split('/') {
            match name {
                "" | "." => {}
                ".." if names.last().is_some_and(|last| *last != "..") => _ = names.pop(),
                _ => names.push(name),
            }
        }
        match names.is_empty() {
            true => path[..start].to_owned(),
            false => format!("{}/{}", &path[..start], names.join("/")),
        }
    }

    pub fn file_command(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let text = |at: usize| items.get(at).and_then(Item::always);
        let Some(what) = text(0) else { return };
        match &*what {
            "GLOB" | "GLOB_RECURSE" => self.glob(&items, &*what == "GLOB_RECURSE", now),
            "RELATIVE_PATH" => {
                let (Some(output), Some(from), Some(to)) = (text(1), text(2), text(3)) else {
                    return;
                };
                let (from, to) = (self.path_from("", &from), self.path_from("", &to));
                let (Some(from), Some(to)) = (from, to) else {
                    return self.assign_unknown(&output, now);
                };
                let value = Text::literal(hidden(&crate::make::relative(&from, &to)));
                self.assign(&output, value, now, Level::Here);
            }
            "TO_CMAKE_PATH" | "TO_NATIVE_PATH" => {
                if let (Some(output), Some(item)) = (text(2), items.get(1)) {
                    self.assign(&output, item.value.clone(), now, Level::Here);
                }
            }
            "REAL_PATH" => {
                if let (Some(path), Some(output)) = (text(1), text(2)) {
                    let folder = self.absolute(&self.folder);
                    let value = Text::literal(self.whole_path(&folder, &path));
                    self.assign(&output, value, now, Level::Here);
                }
            }
            "READ" => {
                let (Some(path), Some(output)) = (text(1), text(2)) else {
                    return;
                };
                let folder = self.folder.clone();
                let content = self
                    .path_from(&folder, &path)
                    .and_then(|path| self.files.text(&path));
                match content.filter(|content| content.len() <= MOST_READ && items.len() == 3) {
                    Some(content) => {
                        self.assign(&output, Text::literal(hidden(&content)), now, Level::Here);
                    }
                    None => self.assign_unknown(&output, now),
                }
            }
            "WRITE" => {
                let whole = list(self.conditions, items.get(2..).unwrap_or_default());
                let folder = self.built(&self.folder);
                if let (Some(path), Some(content)) = (text(1), whole.always())
                    && let Some(path) = self.path_from("", &self.whole_path(&folder, &path))
                    && !has_unknown(&content)
                {
                    self.write_file(&path, &plain(&content));
                }
            }
            "STRINGS" | "SIZE" | "TIMESTAMP" | "SHA256" | "MD5" | "READ_SYMLINK" => {
                if let Some(output) = text(2) {
                    self.assign_unknown(&output, now);
                }
            }
            _ => {}
        }
    }

    /// `file(GLOB output RELATIVE folder "src/*.c")`
    fn glob(&mut self, items: &[Item], is_recursive: bool, now: When) {
        let text = |at: usize| items.get(at).and_then(Item::always);
        let Some(output) = text(1) else { return };
        let mut from: Option<String> = None;
        let mut has_folders = !is_recursive;
        let mut at = 2;
        let mut found: Vec<Word> = Vec::new();
        while let Some(item) = items.get(at) {
            at += 1;
            if item.is("CONFIGURE_DEPENDS") || item.is("FOLLOW_SYMLINKS") {
                continue;
            }
            if item.is("RELATIVE") {
                from = text(at).and_then(|path| self.path_from("", &path));
                at += 1;
                continue;
            }
            if item.is("LIST_DIRECTORIES") {
                has_folders = text(at).is_some_and(|text| crate::conditions::is_on(&text));
                at += 1;
                continue;
            }
            for word in self.values(std::slice::from_ref(item), now) {
                let folder = self.folder.clone();
                let Some(pattern) = self.path_from(&folder, &word.text) else {
                    let shown = self.shown_path(&word.text);
                    self.report(format!("files whose folder is not known: {shown}"));
                    continue;
                };
                let paths = match is_recursive {
                    true => self.files.matching_inside(&pattern),
                    false => self.files.matching(&pattern),
                };
                for path in paths {
                    if !has_folders && !self.files.has(path) {
                        continue;
                    }
                    let path = match &from {
                        Some(from) => hidden(&crate::make::relative(from, path)),
                        None => self.absolute(path),
                    };
                    found.push(Word::new(word.when, path));
                }
            }
        }
        // They are in alphabetical order, and each one is there once.
        found.sort_by(|one, other| one.text.cmp(&other.text));
        found.dedup();
        self.assign(&output, Text::list(found), now, Level::Here);
    }
}

fn has_many_optional(words: &[Word]) -> bool {
    let optional = words.iter().filter(|word| word.when != When::ALWAYS);
    optional.count() > super::evaluator::MOST_OPTIONAL
}

/// -1 is the last one.
fn at_number(number: i64, length: usize) -> usize {
    let number = if number < 0 {
        number + length as i64
    } else {
        number
    };
    usize::try_from(number).unwrap_or(usize::MAX)
}

/// The value of `1+2*3`, from the least strong operator.
fn number(letters: &[char], at: &mut usize, level: usize) -> Option<i64> {
    const OPERATORS: [&[&str]; 6] = [
        &["|"],
        &["^"],
        &["&"],
        &["<<", ">>"],
        &["+", "-"],
        &["*", "/", "%"],
    ];
    let Some(operators) = OPERATORS.get(level) else {
        let first = *letters.get(*at)?;
        if matches!(first, '-' | '+' | '~') {
            *at += 1;
            let value = number(letters, at, level)?;
            return Some(match first {
                '-' => value.wrapping_neg(),
                '~' => !value,
                _ => value,
            });
        }
        if first == '(' {
            *at += 1;
            let value = number(letters, at, 0)?;
            *at += 1;
            return (letters.get(*at - 1) == Some(&')')).then_some(value);
        }
        let start = *at;
        while letters.get(*at).is_some_and(char::is_ascii_alphanumeric) {
            *at += 1;
        }
        let text: String = letters[start..*at].iter().collect();
        return match text.strip_prefix("0x") {
            Some(text) => i64::from_str_radix(text, 16).ok(),
            None => text.parse().ok(),
        };
    };
    let mut value = number(letters, at, level + 1)?;
    loop {
        let is_next = |operator: &&&str| {
            let mut wanted = operator.chars().enumerate();
            wanted.all(|(number, one)| letters.get(*at + number) == Some(&one))
        };
        let Some(operator) = operators.iter().find(is_next) else {
            return Some(value);
        };
        *at += operator.len();
        let other = number(letters, at, level + 1)?;
        value = match *operator {
            "|" => value | other,
            "^" => value ^ other,
            "&" => value & other,
            "<<" => value.checked_shl(u32::try_from(other).ok()?)?,
            ">>" => value.checked_shr(u32::try_from(other).ok()?)?,
            "+" => value.wrapping_add(other),
            "-" => value.wrapping_sub(other),
            "*" => value.wrapping_mul(other),
            "/" => value.checked_div(other)?,
            _ => value.checked_rem(other)?,
        };
    }
}
