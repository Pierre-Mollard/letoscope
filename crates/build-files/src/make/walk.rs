//! Goes from the targets to what they need, and finds the commands of each one. In one build, only
//! some of them run: here, all of them are read, each with its condition.

use std::rc::Rc;

use super::commands::Folders;
use super::evaluator::{Evaluator, Scope};
use super::inherited::{Inherited, Names};
use super::rules::{Match, Recipe};
use super::shell::{self, Commands};
use super::variables::Variable;
use crate::Place;
use crate::conditions::When;
use crate::hash::{HashMap, HashSet};
use crate::text::{Text, Word};

/// The rules with a pattern can need each other: `%.so: %.xo`, then `%.xo: %.c`.
const MAX_CHAIN: usize = 4;

/// Beyond this, the targets that need each other are not followed.
const MAX_DEPTH: usize = 400;

pub(crate) struct Walk<'e, 'p, 'c> {
    pub all: &'e mut Evaluator<'p, 'c>,
    /// What is already done for each target.
    done: HashMap<Rc<str>, Vec<Visit>>,
    only_files: HashMap<Rc<str>, bool>,
    /// How many times something needs each target.
    asked: HashMap<Rc<str>, usize>,
    /// The variables that some targets have, and that those they need also have.
    scopes: Vec<Rc<Scope>>,
    /// The number of each one, and what was read of those around to make it.
    scope_numbers: HashMap<(usize, Vec<Given>), (usize, Names)>,
    /// The commands of all the targets.
    pub found: Vec<Ran>,
    /// The targets that need the one that is read, with how many there are around each one. Make ignores a
    /// target that needs itself.
    open: HashMap<Rc<str>, usize>,
    /// The first target of `open` that was needed again, and then ignored, by its number.
    ignored: usize,
    /// Where `vpath` looks for the files, once it is known.
    folders: Option<Rc<[Searched]>>,
    /// Where the files that are asked are found.
    places: HashMap<Rc<str>, Rc<[Word]>>,
}

/// A line that gives a variable to a target, and when.
type Given = (usize, When);

/// A folder of `vpath`, with the pattern of the files that are looked for there.
type Searched = (Rc<str>, Word);

/// A target that is done, with all that it needs.
#[derive(Clone, Copy)]
struct Visit {
    when: When,
    /// The variables that come with it.
    scope: usize,
    /// Those that were read: with others that have the same values, all the commands are the same. `None`
    /// when a part of what it needs was ignored, because of the targets around.
    read: Option<Names>,
}

/// Beyond this, a target that is needed under many conditions is needed under all of them.
const MOST_REASONS: usize = 64;

/// The commands of a line.
pub(crate) struct Ran {
    pub target: Rc<str>,
    pub place: Place,
    pub when: When,
    pub commands: Commands,
    /// Where they run, when it isn't the folder of the Makefile.
    pub folders: Option<Folders>,
}

/// What a recipe can use: `$@`, `$<`...
struct Automatic<'a> {
    target: &'a Rc<str>,
    stem: &'a str,
    /// Those of the rule come first.
    prerequisites: &'a [(Word, bool)],
    /// Whether the rule has a pattern: the stem is then the one of the pattern.
    has_pattern: bool,
}

impl<'e, 'p, 'c> Walk<'e, 'p, 'c> {
    pub fn new(all: &'e mut Evaluator<'p, 'c>) -> Self {
        all.is_recipe = true;
        let variables = all.rules.variables.iter();
        all.inherited = Inherited::new(variables.map(|variable| variable.name.clone()));
        Self {
            all,
            done: HashMap::default(),
            only_files: HashMap::default(),
            asked: HashMap::default(),
            scopes: vec![Rc::default()],
            scope_numbers: HashMap::default(),
            found: Vec::new(),
            open: HashMap::default(),
            ignored: usize::MAX,
            folders: None,
            places: HashMap::default(),
        }
    }

    /// Finds the commands that make a target, and all that it needs.
    pub fn target(&mut self, target: &Rc<str>, when: When, scope: usize) {
        if self.is_only_file(target) {
            return;
        }
        let when = self.not_done(target, when, scope);
        if when == When::NEVER {
            return;
        }
        let depth = self.open.len();
        if let Some(&other) = self.open.get(target) {
            self.ignored = self.ignored.min(other);
            return;
        }
        if depth > MAX_DEPTH {
            self.ignored = 0;
            return;
        }
        self.open.insert(target.clone(), depth);
        let read_around = self.all.inherited.replace_read(0);
        let ignored_around = std::mem::replace(&mut self.ignored, usize::MAX);
        self.read(target, when, scope);
        self.open.remove(target);
        // A target that needs itself is always ignored, whatever is around.
        let is_whole = self.ignored >= depth;
        let read = self.all.inherited.replace_read(read_around);
        self.all.inherited.add_read(read);
        self.ignored = match is_whole {
            true => ignored_around,
            false => ignored_around.min(self.ignored),
        };
        let read = is_whole.then_some(read);
        let visits = self.done.entry(target.clone()).or_default();
        match visits.iter_mut().find(|visit| visit.scope == scope) {
            Some(known) => {
                known.when = self.all.conditions.or(known.when, when);
                known.read = known.read.zip(read).map(|(one, other)| one | other);
            }
            None => visits.push(Visit { when, scope, read }),
        }
    }

    /// The configurations where a target is not done yet with some variables, or with others that change
    /// nothing for it.
    fn not_done(&mut self, target: &str, when: When, scope: usize) -> When {
        let mut left = when;
        for visit in self.done.get(target).into_iter().flatten() {
            let inherited = &self.all.inherited;
            let is_same = visit.scope == scope
                || (visit.read).is_some_and(|read| inherited.are_same(visit.scope, scope, read));
            if !is_same {
                continue;
            }
            let after = self.all.conditions.without(left, visit.when);
            if after == left {
                continue;
            }
            left = after;
            match visit.read {
                Some(read) => self.all.inherited.add_read(read),
                None => self.ignored = 0,
            }
        }
        left
    }

    /// Reads the rules of a target, and all that it needs.
    fn read(&mut self, target: &Rc<str>, when: When, scope: usize) {
        let scope = self.scope(target, scope);
        let explicit = self.all.rules.explicit(self.all.conditions, target);
        // With the rule that says it.
        let mut needed: Vec<(usize, Word, bool)> = Vec::new();
        for found in &explicit {
            for (mut word, is_order_only) in self.all.rules.prerequisites(found) {
                word.when = self.all.conditions.and(word.when, found.when);
                if word.when != When::NEVER {
                    needed.push((found.rule, word, is_order_only));
                }
            }
        }
        let mut left = when;
        let is_double = |walk: &Self, found: &Match| walk.all.rules.all[found.rule].is_double;
        // With `::`, all the recipes are the good ones, in order.
        let mut made = When::NEVER;
        for found in &explicit {
            if !is_double(self, found) {
                continue;
            }
            let has_recipe = self.has_recipe(found);
            let here = self.all.conditions.and(when, has_recipe);
            if here != When::NEVER {
                made = self.all.conditions.or(made, has_recipe);
                let prerequisites = self.all.rules.prerequisites(found);
                self.run(found, here, target, &prerequisites, scope);
            }
        }
        left = self.all.conditions.without(left, made);
        // Without, only the last one is.
        for found in explicit.iter().rev() {
            let has_recipe = self.has_recipe(found);
            let here = self.all.conditions.and(left, has_recipe);
            if here == When::NEVER || is_double(self, found) {
                continue;
            }
            left = self.all.conditions.without(left, has_recipe);
            let mut prerequisites = self.all.rules.prerequisites(found);
            let others = needed.iter().filter(|(rule, _, _)| *rule != found.rule);
            prerequisites.extend(others.map(|(_, word, is_before)| (word.clone(), *is_before)));
            self.run(found, here, target, &prerequisites, scope);
        }
        let phony = self.all.rules.phony(target);
        left = self.all.conditions.without(left, phony);
        for (found, prerequisites) in self.implicit(target, left, &mut Vec::new()) {
            for (word, _) in &prerequisites {
                self.need(word, found.when, scope);
            }
            let mut prerequisites = prerequisites;
            let others = needed.iter();
            prerequisites.extend(others.map(|(_, word, is_before)| (word.clone(), *is_before)));
            self.run(&found, found.when, target, &prerequisites, scope);
        }
        for (_, word, _) in &needed {
            self.need(word, when, scope);
        }
    }

    /// Whether a target is a file of the project that no rule makes.
    fn is_only_file(&mut self, target: &Rc<str>) -> bool {
        if let Some(&known) = self.only_files.get(target) {
            return known;
        }
        let path = self.all.path(target);
        let is_file = path.is_some_and(|path| self.all.files.has(&path));
        let is_only_file = is_file && !self.all.rules.is_target(target);
        self.only_files.insert(target.clone(), is_only_file);
        is_only_file
    }

    fn need(&mut self, word: &Word, when: When, scope: usize) {
        if self.is_only_file(&word.text) {
            return;
        }
        let asked = self.asked.entry(word.text.clone()).or_default();
        *asked += 1;
        // A header that thousands of files need, each with its option: what is left out is when none of them is there.
        let when = match *asked > MOST_REASONS {
            true => word.when,
            false => self.all.conditions.and(word.when, when),
        };
        if when != When::NEVER {
            self.target(&word.text, when, scope);
        }
    }

    fn has_recipe(&mut self, found: &Match) -> When {
        let mut has_recipe = When::NEVER;
        for line in &self.all.rules.all[found.rule].recipe {
            has_recipe = self.all.conditions.or(has_recipe, line.when);
        }
        self.all.conditions.and(has_recipe, found.when)
    }

    /// The rules with a pattern that make a target, with what each one needs. `used` are those that
    /// are already looked at.
    fn implicit(
        &mut self,
        target: &str,
        when: When,
        used: &mut Vec<usize>,
    ) -> Vec<(Match, Vec<(Word, bool)>)> {
        let mut found = Vec::new();
        let mut left = when;
        if left == When::NEVER {
            return found;
        }
        let candidates = self.all.rules.implicit(self.all.conditions, target);
        // First those whose files are there, then those that another rule can make.
        for can_chain in [false, true] {
            if can_chain && used.len() >= MAX_CHAIN {
                break;
            }
            for candidate in &candidates {
                if left == When::NEVER || used.contains(&candidate.rule) {
                    continue;
                }
                let rule = &self.all.rules.all[candidate.rule];
                let is_usual = rule.is_usual;
                if can_chain && is_usual {
                    continue;
                }
                let has_recipe = self.has_recipe(candidate);
                let mut here = self.all.conditions.and(left, has_recipe);
                if is_usual {
                    let without = self.all.rules.without_usual.0;
                    here = self.all.conditions.without(here, without);
                }
                let prerequisites = self.all.rules.prerequisites(candidate);
                for (word, is_order_only) in &prerequisites {
                    if here == When::NEVER || *is_order_only {
                        continue;
                    }
                    let mut there = self.exists(&word.text);
                    if can_chain && there != When::ALWAYS {
                        used.push(candidate.rule);
                        for (chained, _) in self.implicit(&word.text, here, used) {
                            there = self.all.conditions.or(there, chained.when);
                        }
                        used.pop();
                    }
                    // Without the word, nothing is needed.
                    let missing = self.all.conditions.without(word.when, there);
                    here = self.all.conditions.without(here, missing);
                }
                if here != When::NEVER {
                    left = self.all.conditions.without(left, here);
                    let mut candidate = candidate.clone();
                    candidate.when = here;
                    found.push((candidate, prerequisites));
                }
            }
        }
        found
    }

    /// When a file is there, or can be made.
    fn exists(&mut self, name: &str) -> When {
        if self
            .all
            .path(name)
            .is_some_and(|path| self.all.files.has(&path))
        {
            return When::ALWAYS;
        }
        let mut when = self.all.rules.target_when(self.all.conditions, name);
        for place in self.found_elsewhere(name).iter() {
            when = self.all.conditions.or(when, place.when);
        }
        when
    }

    /// Where a link that the build creates leads: `chip/a.c`.
    fn linked(&mut self, name: &str) -> Vec<Word> {
        let folder = self.all.folder.clone();
        self.all.follow_links(&folder, name)
    }

    /// Where a file that isn't at its place is found. The rules ask it many times for the same ones.
    fn found_elsewhere(&mut self, name: &str) -> Rc<[Word]> {
        if let Some(known) = self.places.get(name) {
            return known.clone();
        }
        let mut found = self.linked(name);
        found.extend(self.elsewhere(name));
        let found: Rc<[Word]> = found.into();
        self.places.insert(name.into(), found.clone());
        found
    }

    /// Where `vpath` finds a file.
    fn elsewhere(&mut self, name: &str) -> Vec<Word> {
        let mut found = Vec::new();
        let folders = match &self.folders {
            Some(known) => known.clone(),
            None => {
                let folders: Rc<[_]> = self.searched_folders().into();
                self.folders.insert(folders).clone()
            }
        };
        for (pattern, folder) in folders.iter() {
            if super::functions::stem(pattern, name).is_none() {
                continue;
            }
            let path = format!("{}/{name}", folder.text.trim_end_matches('/'));
            if self
                .all
                .path(&path)
                .is_some_and(|path| self.all.files.has(&path))
            {
                found.push(Word::new(folder.when, path));
            }
        }
        found
    }

    /// The folders of `vpath` and of `VPATH`, with the pattern of their files.
    fn searched_folders(&mut self) -> Vec<Searched> {
        let mut folders = self.all.rules.folders.clone();
        let searched = self.all.value("VPATH", When::ALWAYS);
        for word in self.all.words(&searched) {
            for folder in word.text.split(':').filter(|name| !name.is_empty()) {
                folders.push(("%".into(), Word::new(word.when, folder)));
            }
        }
        // `VPATH = chip`, when `chip` is a link that the build creates.
        let mut found = Vec::with_capacity(folders.len());
        for (pattern, word) in folders {
            let own = self.all.folder.clone();
            let linked = self.all.follow_folder(&own, &word.text);
            if linked.is_empty() {
                found.push((pattern, word));
                continue;
            }
            for other in linked {
                let when = self.all.conditions.and(word.when, other.when);
                if when != When::NEVER {
                    let folder = self.all.absolute(&other.text);
                    found.push((pattern.clone(), Word::new(when, folder)));
                }
            }
        }
        found
    }

    /// The path of a prerequisite, as the recipe sees it.
    fn located(&mut self, word: &Word) -> Vec<Word> {
        let is_here = self.all.path(&word.text);
        let is_here = is_here.is_some_and(|path| self.all.files.has(&path));
        if is_here || self.all.rules.is_target(&word.text) {
            return vec![word.clone()];
        }
        let mut found = Vec::new();
        let mut left = word.when;
        for place in self.found_elsewhere(&word.text).iter() {
            let when = self.all.conditions.and(left, place.when);
            if when != When::NEVER {
                left = self.all.conditions.without(left, when);
                found.push(Word::new(when, place.text.clone()));
            }
        }
        if left != When::NEVER {
            found.push(Word::new(left, word.text.clone()));
        }
        found
    }

    /// The variables of a target, with those of the target that needs it.
    fn scope(&mut self, target: &str, around: usize) -> usize {
        let own = self.all.rules.variables_of(target);
        if own.is_empty() {
            return around;
        }
        let key = own.iter().map(|&number| {
            let variable = &self.all.rules.variables[number];
            (variable.line, variable.target.when)
        });
        let key = (around, key.collect());
        if let Some(&(known, read)) = self.scope_numbers.get(&key) {
            self.all.inherited.add_read(read);
            return known;
        }
        let read_around = self.all.inherited.replace_read(0);
        self.all.scopes.push(self.scopes[around].clone());
        for &number in &own {
            let variable = &self.all.rules.variables[number];
            let (name, value) = (variable.name.clone(), variable.value.clone());
            let (how, when) = (variable.how, variable.target.when);
            let when = self.all.not_given(&name, when, variable.is_override);
            if when != When::NEVER {
                self.all.assign(&name, how, &value, when, true);
            }
        }
        let scope = self.all.scopes.pop().unwrap_or_default();
        let variables = &self.all.rules.variables;
        let changed = own.iter().map(|&number| &variables[number].name);
        self.all.inherited.add(around, &scope, changed);
        self.scopes.push(scope);
        let number = self.scopes.len() - 1;
        let read = self.all.inherited.replace_read(read_around);
        self.all.inherited.add_read(read);
        self.scope_numbers.insert(key, (number, read));
        number
    }

    /// Reads the recipe of a rule for a target.
    fn run(
        &mut self,
        found: &Match,
        when: When,
        target: &Rc<str>,
        prerequisites: &[(Word, bool)],
        scope: usize,
    ) {
        let rule = &self.all.rules.all[found.rule];
        let has_pattern = rule.pattern.is_some() || rule.targets[0].text.contains('%');
        let recipe = rule.recipe.clone();
        let stem = format!("{}{}", found.folder, found.stem);
        let automatic = Automatic {
            target,
            stem: &stem,
            prerequisites,
            has_pattern,
        };
        let automatic = self.automatic(&automatic);
        self.all.scopes.push(self.scopes[scope].clone());
        self.all.scopes.push(automatic.into());
        self.all.recipe = Some(scope);
        for line in &recipe {
            self.line(line, target, when);
        }
        self.all.recipe = None;
        self.all.scopes.pop();
        self.all.scopes.pop();
    }

    fn line(&mut self, line: &Recipe, target: &Rc<str>, when: When) {
        let when = self.all.conditions.and(line.when, when);
        if when == When::NEVER || self.all.conditions.are_many() {
            return;
        }
        let around = std::mem::replace(&mut self.all.place, line.place.clone());
        self.all.work = 0;
        self.all.conditions.start_line();
        let text = self.all.expand(&line.text, when);
        if only_deletes(&text) {
            self.all.place = around;
            return;
        }
        match shell::commands(self.all.conditions, &text) {
            Some(commands) => self.found.push(Ran {
                target: target.clone(),
                place: if line.place.file.is_empty() {
                    // Make knows this rule by itself.
                    Place {
                        file: self.all.file.clone(),
                        line: 0,
                    }
                } else {
                    line.place.clone()
                },
                when,
                commands,
                folders: None,
            }),
            None => self.all.report("a command with too many different values"),
        }
        self.all.place = around;
    }

    fn automatic(&mut self, given: &Automatic) -> Scope {
        let mut usual = Vec::new();
        let mut before = Vec::new();
        for (word, is_order_only) in given.prerequisites {
            let words = self.located(word);
            if *is_order_only {
                before.extend(words);
            } else {
                usual.extend(words);
            }
        }
        // `$<`
        let mut first = Text::default();
        let mut left = When::ALWAYS;
        for word in &usual {
            let when = self.all.conditions.and(left, word.when);
            first.push(when, word.text.clone());
            left = self.all.conditions.without(left, word.when);
            if left == When::NEVER {
                break;
            }
        }
        // `$^` has each one only once.
        let distinct = |words: &[Word]| {
            let mut known = HashSet::default();
            let is_new = |word: &&Word| known.insert((word.text.clone(), word.when));
            Text::list(words.iter().filter(is_new).cloned())
        };
        let (before, distinct) = (distinct(&before), distinct(&usual));
        let mut stem = Text::literal(given.stem);
        if !given.has_pattern
            && let Some(known) = without_suffix(given.target)
        {
            // In a usual rule, `$*` is the target without its suffix, when Make knows this one.
            let without = self.all.rules.without_usual.0;
            let when = self.all.conditions.not(without);
            stem = Text::literal(known).when(self.all.conditions, when);
        }
        let target = Text::literal(given.target.clone());
        let values = [
            ("@", target.clone()),
            ("%", Text::default()),
            ("<", first),
            ("^", distinct.clone()),
            ("?", distinct),
            ("+", Text::list(usual)),
            ("|", before),
            ("*", stem),
        ];
        let values = values.into_iter();
        values
            .map(|(name, text)| (name.into(), Variable::done(text)))
            .collect()
    }
}

/// Whether a line deletes many files, one by one: `if exist a.o (del a.o) & if exist b.o (del b.o)`. There can be thousands of
/// them in `make clean`, each one with its condition.
fn only_deletes(text: &Text) -> bool {
    const MANY: usize = 64;
    let is_deletion = |text: &str| text.contains("del /") || text.contains("rm -");
    let pieces = text.pieces.iter();
    pieces
        .filter(|piece| is_deletion(&piece.text))
        .nth(MANY)
        .is_some()
}

/// `src/a` for `src/a.o`, when the suffix is one of those that Make knows by itself.
fn without_suffix(target: &str) -> Option<&str> {
    let known = [
        ".out", ".a", ".ln", ".o", ".c", ".cc", ".C", ".cpp", ".p", ".f", ".F", ".m", ".r", ".y",
        ".l", ".ym", ".yl", ".s", ".S", ".mod", ".sym", ".def", ".h", ".info", ".dvi", ".tex",
        ".texinfo", ".texi", ".txinfo", ".w", ".ch", ".web", ".sh", ".elc", ".el",
    ];
    let mut known = known.iter();
    known
        .find_map(|suffix| target.strip_suffix(suffix))
        .filter(|name| !name.is_empty())
}
