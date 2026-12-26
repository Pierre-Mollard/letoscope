//! Follows the rules of a Makefile, from a file that no list explains to the objects that it needs.

use std::rc::Rc;

use super::GOAL;
use crate::conditions::{Conditions, When};
use crate::hash::HashMap;
use crate::make::evaluator::{Evaluator, Scope};
use crate::make::rules::Match;
use crate::make::shell;
use crate::make::variables::Variable;
use crate::text::{Text, Word, has_unknown};

/// The sources that a rule can make.
const SOURCES: [&str; 2] = [".c", ".S"];

/// The rules that lead from one file to another, in a row.
const MAX_RULES: usize = 40;

/// A file that the rules make, and what they need for it, whatever needs this file.
#[derive(Debug, Default)]
struct Made {
    /// The other files, with their number.
    needs: Vec<(When, usize)>,
    /// The paths of the objects, without their `.o`, and those of the sources, from the top folder.
    objects: Vec<Word>,
    /// The folders where Kbuild is started again, with [`GOAL`] and a target.
    folders: Vec<Word>,
    /// Whether it leads to an object or a folder.
    is_useful: bool,
}

/// What the rules of a Makefile lead to, from the files that no list explains. Each file is only followed
/// once, even when 40 images need it.
#[derive(Debug, Default)]
pub(super) struct Followed {
    numbers: HashMap<Rc<str>, usize>,
    files: Vec<Made>,
    /// The numbers of the files: those that a file needs come before it.
    order: Vec<usize>,
    /// Where it starts.
    wanted: Vec<(When, usize)>,
}

impl Followed {
    /// The objects and the folders, with the conditions of everything that leads to them.
    pub(super) fn finish(self, conditions: &mut Conditions) -> (Vec<Word>, Vec<Word>) {
        let mut whens = vec![When::NEVER; self.files.len()];
        for (when, number) in self.wanted {
            whens[number] = conditions.or(whens[number], when);
        }
        let (mut objects, mut folders) = (Vec::new(), Vec::new());
        for &number in self.order.iter().rev() {
            let around = whens[number];
            if around == When::NEVER {
                continue;
            }
            let made = &self.files[number];
            for &(when, other) in &made.needs {
                if self.files[other].is_useful {
                    let when = conditions.and(around, when);
                    whens[other] = conditions.or(whens[other], when);
                }
            }
            for (from, to) in [(&made.objects, &mut objects), (&made.folders, &mut folders)] {
                for word in from {
                    let when = conditions.and(around, word.when);
                    if when != When::NEVER {
                        to.push(Word::new(when, word.text.clone()));
                    }
                }
            }
        }
        (objects, folders)
    }
}

impl Evaluator<'_, '_> {
    /// Whether an object has its own source, from its path without the `.o`.
    pub(super) fn has_source(&self, object: &str) -> bool {
        let mut ends = [".c", ".S", ".rs", ".c_shipped", ".S_shipped"].into_iter();
        ends.any(|end| {
            let path = self.path(&format!("{object}{end}"));
            path.is_some_and(|path| self.files.has(&path))
        })
    }

    /// Whether the build makes the source of an object: a rule says how, or Kbuild knows it.
    pub(super) fn is_generated(&mut self, object: &str) -> bool {
        // `x509.asn1.c` from `x509.asn1`, `foo.lex.c` from `foo.l`, `board.dtb.S` from `board.dts`.
        const KNOWN: [(&str, &str); 4] = [
            (".asn1", ".asn1"),
            (".lex", ".l"),
            (".tab", ".y"),
            ("_generated", ".asl"),
        ];
        if object.ends_with(".dtb") || object.ends_with(".dtbo") {
            return true;
        }
        let is_known = KNOWN.iter().any(|(end, from)| {
            let name = object.strip_suffix(end);
            let path = name.and_then(|name| self.path(&format!("{name}{from}")));
            path.is_some_and(|path| self.files.has(&path))
        });
        is_known
            || SOURCES
                .iter()
                .any(|end| self.has_rule(&format!("{object}{end}")))
    }

    /// Whether all that a pattern needs is there, or can be made.
    fn is_possible(&mut self, rule: &Match) -> bool {
        let needs = self.rules.prerequisites(rule);
        needs.iter().all(|(word, _)| {
            let is_there = |path: String| self.files.has(&path);
            let object = word.text.strip_suffix(".o");
            &*word.text == "FORCE"
                || has_unknown(&word.text)
                || self.path(&word.text).is_some_and(is_there)
                                || object.is_some_and(|name| self.has_source(name))
                // A program of the build: `relacheck`, from `relacheck.c`.
                || self.has_source(&word.text)
                || self.has_rule(&word.text)
        })
    }

    fn has_rule(&mut self, target: &str) -> bool {
        let mut others = self.rules.implicit(self.conditions, target).into_iter();
        self.rules.is_target(target) || others.any(|one| !self.rules.all[one.rule].is_usual)
    }

    /// Follows the rules that make a file, until the objects that have a source. `target` starts from the
    /// top folder. Says whether it leads to something.
    pub(super) fn follow(&mut self, target: &str, when: When, found: &mut Followed) -> bool {
        let Some(number) = self.follow_rules(target, 0, found) else {
            return false;
        };
        found.wanted.push((when, number));
        found.files[number].is_useful
    }

    fn follow_rules(&mut self, target: &str, depth: usize, found: &mut Followed) -> Option<usize> {
        if let Some(&number) = found.numbers.get(target) {
            return Some(number);
        }
        if depth > MAX_RULES || has_unknown(target) {
            return None;
        }
        let target: Rc<str> = target.into();
        let number = found.files.len();
        found.files.push(Made::default());
        found.numbers.insert(target.clone(), number);
        let mut made = Made::default();
        let object = target.strip_suffix(".o");
        let ends = SOURCES.into_iter().chain([".o"]);
        let mut names = ends.filter_map(|end| target.strip_suffix(end));
        let name = names.next();
        drop(names);
        let is_compiled = name.is_some();
        let has_source = name.is_some_and(|name| self.has_source(name));
        let mut rules = self.rules.explicit(self.conditions, &target);
        let has_recipe = rules
            .iter()
            .any(|one| !self.rules.all[one.rule].recipe.is_empty());
        if !has_recipe && !has_source {
            // The closest pattern that says something. Kbuild doesn't use the rules that Make knows.
            let others = self.rules.implicit(self.conditions, &target).into_iter();
            let others = others.filter(|one| {
                let rule = &self.rules.all[one.rule];
                !rule.is_usual && !rule.prerequisites.is_empty()
            });
            // `lib-fdt.pi.o` is like `lib-%.o: ../lib/%.c`, but there is no `fdt.pi.c`.
            let others: Vec<_> = others.collect();
            let possible = others.iter().position(|one| self.is_possible(one));
            rules.extend(others.into_iter().nth(possible.unwrap_or(0)));
        }
        // The object of a source that is copied from another folder: `$(obj)/%.c: $(src)/%.c`.
        let is_left = rules
            .iter()
            .all(|one| self.rules.all[one.rule].prerequisites.is_empty());
        for end in SOURCES {
            if let Some(object) = object
                && is_left
                && !has_source
                && let source = format!("{object}{end}")
                && self.has_rule(&source)
                && let Some(other) = self.follow_rules(&source, depth + 1, found)
            {
                made.needs.push((When::ALWAYS, other));
            }
        }
        for rule in rules {
            for (word, _) in self.rules.prerequisites(&rule) {
                let when = self.conditions.and(word.when, rule.when);
                if when == When::NEVER || &*word.text == "FORCE" {
                    continue;
                }
                let Some(path) = self.path(&word.text) else {
                    continue;
                };
                // From the top folder, as the names in the lists.
                let path = path.strip_prefix(&*self.folder).unwrap_or(&path);
                let path = path.trim_start_matches('/');
                if let Some((name, end)) = path.rsplit_once('.')
                    && matches!(end, "o" | "c" | "S" | "rs")
                    && self.has_source(name)
                {
                    let is_object = end == "o";
                    // `a.o: b.c` compiles `b.c`, unless it has its own source, which then includes the other.
                    if is_object || is_compiled && !has_source {
                        made.objects.push(Word::new(when, name));
                    }
                    if !is_object {
                        continue;
                    }
                }
                if let Some(other) = self.follow_rules(path, depth + 1, found) {
                    made.needs.push((when, other));
                }
            }
            self.follow_commands(rule.rule, &target, rule.when, &mut made);
        }
        let mut others = made.needs.iter().map(|(_, other)| &found.files[*other]);
        made.is_useful = !made.objects.is_empty()
            || !made.folders.is_empty()
            || others.any(|other| other.is_useful);
        found.files[number] = made;
        found.order.push(number);
        Some(number)
    }

    /// `$(MAKE) $(build)=folder target` in the commands of a rule.
    fn follow_commands(&mut self, rule: usize, target: &Rc<str>, when: When, found: &mut Made) {
        let recipe = self.rules.all[rule].recipe.clone();
        let own = Variable::done(Text::literal(target.clone()));
        let scope = Scope::from_iter([(Rc::from("@"), own)]);
        self.scopes.push(scope.into());
        for line in recipe {
            let when = self.conditions.and(line.when, when);
            if when == When::NEVER || !line.text.mentions("build") {
                continue;
            }
            self.work = 0;
            let text = self.expand(&line.text, when);
            let Some(commands) = shell::commands(self.conditions, &text) else {
                self.report("a command with too many different values");
                continue;
            };
            for command in commands.list {
                let when = self.conditions.and(command.when, when);
                follow_command(self.conditions, &command.words, when, found);
            }
        }
        self.scopes.pop();
    }
}

/// `make -f scripts/Makefile.build obj=folder target`
fn follow_command(conditions: &mut Conditions, words: &[Word], when: When, found: &mut Made) {
    // One for each architecture: `obj=$(boot)`.
    for (at, word) in words.iter().enumerate() {
        let Some(folder) = word.text.strip_prefix("obj=") else {
            continue;
        };
        let when = conditions.and(word.when, when);
        if when != When::NEVER {
            follow_folder(
                conditions,
                folder.trim_matches('/'),
                &words[at + 1..],
                when,
                found,
            );
        }
    }
}

/// Kbuild started in a folder, with the words that follow.
fn follow_folder(
    conditions: &mut Conditions,
    folder: &str,
    goals: &[Word],
    when: When,
    found: &mut Made,
) {
    let folder = if folder == "." { "" } else { folder };
    let mut has_goal = When::NEVER;
    for goal in goals {
        // The library of a folder is all of it.
        let end = goal.text.strip_prefix(folder).unwrap_or(&goal.text);
        let is_all = matches!(end, "/" | "/built-in.a" | "/lib.a");
        let is_number = goal.text.starts_with(|one: char| one.is_ascii_digit());
        if is_all || is_number || goal.text.starts_with('-') || goal.text.contains('=') {
            continue;
        }
        let when = conditions.and(goal.when, when);
        has_goal = conditions.or(has_goal, when);
        if when != When::NEVER {
            let text = format!("{folder}{GOAL}{}", goal.text);
            found.folders.push(Word::new(when, text));
        }
    }
    let whole = conditions.without(when, has_goal);
    if whole != When::NEVER {
        found.folders.push(Word::new(whole, folder));
    }
}
