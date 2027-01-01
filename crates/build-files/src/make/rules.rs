//! The rules of a Makefile: what each target needs, and the commands that make it.

use std::rc::Rc;

use super::evaluator::Assign;
use super::functions::{stem, with_stem};
use super::template::Template;
use super::variables::Defined;
use crate::Place;
use crate::conditions::{Conditions, When};
use crate::hash::HashMap;
use crate::text::Word;

#[derive(Clone, Debug, Default)]
pub(crate) struct Rules {
    pub all: Vec<Rc<Rule>>,
    /// The rules of each target that is written in full, with when it is there in each one.
    explicit: HashMap<Rc<str>, Vec<(usize, Vec<When>)>>,
    /// Those for a pattern such as `%.o`.
    patterns: Vec<usize>,
    /// `target: CFLAGS += -g`
    pub variables: Vec<TargetVariable>,
    /// Those of each target, and those for a pattern.
    variables_of: HashMap<Rc<str>, Vec<usize>>,
    pattern_variables: HashMap<Rc<str>, Vec<usize>>,
    /// Where `vpath` looks for the files of each pattern.
    pub folders: Vec<(Rc<str>, Word)>,
    /// When a target is not a file.
    phony: HashMap<Rc<str>, When>,
    /// When the rules that Make knows by itself are not used.
    pub without_usual: Defined,
    /// The first target: Make makes it when nothing is asked.
    pub first: Vec<Word>,
}

#[derive(Clone, Debug)]
pub(crate) struct Rule {
    pub place: Place,
    pub targets: Vec<Word>,
    /// `%.o` in `$(OBJECTS): %.o: %.c`
    pub pattern: Option<Rc<str>>,
    /// Those after a `|` are only made before: `$^` doesn't contain them.
    pub prerequisites: Vec<(Word, bool)>,
    pub recipe: Vec<Recipe>,
    /// Make knows it by itself.
    pub is_usual: bool,
    /// `all::`: each rule of the target is made on its own, with only what it needs itself.
    pub is_double: bool,
}

/// A line of commands.
#[derive(Clone, Debug)]
pub(crate) struct Recipe {
    pub when: When,
    pub place: Place,
    pub text: Rc<Template>,
}

#[derive(Clone, Debug)]
pub(crate) struct TargetVariable {
    pub target: Word,
    /// The same for all the targets of a line.
    pub line: usize,
    pub name: Rc<str>,
    pub how: Assign,
    pub value: Rc<str>,
    pub is_override: bool,
}

/// A rule that can make a target.
#[derive(Clone, Debug)]
pub(crate) struct Match {
    pub rule: usize,
    pub when: When,
    pub stem: Rc<str>,
    /// The folder of the target, when the pattern has none: it is also the one of the prerequisites.
    pub folder: Rc<str>,
}

impl Rule {
    /// Whether two rules have the same targets and the same prerequisites, as they are written.
    fn is_like(&self, other: &Self) -> bool {
        let texts = |words: &[Word], others: &[Word]| {
            let words = words.iter().map(|word| &word.text);
            words.eq(others.iter().map(|word| &word.text))
        };
        let needed = |rule: &Self| -> Vec<_> {
            let words = rule.prerequisites.iter();
            words
                .map(|(word, is_before)| (word.text.clone(), *is_before))
                .collect()
        };
        texts(&self.targets, &other.targets) && needed(self) == needed(other)
    }
}

impl Rules {
    /// Says that the rules read until now are those that Make knows by itself.
    pub fn end_of_usual(&mut self) {
        for rule in &mut self.all {
            Rc::make_mut(rule).is_usual = true;
        }
    }

    pub fn add(&mut self, mut rule: Rule) -> usize {
        let number = self.all.len();
        // `.c.o:` is an old way to write `%.o: %.c`.
        if let [target] = &rule.targets[..]
            && rule.prerequisites.is_empty()
            && let Some((from, to)) = suffixes(&target.text)
        {
            let when = target.when;
            let needed = Word::new(when, format!("%{from}"));
            rule.targets = vec![Word::new(when, format!("%{to}"))];
            rule.prerequisites = vec![(needed, false)];
        }
        let is_pattern = rule.pattern.is_none() && rule.targets[0].text.contains('%');
        if is_pattern {
            // The last one of two rules with the same pattern replaces the other.
            let mut known = self.patterns.iter();
            let same = known.position(|&other| {
                let other = &self.all[other];
                !other.is_usual && other.is_like(&rule)
            });
            self.patterns
                .insert(same.unwrap_or(self.patterns.len()), number);
        } else {
            for target in &rule.targets {
                let rules = self.explicit.entry(target.text.clone()).or_default();
                match rules.last_mut() {
                    // The same one, in other configurations.
                    Some((last, whens)) if *last == number => whens.push(target.when),
                    _ => rules.push((number, vec![target.when])),
                }
            }
            // `../out/prog` can be the first one, not `.config`.
            let first = &rule.targets[0].text;
            if !rule.is_usual && (!first.starts_with('.') || first.contains('/')) {
                self.first.push(rule.targets[0].clone());
            }
        }
        self.all.push(Rc::new(rule));
        number
    }

    /// Reads `.PHONY: all`, `.SUFFIXES:`... `false` when the name is the one of a usual target.
    pub fn add_special(
        &mut self,
        conditions: &mut Conditions,
        name: &str,
        words: &[(Word, bool)],
        now: When,
    ) -> bool {
        match name {
            ".PHONY" => {
                for (word, _) in words {
                    let known = self.phony.entry(word.text.clone()).or_insert(When::NEVER);
                    *known = conditions.or(*known, word.when);
                }
            }
            ".SUFFIXES" if words.is_empty() => {
                self.without_usual.0 = conditions.or(self.without_usual.0, now);
            }
            _ => return is_special(name),
        }
        true
    }

    pub fn add_variable(&mut self, variable: TargetVariable) {
        let number = self.variables.len();
        let target = &variable.target.text;
        let variables = match target.contains('%') {
            true => &mut self.pattern_variables,
            false => &mut self.variables_of,
        };
        variables.entry(target.clone()).or_default().push(number);
        self.variables.push(variable);
    }

    /// The variables that come with a target. Those of the patterns come first, from the least precise
    /// one, then those of the target itself.
    pub fn variables_of(&self, target: &str) -> Vec<usize> {
        let mut patterns = Vec::new();
        for (pattern, numbers) in &self.pattern_variables {
            if let Some(stem) = stem(pattern, target) {
                patterns.extend(numbers.iter().map(|&number| (number, stem.len())));
            }
        }
        // In the order of the file for those that are as precise.
        patterns.sort_by_key(|&(number, stem)| (std::cmp::Reverse(stem), number));
        let own = self.variables_of.get(target).into_iter().flatten();
        let patterns = patterns.into_iter().map(|(number, _)| number);
        patterns.chain(own.copied()).collect()
    }

    pub fn phony(&self, target: &str) -> When {
        self.phony.get(target).copied().unwrap_or(When::NEVER)
    }

    /// The targets that are written in full, in the order of the file.
    pub fn targets(&self) -> impl Iterator<Item = &Word> {
        let rules = self.all.iter().filter(|rule| !rule.is_usual);
        let explicit =
            rules.filter(|rule| rule.pattern.is_some() || !rule.targets[0].text.contains('%'));
        explicit.flat_map(|rule| &rule.targets)
    }

    pub fn is_target(&self, target: &str) -> bool {
        self.explicit.contains_key(target)
    }

    /// When a file is the target of a rule.
    pub fn target_when(&self, conditions: &mut Conditions, target: &str) -> When {
        let mut when = When::NEVER;
        for (_, whens) in self.explicit.get(target).into_iter().flatten() {
            for &same in whens {
                when = conditions.or(when, same);
            }
        }
        when
    }

    /// The rules where a target is written in full.
    pub fn explicit(&self, conditions: &mut Conditions, target: &str) -> Vec<Match> {
        let mut found = Vec::new();
        for (number, whens) in self.explicit.get(target).into_iter().flatten() {
            let rule = &self.all[*number];
            let mut when = When::NEVER;
            for &same in whens {
                when = conditions.or(when, same);
            }
            let stem = rule.pattern.as_deref().map(|pattern| stem(pattern, target));
            // `a.c: %.o: %.c` says nothing of `a.c`.
            let Some(stem) = stem.unwrap_or(Some("")) else {
                continue;
            };
            found.push(Match {
                rule: *number,
                when,
                stem: stem.into(),
                folder: "".into(),
            });
        }
        found
    }

    /// The rules with a pattern that could make a target. The closest patterns come first.
    pub fn implicit(&self, conditions: &mut Conditions, target: &str) -> Vec<Match> {
        let (folder, name) = target
            .rsplit_once('/')
            .map_or(("", target), |(folder, name)| {
                (&target[..=folder.len()], name)
            });
        let mut found = Vec::new();
        for &number in &self.patterns {
            for pattern in &self.all[number].targets {
                let (inside, folder) = if pattern.text.contains('/') {
                    (target, "")
                } else {
                    (name, folder)
                };
                if let Some(stem) = stem(&pattern.text, inside)
                    && !stem.is_empty()
                {
                    found.push(Match {
                        rule: number,
                        when: pattern.when,
                        stem: stem.into(),
                        folder: folder.into(),
                    });
                    break;
                }
            }
        }
        // Those of the project come before the usual ones.
        found.sort_by_key(|found| (self.all[found.rule].is_usual, found.stem.len()));
        // A rule replaces those that have the same pattern, even when it has no command.
        for at in 1..found.len() {
            let (before, rest) = found.split_at_mut(at);
            let here = &mut rest[0];
            for other in before {
                if self.all[other.rule].is_like(&self.all[here.rule]) {
                    here.when = conditions.without(here.when, other.when);
                }
            }
        }
        found.retain(|found| found.when != When::NEVER);
        found
    }

    /// The prerequisites of a target, and whether they are only made before.
    pub fn prerequisites(&self, found: &Match) -> Vec<(Word, bool)> {
        let rule = &self.all[found.rule];
        let has_stem = rule.pattern.is_some() || rule.targets[0].text.contains('%');
        // `$(OBJS): | $(dir $(OBJS))`: a folder compiles nothing, and each file would need all of them.
        let is_folder = |word: &Word| word.text.ends_with('/');
        let words = rule.prerequisites.iter();
        let words = words.filter(|(word, is_order_only)| !(*is_order_only && is_folder(word)));
        let words = words.map(|(word, is_order_only)| {
            let text = if has_stem && word.text.contains('%') {
                let name = with_stem(&word.text, &found.stem);
                format!("{}{name}", found.folder).into()
            } else {
                word.text.clone()
            };
            (Word::new(word.when, text), *is_order_only)
        });
        words.collect()
    }

    /// `vpath %.c` or `vpath` alone: nothing is looked for any more.
    pub fn forget_folders(&mut self, conditions: &mut Conditions, now: When, only: Option<&str>) {
        for (pattern, folder) in &mut self.folders {
            if only.is_none_or(|only| *only == **pattern) {
                folder.when = conditions.without(folder.when, now);
            }
        }
        self.folders
            .retain(|(_, folder)| folder.when != When::NEVER);
    }
}

/// `.c` and `.o` for `.c.o`. `.c` alone makes a program.
fn suffixes(target: &str) -> Option<(&str, &str)> {
    let name = target.strip_prefix('.')?;
    let is_suffix = |text: &str| {
        let mut letters = text.chars();
        !text.is_empty() && letters.all(|one| one.is_ascii_alphanumeric() || one == '+')
    };
    match name.split_once('.') {
        Some((from, to)) if is_suffix(from) && is_suffix(to) => {
            Some(target.split_at(from.len() + 1))
        }
        None if matches!(name, "c" | "cc" | "cpp" | "cxx" | "S" | "s") => Some((target, "")),
        _ => None,
    }
}

fn is_special(name: &str) -> bool {
    let names = [
        ".DEFAULT",
        ".DELETE_ON_ERROR",
        ".EXPORT_ALL_VARIABLES",
        ".IGNORE",
        ".INTERMEDIATE",
        ".LOW_RESOLUTION_TIME",
        ".NOTINTERMEDIATE",
        ".NOTPARALLEL",
        ".ONESHELL",
        ".POSIX",
        ".PRECIOUS",
        ".SECONDARY",
        ".SECONDEXPANSION",
        ".SILENT",
        ".WAIT",
    ];
    names.contains(&name)
}
