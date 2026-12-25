//! The functions of Make, such as `$(patsubst %.o,%.c,$(OBJECTS))`. Most of them work on each word of
//! a list, and keep its condition.

use std::rc::Rc;

use super::evaluator::{Evaluator, Scope, relative};
use super::template::{Function, Template};
use super::variables::{Body, Variable};
use crate::conditions::{Test, Unknown, When};
use crate::text::{
    Text, Word, are_same, describe, has_unknown, is_filled, is_unknown, mark, only_unknown, partial,
};

impl Evaluator<'_, '_> {
    pub fn function(
        &mut self,
        function: Function,
        arguments: &[Template],
        text: &Rc<str>,
        now: When,
    ) -> Text {
        // Those that don't look at all their arguments.
        match function {
            Function::If => return self.if_function(arguments, now),
            Function::And => return self.and_function(arguments, now),
            Function::Or => return self.or_function(arguments, now),
            Function::Foreach => return self.foreach(arguments, now),
            _ => {}
        }
        let mut given = Vec::with_capacity(arguments.len());
        for argument in arguments {
            given.push(self.expand(argument, now));
        }
        let missing = Text::default();
        let get = |at: usize| given.get(at).unwrap_or(&missing);
        let (first, second, third) = (get(0), get(1), get(2));
        match function {
            Function::If | Function::And | Function::Or | Function::Foreach => unreachable!(),
            Function::Call => self.call(&given, now),
            Function::Eval => {
                if !self.is_recipe {
                    for choice in self.exact_choices(first) {
                        let when = self.conditions.and(choice.when, now);
                        if when != When::NEVER {
                            self.read(&choice.text, 0, when);
                        }
                    }
                }
                Text::default()
            }
            Function::Error => {
                // In a recipe, only this target can't be made.
                if !self.is_recipe {
                    self.refused = self.conditions.or(self.refused, now);
                }
                Text::default()
            }
            Function::Info | Function::Warning => Text::default(),
            Function::Shell => {
                let written = text.trim_start_matches(Function::Shell.name());
                self.shell(first, written.trim())
            }
            Function::File => {
                self.report(format!("a file read or written by Make: $({text})"));
                Text::default()
            }
            Function::Value => self.raw_value(first, now),
            Function::Origin => self.origin(first, now, ["undefined", "command line", "file"]),
            Function::Flavor => self.origin(first, now, ["undefined", "recursive", "recursive"]),
            Function::Strip => {
                let words = self.words(first);
                Text::list(words)
            }
            Function::Subst => self.subst(first, second, third),
            Function::PatSubst => self.for_choices(second, |all, to| {
                all.for_choices(first, |all, from| all.replaced(from, to, third))
            }),
            Function::FindString => self.find_string(first, second),
            Function::Filter | Function::FilterOut => {
                self.filter(first, second, function == Function::Filter)
            }
            Function::Sort => self.sorted(first),
            Function::FirstWord => self.word_number(1, first),
            Function::LastWord => self.last_word(first),
            Function::WordNumber => match self.number(first) {
                Some(number) => self.word_number(number, second),
                None => self.unknown_call(function, &given),
            },
            Function::WordList => match (self.number(first), self.number(second)) {
                (Some(from), Some(to)) => {
                    let mut found = Text::default();
                    for number in from..=to.min(from + 64) {
                        let word = self.word_number(number, third);
                        found.append(word);
                        found.push(When::ALWAYS, " ");
                    }
                    found
                }
                _ => self.unknown_call(function, &given),
            },
            Function::Words => self.count(first),
            Function::Dir | Function::NotDir | Function::Suffix | Function::BaseName => {
                let words = self.words(first).into_iter();
                let words: Vec<_> = words
                    .map(|word| Word::new(word.when, self.part_of(function, &word.text)))
                    .collect();
                Text::list(words)
            }
            Function::AddPrefix => self.for_choices(first, |all, prefix| {
                let words = all.words(second).into_iter();
                Text::list(words.map(|word| Word::new(word.when, format!("{prefix}{}", word.text))))
            }),
            Function::AddSuffix => self.for_choices(first, |all, suffix| {
                let words = all.words(second).into_iter();
                Text::list(words.map(|word| Word::new(word.when, format!("{}{suffix}", word.text))))
            }),
            Function::Join => {
                let (ones, others) = (self.words(first), self.words(second));
                let are_always = ones
                    .iter()
                    .chain(&others)
                    .all(|word| word.when == When::ALWAYS);
                if !are_always {
                    return self.unknown_call(function, &given);
                }
                let most = ones.len().max(others.len());
                let get = |list: &[Word], at: usize| list.get(at).map(|word| word.text.clone());
                Text::list((0..most).map(|at| {
                    let one = get(&ones, at).unwrap_or_default();
                    let other = get(&others, at).unwrap_or_default();
                    Word::new(When::ALWAYS, format!("{one}{other}"))
                }))
            }
            Function::Wildcard => self.wildcard(first),
            Function::Abspath | Function::RealPath => {
                let words = self.words(first).into_iter();
                let words: Vec<_> = words
                    .map(|word| match self.path(&word.text) {
                        Some(path) => Word::new(word.when, self.absolute(&path)),
                        None => word,
                    })
                    .collect();
                Text::list(words)
            }
        }
    }

    /// Does something for each different value of a text.
    fn for_choices(&mut self, text: &Text, mut act: impl FnMut(&mut Self, &str) -> Text) -> Text {
        let mut found = Text::default();
        for choice in self.exact_choices(text) {
            let part = act(self, choice.text.trim());
            let part = part.when(self.conditions, choice.when);
            found.append(part);
        }
        found
    }

    /// The result of a function on something that is not known: it has the text of the call.
    fn unknown_call(&mut self, function: Function, given: &[Text]) -> Text {
        let given = given.iter().map(|text| text.describe(self.conditions));
        let given = given.collect::<Vec<_>>().join(",");
        Text::literal(self.unknown_text(format!("$({} {given})", function.name())))
    }

    /// The same for one word.
    fn unknown_word(&mut self, function: Function, before: &str, word: &str) -> String {
        let word = describe(self.conditions, word);
        self.unknown_text(format!("$({} {before}{word})", function.name()))
    }

    /// What a command prints: nobody knows it before the build. `written` is the command before its
    /// variables are replaced.
    pub fn shell(&mut self, command: &Text, written: &str) -> Text {
        let choices = command.choices(self.conditions).unwrap_or_default();
        let name = match &choices[..] {
            [only] if matches!(&*only.text, "pwd" | "pwd -P" | "/bin/pwd") => {
                return Text::literal(self.absolute(&self.folder));
            }
            [only] => describe(self.conditions, &only.text),
            // `$(CC) --version` is only one unknown, whatever the compiler is.
            [first, ..] if self.uses_scope(written) => describe(self.conditions, &first.text),
            _ => written.split_whitespace().collect::<Vec<_>>().join(" "),
        };
        let unknown = Unknown::Shell(simple_command(&name).into());
        let unknown = self.conditions.unknown(unknown);
        Text::unknown(self.conditions, unknown)
    }

    /// Whether a text has a variable that is only there for a time, such as `$(1)` or `$@`.
    fn uses_scope(&self, written: &str) -> bool {
        let mut names = self.scopes.iter().flat_map(|scope| scope.keys());
        names.any(|name| {
            let forms = [
                format!("$({name})"),
                format!("${{{name}}}"),
                format!("${name}"),
            ];
            // `$CC` is `$C`, then a `C`.
            let forms = if name.chars().count() == 1 {
                &forms[..]
            } else {
                &forms[..2]
            };
            forms.iter().any(|form| written.contains(form))
        })
    }

    /// A path of the project, as `$(CURDIR)` gives it.
    pub fn absolute(&self, path: &str) -> String {
        let root = mark(self.root);
        if path.is_empty() {
            root.to_string()
        } else {
            format!("{root}/{path}")
        }
    }

    fn if_function(&mut self, arguments: &[Template], now: When) -> Text {
        let test = self.expand(&arguments[0], now);
        let filled = test.is_filled(self.conditions);
        let mut found = Text::default();
        let with = self.conditions.and(now, filled);
        let without = self.conditions.without(now, filled);
        let not_filled = self.conditions.not(filled);
        for (argument, when, is_true) in [(1, with, filled), (2, without, not_filled)] {
            if let Some(argument) = arguments.get(argument) {
                let text = self.expand(argument, when);
                let text = text.when(self.conditions, is_true);
                found.append(text);
            }
        }
        found
    }

    /// The first one that is not empty.
    fn or_function(&mut self, arguments: &[Template], now: When) -> Text {
        let mut found = Text::default();
        let mut left = When::ALWAYS;
        for argument in arguments {
            let here = self.conditions.and(left, now);
            let text = self.expand(argument, here);
            let filled = text.is_filled(self.conditions);
            let when = self.conditions.and(left, filled);
            let text = text.when(self.conditions, when);
            found.append(text);
            left = self.conditions.without(left, filled);
        }
        found
    }

    /// The last one, when all of them have some text.
    fn and_function(&mut self, arguments: &[Template], now: When) -> Text {
        let mut left = When::ALWAYS;
        let mut last = Text::default();
        for argument in arguments {
            let here = self.conditions.and(left, now);
            last = self.expand(argument, here);
            let filled = last.is_filled(self.conditions);
            left = self.conditions.and(left, filled);
        }
        last.when(self.conditions, left)
    }

    fn foreach(&mut self, arguments: &[Template], now: When) -> Text {
        let [name, list, body] = arguments else {
            return Text::default();
        };
        let name = self.expand(name, now).always().unwrap_or_default();
        let name: Rc<str> = name.trim().into();
        let list = self.expand(list, now);
        let mut found = Text::default();
        for word in self.words(&list) {
            let when = self.conditions.and(word.when, now);
            if when == When::NEVER {
                continue;
            }
            let value = Variable::done(Text::literal(word.text));
            let scope = Scope::from_iter([(name.clone(), value)]);
            self.scopes.push(scope.into());
            let text = self.expand(body, when);
            self.scopes.pop();
            let text = text.when(self.conditions, word.when);
            found.append(text);
            found.push(When::ALWAYS, " ");
        }
        found
    }

    fn call(&mut self, given: &[Text], now: When) -> Text {
        /// The arguments that are not given are empty, whatever is around the call.
        const USUAL: usize = 9;
        let name = given[0].choices(self.conditions).unwrap_or_default();
        let count = given.len().max(USUAL + 1);
        let mut scope = Scope::default();
        for number in 0..count {
            let value = given.get(number).cloned().unwrap_or_default();
            scope.insert(number.to_string().into(), Variable::done(value));
        }
        self.scopes.push(scope.into());
        let mut found = Text::default();
        for name in name {
            let when = self.conditions.and(name.when, now);
            if when != When::NEVER {
                let text = self.value(&name.text, when);
                let text = text.when(self.conditions, name.when);
                found.append(text);
            }
        }
        self.scopes.pop();
        found
    }

    /// The text of a variable, without replacing anything in it.
    fn raw_value(&mut self, name: &Text, now: When) -> Text {
        let name = name.always().unwrap_or_default();
        let known = self.find(name.trim()).cloned().unwrap_or_default();
        let mut found = Text::default();
        for part in known.parts {
            if self.conditions.and(part.when, now) != When::NEVER {
                match part.body {
                    Body::Raw(raw) => found.push(part.when, raw.text.clone()),
                    Body::Done(text) => found.push(part.when, text),
                }
            }
        }
        found
    }

    /// Where a variable comes from: nowhere, the user, or a Makefile.
    fn origin(&mut self, name: &Text, now: When, names: [&str; 3]) -> Text {
        let name = name.always().unwrap_or_default();
        let name = name.trim();
        let known = self.find(name);
        let (defined, is_assigned) = known.map_or((When::NEVER, false), |known| {
            (known.defined.0, known.is_assigned)
        });
        let mut found = Text::default();
        found.push(defined, names[2]);
        let missing = self.conditions.without(now, defined);
        if is_assigned {
            found.push(missing, names[0]);
        } else {
            let option = self.conditions.unknown(Unknown::Option(name.into()));
            let given = self.conditions.is_set(option);
            let with = self.conditions.and(missing, given);
            let without = self.conditions.without(missing, given);
            found.push(with, names[1]);
            found.push(without, names[0]);
        }
        found
    }

    fn subst(&mut self, from: &Text, to: &Text, text: &Text) -> Text {
        let (Some(from), Some(to)) = (from.always(), to.always()) else {
            let given = [from.clone(), to.clone(), text.clone()];
            return self.unknown_call(Function::Subst, &given);
        };
        if from.is_empty() {
            return text.clone();
        }
        let mut found = Text::default();
        // The spaces between the words don't have the conditions of the words.
        let pieces = if from.trim().is_empty() && text.always().is_none() {
            text.choices(self.conditions)
        } else {
            None
        };
        for piece in pieces.as_ref().unwrap_or(&text.pieces) {
            found.push(piece.when, piece.text.replace(&*from, &to));
        }
        found
    }

    /// `$(patsubst %.o,%.c,...)`
    fn replaced(&mut self, from: &str, to: &str, text: &Text) -> Text {
        let mut words = self.words(text);
        for word in &mut words {
            if let Some(stem) = stem(from, &word.text) {
                word.text = with_stem(to, stem).into();
            } else if only_unknown(&word.text).is_some() && from.contains('%') {
                let before = format!("{from},{to},");
                let found = self.unknown_word(Function::PatSubst, &before, &word.text);
                word.text = found.into();
            }
        }
        Text::list(words)
    }

    /// `$(OBJECTS:.o=.c)` or `$(OBJECTS:%.o=%.c)`
    pub fn replaced_ends(&mut self, from: &Text, to: &Text, text: &Text) -> Text {
        self.for_choices(from, |all, from| {
            all.for_choices(to, |all, to| {
                if from.contains('%') {
                    all.replaced(from, to, text)
                } else {
                    all.replaced(&format!("%{from}"), &format!("%{to}"), text)
                }
            })
        })
    }

    fn find_string(&mut self, wanted: &Text, text: &Text) -> Text {
        self.for_choices(wanted, |all, wanted| {
            if wanted.is_empty() {
                return Text::default();
            }
            let texts = match text.always() {
                Some(text) => vec![Word::new(When::ALWAYS, text)],
                None => all.words(text),
            };
            let mut found = When::NEVER;
            for word in texts {
                let mut here = When::NEVER;
                if word.text.contains(wanted) {
                    here = When::ALWAYS;
                } else {
                    for unknown in word.text.chars().filter(|one| is_unknown(*one)) {
                        let text = partial(all.conditions, &unknown.to_string());
                        let wanted = partial(all.conditions, wanted);
                        let test = all.conditions.test(Test::Contains(text, wanted));
                        here = all.conditions.or(here, test);
                    }
                }
                let here = all.conditions.and(here, word.when);
                found = all.conditions.or(found, here);
            }
            Text::literal(wanted).when(all.conditions, found)
        })
    }

    fn filter(&mut self, patterns: &Text, text: &Text, is_kept: bool) -> Text {
        let patterns = self.words(patterns);
        let mut found = Vec::new();
        for word in self.words(text) {
            let mut left = word.when;
            for pattern in &patterns {
                let is_same = self.is_like(&pattern.text, &word.text);
                let when = self.conditions.and(is_same, pattern.when);
                let kept = self.conditions.and(left, when);
                left = self.conditions.without(left, when);
                if is_kept && kept != When::NEVER {
                    // An unknown that is `yes` can be written `yes`.
                    let is_known = !pattern.text.contains('%') && !has_unknown(&pattern.text);
                    let text = if is_known { &pattern.text } else { &word.text };
                    found.push(Word::new(kept, text.clone()));
                }
            }
            if !is_kept && left != When::NEVER {
                found.push(Word::new(left, word.text));
            }
        }
        Text::list(found)
    }

    /// When a word is the one of a pattern.
    fn is_like(&mut self, pattern: &str, word: &str) -> When {
        if !pattern.contains('%') {
            return are_same(self.conditions, pattern, word);
        }
        if stem(pattern, word).is_some() {
            return When::ALWAYS;
        }
        if !has_unknown(word) && !has_unknown(pattern) {
            return When::NEVER;
        }
        let (start, end) = pattern.split_once('%').unwrap_or_default();
        // `lib$(A).a` never ends with `.o`.
        let known_start = &word[..word.find(is_unknown).unwrap_or(0)];
        let last = word.rfind(is_unknown).unwrap_or(0);
        let known_end = word[last..].trim_start_matches(is_unknown);
        let can_start = start.starts_with(known_start) || known_start.starts_with(start);
        let can_end = end.ends_with(known_end) || known_end.ends_with(end);
        if !can_start || !can_end {
            return When::NEVER;
        }
        let word = partial(self.conditions, word);
        let pattern = partial(self.conditions, pattern);
        self.conditions.test(Test::Like(word, pattern))
    }

    fn sorted(&mut self, text: &Text) -> Text {
        let mut words = self.words(text);
        words.sort_by(|one, other| one.text.cmp(&other.text));
        let mut found: Vec<Word> = Vec::with_capacity(words.len());
        for word in words {
            match found.last_mut().filter(|last| last.text == word.text) {
                Some(last) => last.when = self.conditions.or(last.when, word.when),
                None => found.push(word),
            }
        }
        Text::list(found)
    }

    fn number(&mut self, text: &Text) -> Option<usize> {
        text.always()?.trim().parse().ok()
    }

    /// When a word is there: `$(OPTION)` alone can also be empty. A command usually prints something.
    fn is_there(&mut self, word: &Word) -> When {
        let unknown = only_unknown(&word.text).map(|unknown| self.conditions.get(unknown));
        if !matches!(unknown, Some(Unknown::Option(_))) {
            return word.when;
        }
        let filled = is_filled(self.conditions, &word.text);
        self.conditions.and(word.when, filled)
    }

    /// The word of a list that has this number, from 1.
    fn word_number(&mut self, number: usize, text: &Text) -> Text {
        let mut found = Text::default();
        // When each number of words comes before.
        let mut before = vec![When::ALWAYS];
        for word in self.words(text) {
            let there = self.is_there(&word);
            if let Some(&when) = before.get(number.wrapping_sub(1)) {
                found.push(self.conditions.and(when, there), word.text);
            }
            before = self.counted(&before, there, number);
            if before.iter().all(|when| *when == When::NEVER) {
                break;
            }
        }
        found
    }

    /// Adds a word to the number of words that are there. Only the first numbers are kept.
    fn counted(&mut self, before: &[When], there: When, most: usize) -> Vec<When> {
        let mut after = vec![When::NEVER; (before.len() + 1).min(most)];
        for (count, &when) in before.iter().enumerate() {
            let with = self.conditions.and(when, there);
            let without = self.conditions.without(when, there);
            if count < after.len() {
                after[count] = self.conditions.or(after[count], without);
            }
            if count + 1 < after.len() {
                after[count + 1] = self.conditions.or(after[count + 1], with);
            }
        }
        after
    }

    fn last_word(&mut self, text: &Text) -> Text {
        let mut found = Text::default();
        let mut left = When::ALWAYS;
        for word in self.words(text).into_iter().rev() {
            let there = self.is_there(&word);
            found.push(self.conditions.and(left, there), word.text);
            left = self.conditions.without(left, there);
            if left == When::NEVER {
                break;
            }
        }
        found
    }

    fn count(&mut self, text: &Text) -> Text {
        /// With more words that are not always there, it is not worth it.
        const MOST: usize = 12;
        let words = self.words(text);
        let (always, others): (Vec<_>, Vec<_>) = words
            .iter()
            .partition(|word| word.when == When::ALWAYS && only_unknown(&word.text).is_none());
        if others.len() > MOST {
            return self.unknown_call(Function::Words, std::slice::from_ref(text));
        }
        let mut counts = vec![When::ALWAYS];
        for word in others {
            let there = self.is_there(word);
            counts = self.counted(&counts, there, MOST + 2);
        }
        let mut found = Text::default();
        for (count, when) in counts.into_iter().enumerate() {
            found.push(when, (always.len() + count).to_string());
        }
        found
    }

    /// `src/` and `a.c` for `src/a.c`, its suffix `.c`, or `src/a` without it.
    fn part_of(&mut self, function: Function, word: &str) -> String {
        let known = word.rfind(is_unknown);
        let known = known.map_or(0, |at| {
            at + word[at..].chars().next().map_or(0, char::len_utf8)
        });
        let slash = word.rfind('/');
        let dot = word
            .rfind('.')
            .filter(|dot| slash.is_none_or(|slash| *dot > slash));
        // What is after the unknown decides, when it is enough.
        let is_sure = |at: Option<usize>| known == 0 || at.is_some_and(|at| at >= known);
        match function {
            Function::Dir | Function::NotDir if is_sure(slash) => {
                let (folder, file) = word.split_at(slash.map_or(0, |at| at + 1));
                match (function, folder) {
                    (Function::NotDir, _) => file.to_owned(),
                    (_, "") => "./".to_owned(),
                    _ => folder.to_owned(),
                }
            }
            Function::Suffix if is_sure(dot) => dot.map_or("", |dot| &word[dot..]).to_owned(),
            Function::BaseName if is_sure(dot) => word[..dot.unwrap_or(word.len())].to_owned(),
            _ => self.unknown_word(function, "", word),
        }
    }

    /// The files of the project that a pattern gives. The others are not known.
    fn wildcard(&mut self, patterns: &Text) -> Text {
        let mut found = Text::default();
        for word in self.words(patterns) {
            let pattern = &word.text;
            let Some(path) = self.path(pattern) else {
                let unknown = self.unknown_word(Function::Wildcard, "", pattern);
                found.push(word.when, unknown);
                found.push(When::ALWAYS, " ");
                continue;
            };
            for file in self.files.matching(&path) {
                let shown = self.shown_like(pattern, file);
                found.push(word.when, shown);
                found.push(When::ALWAYS, " ");
            }
        }
        found
    }

    /// A path of the project written like a pattern that gives it: `../src/a.c` for `../src/*.c`.
    fn shown_like(&self, pattern: &str, file: &str) -> String {
        let fixed = pattern.find(['*', '?', '[']).unwrap_or(pattern.len());
        let folder = pattern[..fixed].rfind('/').map_or("", |at| &pattern[..=at]);
        if let Some(inside) = self.path(folder)
            && let Some(rest) = file.strip_prefix(&inside)
        {
            return format!("{folder}{}", rest.trim_start_matches('/'));
        }
        relative(&self.folder, file)
    }
}

/// The same command without what doesn't change its result: `uname -s` can be written in many ways,
/// such as `sh -c 'uname -s 2>/dev/null || echo not'`.
fn simple_command(command: &str) -> String {
    let mut simple = command.trim();
    let quoted = simple.strip_prefix("sh -c '");
    if let Some(inside) = quoted.and_then(|rest| rest.strip_suffix('\''))
        && !inside.contains('\'')
    {
        simple = inside.trim();
    }
    if let Some((before, after)) = simple.rsplit_once("|| echo ")
        && !after.trim().contains(char::is_whitespace)
    {
        simple = before.trim();
    }
    simple = simple.strip_suffix("2>/dev/null").unwrap_or(simple).trim();
    match simple {
        "uname" => "uname -s".to_owned(),
        _ => simple.to_owned(),
    }
}

/// What `%` is in `lib%.a` for a word such as `libz.a`.
pub(crate) fn stem<'w>(pattern: &str, word: &'w str) -> Option<&'w str> {
    let Some((start, end)) = pattern.split_once('%') else {
        return (pattern == word).then_some("");
    };
    let rest = word.strip_prefix(start)?;
    rest.strip_suffix(end)
}

/// Puts a stem in place of the first `%`.
pub(crate) fn with_stem(pattern: &str, stem: &str) -> String {
    pattern.replacen('%', stem, 1)
}
