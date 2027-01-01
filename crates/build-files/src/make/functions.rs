//! The functions of Make, such as `$(patsubst %.o,%.c,$(OBJECTS))`. Most of them work on each word of
//! a list, and keep its condition.

use std::rc::Rc;

use super::evaluator::{Evaluator, Scope, relative};
use super::links::existing;
use super::template::{Function, Template};
use super::variables::{Body, Origin, Variable};
use crate::conditions::{Test, Unknown, When};
use crate::hash::HashMap;
use crate::text::{
    Text, Word, are_same, can_be_same, describe, has_unknown, is_filled, is_unknown, mark,
    only_unknown, partial,
};

/// How many words that depend on options a word with an unknown is compared with, one by one. Each answer
/// depends on other options, so all of them together can be a condition with `2^n` cases.
const MOST_COMPARED: usize = 4;

/// Beyond this number of words, when each one of them is there is not a part of the answer.
const MOST_REASONS: usize = 64;

/// What `$(origin)` says of an option.
const USER: &str = "command line";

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
                    for block in first.blocks() {
                        for choice in self.exact_choices(&block) {
                            let when = self.conditions.and(choice.when, now);
                            if when != When::NEVER {
                                self.read(&choice.text, 0, when);
                            }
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
            Function::Origin => self.origin(first, now),
            Function::Flavor => self.flavor(first, now),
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
                (Some(from), Some(to)) => match self.words_between(from, to, third) {
                    Some(words) => Text::list(words),
                    None => self.unknown_call(function, &given),
                },
                _ => self.unknown_call(function, &given),
            },
            Function::Words => self.count(first),
            Function::Dir | Function::NotDir | Function::Suffix | Function::BaseName => {
                let words = self.words(first).into_iter();
                let words: Vec<_> = words
                    .map(|word| Word::new(self.is_there(&word), self.part_of(function, &word.text)))
                    .collect();
                Text::list(words)
            }
            Function::AddPrefix => self.for_choices(first, |all, prefix| {
                all.for_words(second, |word| format!("{prefix}{word}"))
            }),
            Function::AddSuffix => self.for_choices(first, |all, suffix| {
                all.for_words(second, |word| format!("{word}{suffix}"))
            }),
            Function::Join => {
                let (ones, others) = (self.words(first), self.words(second));
                let mut all = ones.iter().chain(&others);
                let are_always = all.all(|word| self.is_there(word) == When::ALWAYS);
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

    /// Changes each word of a list. An option that nobody gives is not a word.
    fn for_words(&mut self, text: &Text, change: impl Fn(&str) -> String) -> Text {
        let words = self.words(text).into_iter();
        let words: Vec<_> = words
            .map(|word| Word::new(self.is_there(&word), change(&word.text)))
            .collect();
        Text::list(words)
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
        let echoed = choices.iter().map(|choice| {
            let text = echoed(&choice.text)?;
            Some(Word::new(choice.when, text))
        });
        if !choices.is_empty()
            && let Some(echoed) = echoed.collect::<Option<Vec<_>>>()
        {
            let mut found = Text::default();
            for word in echoed {
                found.push(word.when, word.text);
            }
            return found;
        }
        let name = match &choices[..] {
            [only] if matches!(&*only.text, "pwd" | "pwd -P" | "/bin/pwd") => {
                return Text::literal(self.absolute(&self.folder));
            }
            [only] => describe(self.conditions, &only.text),
            // `$(CC) --version` is only one unknown, whatever the compiler is.
            [first, ..] if self.uses_scope(written) => describe(self.conditions, &first.text),
            _ => written.split_whitespace().collect::<Vec<_>>().join(" "),
        };
        let is_date = name.contains("-newer") && !self.up_to_date.is_empty();
        if is_date && self.up_to_date.iter().all(|file| name.contains(file)) {
            return Text::default();
        }
        let unknown = Unknown::Shell(simple_command(&name).into());
        let unknown = self.conditions.unknown(unknown);
        Text::unknown(self.conditions, unknown)
    }

    /// Whether a text has a variable that is only there for a time, such as `$(1)` or `$@`.
    fn uses_scope(&self, written: &str) -> bool {
        self.inherited.reads_all_of(written);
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
        for mut word in self.words(&list) {
            // `$(foreach folder,$(FOLDERS),-I$(folder))`: nothing when nobody gives them.
            word.when = self.is_there(&word);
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
                let text = self.value_of(&name.text, when, true);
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
        for part in known.parts.iter() {
            if self.conditions.and(part.when, now) != When::NEVER {
                match &part.body {
                    Body::Raw(raw) => found.push(part.when, raw.text.clone()),
                    Body::Done(text) => found.push(part.when, text.clone()),
                }
            }
        }
        found
    }

    /// Where a variable comes from: nowhere, the user, a Makefile...
    fn origin(&mut self, name: &Text, now: When) -> Text {
        let name = name.always().unwrap_or_default();
        let name = name.trim();
        let known = self.find(name).cloned().unwrap_or_default();
        let mut found = Text::default();
        let mut left = known.defined.0;
        for (when, origin) in known.origins {
            let when = self.conditions.and(when, left);
            left = self.conditions.without(left, when);
            let shown = match origin {
                Origin::Usual => "default",
                Origin::User => USER,
                Origin::Environment => "environment",
            };
            found.push(when, shown);
        }
        found.push(left, "file");
        let missing = self.conditions.without(now, known.defined.0);
        self.push_missing(&mut found, name, missing, known.is_assigned, USER);
        found
    }

    /// Whether the value of a variable is replaced each time, or only once.
    fn flavor(&mut self, name: &Text, now: When) -> Text {
        let name = name.always().unwrap_or_default();
        let name = name.trim();
        let known = self.find(name).cloned().unwrap_or_default();
        let (defined, mut simple) = (known.defined.0, known.simple.0);
        for (when, _) in known.origins {
            // Those of the command line and of the environment are never simple.
            simple = self.conditions.without(simple, when);
        }
        let mut found = Text::default();
        found.push(self.conditions.and(defined, simple), "simple");
        found.push(self.conditions.without(defined, simple), "recursive");
        let missing = self.conditions.without(now, defined);
        self.push_missing(&mut found, name, missing, known.is_assigned, "recursive");
        found
    }

    /// Adds what `$(origin)` and `$(flavor)` say of a variable that no Makefile gives. `given` is for
    /// when the user gives it.
    fn push_missing(
        &mut self,
        found: &mut Text,
        name: &str,
        missing: When,
        is_assigned: bool,
        given: &str,
    ) {
        let mut without = missing;
        if !is_assigned {
            let option = self.conditions.unknown(Unknown::Option(name.into()));
            let is_given = self.conditions.is_set(option);
            let with = self.conditions.and(missing, is_given);
            without = self.conditions.without(missing, is_given);
            found.push(with, given);
        }
        found.push(without, "undefined");
    }

    fn subst(&mut self, from: &Text, to: &Text, text: &Text) -> Text {
        let (Some(from), Some(to)) = (from.always(), to.always()) else {
            let given = [from.clone(), to.clone(), text.clone()];
            // `$(subst $(CC_FLAGS_FTRACE),,$(CFLAGS))` removes options, which depend on others.
            let is_removed = to.pieces.iter().all(|piece| piece.text.trim().is_empty());
            let mut options = self.words(from).into_iter();
            if is_removed && options.all(|word| word.text.starts_with('-')) {
                return self.filter(from, text, false);
            }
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
            Some(text.joined_for(self.conditions, &from))
        };
        // `$(subst ",,$(NAME))` is the usual way to remove quotes: an option rarely has some.
        let changes_all = from.chars().any(char::is_alphanumeric);
        for piece in pieces.as_ref().unwrap_or(&text.pieces) {
            let mut known = piece.text.replace(&*from, &to);
            if changes_all && has_unknown(&known) {
                let mut changed = String::new();
                for letter in known.chars() {
                    if is_unknown(letter) {
                        let before = format!("{from},{to},");
                        let letter = letter.to_string();
                        changed += &self.unknown_word(Function::Subst, &before, &letter);
                    } else {
                        changed.push(letter);
                    }
                }
                known = changed;
            }
            found.push(piece.when, known);
        }
        found
    }

    /// `$(patsubst %.o,%.c,...)`
    fn replaced(&mut self, from: &str, to: &str, text: &Text) -> Text {
        let has_pattern = from.contains('%');
        let mut words = self.words(text);
        // `$(NAME:"%"=%)` only removes the quotes of a text: an option is then the same one.
        let removes_quotes = from == "\"%\"" && to == "%";
        for word in &mut words {
            if removes_quotes && only_unknown(&word.text).is_some() {
                word.when = self.is_there(word);
                continue;
            }
            if let Some(stem) = stem(from, &word.text) {
                word.when = self.is_there(word);
                word.text = match has_pattern {
                    true => with_stem(to, stem).into(),
                    false => to.into(),
                };
            } else if only_unknown(&word.text).is_some() && has_pattern {
                let before = format!("{from},{to},");
                let found = self.unknown_word(Function::PatSubst, &before, &word.text);
                word.when = self.is_there(word);
                word.text = found.into();
            }
        }
        if has_pattern || !words.iter().any(|word| has_unknown(&word.text)) {
            return Text::list(words);
        }
        // `$(patsubst y,1,$(OPTION))`
        let mut found = Vec::with_capacity(words.len());
        for word in words {
            let is_same = match has_unknown(&word.text) {
                true => are_same(self.conditions, &word.text, from),
                false => When::NEVER,
            };
            found.push(Word::new(self.conditions.and(word.when, is_same), to));
            found.push(Word::new(
                self.conditions.without(word.when, is_same),
                word.text,
            ));
        }
        found.retain(|word| word.when != When::NEVER);
        Text::list(found)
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
        let list = patterns;
        let patterns = self.words(patterns);
        // Most of them are plain words: a long list is not compared one by one with another long list.
        let mut same: HashMap<&str, Vec<usize>> = HashMap::default();
        let mut special = Vec::new();
        for (at, pattern) in patterns.iter().enumerate() {
            if pattern.text.contains('%') || has_unknown(&pattern.text) {
                special.push(at);
            } else {
                same.entry(&pattern.text).or_default().push(at);
            }
        }
        let mut found = Vec::new();
        // The text of the whole list, once it is needed.
        let mut whole: Option<String> = None;
        for word in self.words(text) {
            let mut left = word.when;
            let is_compared = |pattern: &&Word| {
                // `$(filter a b,$(A))` only looks at one option.
                has_unknown(&word.text)
                    && (has_unknown(&pattern.text) || pattern.when != When::ALWAYS)
                    && pattern.text != word.text
                    && (pattern.text.contains('%') || can_be_same(&pattern.text, &word.text))
            };
            let compared = patterns.iter().filter(is_compared).count();
            let has_many = compared > MOST_COMPARED;
            if has_many {
                // Only one question for all of them, without saying when each one is there if there are too many.
                let mut there = When::NEVER;
                if compared > MOST_REASONS {
                    there = When::ALWAYS;
                }
                for pattern in patterns.iter().filter(is_compared) {
                    if there == When::ALWAYS {
                        break;
                    }
                    there = self.conditions.or(there, pattern.when);
                }
                let shown = describe(self.conditions, &word.text);
                // The whole list: another one can start with the same words.
                let list = whole.get_or_insert_with(|| list.describe(self.conditions));
                let text = format!("{shown} is in {list}");
                let is_one = self.conditions.test(Test::Other(text.into()));
                let when = self.conditions.and(there, is_one);
                let kept = self.conditions.and(left, when);
                left = self.conditions.without(left, when);
                if is_kept && kept != When::NEVER {
                    found.push(Word::new(kept, word.text.clone()));
                }
            }
            let numbers: Vec<usize> = if has_unknown(&word.text) {
                (0..patterns.len()).collect()
            } else {
                let same = same.get(&*word.text).into_iter().flatten();
                let mut numbers: Vec<_> = same.chain(&special).copied().collect();
                numbers.sort_unstable();
                numbers
            };
            for pattern in numbers.into_iter().map(|at| &patterns[at]) {
                if has_many && is_compared(&pattern) {
                    continue;
                }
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
        match self.words_between(number, number, text) {
            Some(words) => {
                for word in words {
                    found.push(word.when, word.text);
                }
                found
            }
            None => self.unknown_call(Function::WordNumber, std::slice::from_ref(text)),
        }
    }

    /// The words of a list whose number is between two others. `None` when too many of the first ones
    /// depend on the configuration.
    fn words_between(&mut self, from: usize, to: usize, text: &Text) -> Option<Vec<Word>> {
        /// The different numbers that a word can have.
        const MOST: usize = 64;
        let mut found = Vec::new();
        // How many words are always before, and when there are 0, 1, 2... more.
        let mut least = 0;
        let mut before = vec![When::ALWAYS];
        for word in self.words(text) {
            if least >= to {
                break;
            }
            let there = self.is_there(&word);
            let mut here = When::NEVER;
            for (more, &when) in before.iter().enumerate() {
                if (from..=to).contains(&(least + more + 1)) {
                    here = self.conditions.or(here, when);
                }
            }
            let here = self.conditions.and(here, there);
            if here != When::NEVER {
                found.push(Word::new(here, word.text));
            }
            if there == When::ALWAYS {
                least += 1;
                continue;
            }
            before = self.counted(&before, there, usize::MAX);
            let never = before.iter().take_while(|when| **when == When::NEVER);
            let never = never.count();
            before.drain(..never);
            least += never;
            if before.len() > MOST {
                return None;
            }
        }
        Some(found)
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
            if !pattern.contains(['*', '?', '[']) && self.is_made_and_included(&path) {
                // Before the build it isn't there, and nobody knows which one of them reads this.
                let shown = describe(self.conditions, pattern);
                let is_there = Test::Other(format!("the file {shown} is there").into());
                let is_there = self.conditions.test(is_there);
                let when = self.conditions.and(word.when, is_there);
                found.push(when, pattern.clone());
                found.push(When::ALWAYS, " ");
                continue;
            }
            if has_unknown(&path) && !path.contains(['*', '?', '[']) {
                // `boards/$(BOARD)/common`: it is there for the boards that have this folder.
                let mut there = When::NEVER;
                for file in existing(self.conditions, self.files, &path) {
                    there = self.conditions.or(there, file.when);
                }
                let when = self.conditions.and(word.when, there);
                found.push(when, self.absolute(&path));
                found.push(When::ALWAYS, " ");
                continue;
            }
            for file in self.files.matching(&path) {
                let shown = self.shown_like(pattern, file);
                found.push(word.when, shown);
                found.push(When::ALWAYS, " ");
            }
        }
        found
    }

    /// Whether a file isn't in the project, and the Makefile that is read includes it: something has to make it.
    fn is_made_and_included(&self, path: &str) -> bool {
        if self.files.has(path) || self.files.has_folder(path) {
            return false;
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        let text = self.files.text(&self.place.file).unwrap_or_default();
        text.lines().any(|line| {
            let mut words = line.split_whitespace();
            matches!(words.next(), Some("include" | "-include" | "sinclude"))
                && words.any(|word| word.rsplit('/').next() == Some(name))
        })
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

/// What `echo a b` writes, when the shell has nothing to replace in it.
fn echoed(command: &str) -> Option<String> {
    // `echo $(CURDIR) | sed -e 's/ /\\ /g'`: without any space, it changes nothing.
    if let Some((echo, sed)) = command.split_once('|') {
        let script = sed.trim().strip_prefix("sed ")?.trim_start();
        let script = script.strip_prefix("-e ").unwrap_or(script).trim();
        let is_for_spaces = script.starts_with("'s/ /") && script.ends_with("/g'");
        let found = echoed(echo).filter(|_| is_for_spaces)?;
        return (!found.contains(' ')).then_some(found);
    }
    const SPECIAL: &str = "|&;<>()$`\\\"'*?[]#~{}!\n";
    let text = command.trim().strip_prefix("echo ")?;
    let words: Vec<_> = text.split_whitespace().collect();
    let is_option = words.first().is_some_and(|word| word.starts_with('-'));
    (!is_option && !text.contains(|one| SPECIAL.contains(one))).then(|| words.join(" "))
}
