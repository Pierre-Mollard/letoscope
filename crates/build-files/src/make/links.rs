//! The links that the build creates, to a folder or to a file: `ln -s src/$(CHIP) chip`. They are not in the project, so a path
//! that isn't found is looked for through them.
//!
//! Both ends can depend on options. Each folder of the project that the link can lead to is given, with its condition.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use super::evaluator::Evaluator;
use super::shell::Command;
use crate::conditions::{Conditions, When};
use crate::files::{Files, joined};
use crate::hash::HashMap;
use crate::text::{Word, are_same, can_be_same, has_unknown, is_unknown, only_unknown};

/// How many folders `arch/$(ARCH)/include` can be.
const MOST_FOLDERS: usize = 64;

/// Links that lead to other ones.
const MAX_DEPTH: usize = 4;

/// Paths from the folder of the project. They can have unknowns, and the source can also be a pattern: `boards/*/Make.defs`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Link {
    /// When it can be followed.
    pub when: When,
    pub place: Rc<str>,
    pub source: Rc<str>,
}

#[derive(Default)]
pub(crate) struct Links {
    list: Vec<Link>,
    /// Where each path leads: the same ones are asked by many Makefiles.
    known: RefCell<HashMap<Box<str>, Rc<[Word]>>>,
    /// The folders that a path with options can be.
    folders: RefCell<HashMap<Box<str>, Rc<[Word]>>>,
}

impl Links {
    pub fn new(conditions: &mut Conditions, files: &Files, list: Vec<Link>) -> Self {
        let mut all = Self {
            list,
            known: RefCell::default(),
            folders: RefCell::default(),
        };
        // `src/board` leads to `boards/a`: the link `src/board/own` is then also `boards/a/own`.
        let mut others = Vec::new();
        for link in &all.list {
            let Some((folder, name)) = link.place.rsplit_once('/') else {
                continue;
            };
            for word in all.follow(conditions, files, folder).iter() {
                others.push(Link {
                    when: conditions.and(link.when, word.when),
                    place: format!("{}/{name}", word.text).into(),
                    source: link.source.clone(),
                });
            }
        }
        others.retain(|link| link.when != When::NEVER && !all.list.contains(link));
        all.list.extend(others);
        all.known.take();
        all
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The files or the folders of the project that a path leads to, when it goes through a link.
    pub fn follow(&self, conditions: &mut Conditions, files: &Files, path: &str) -> Rc<[Word]> {
        if self.list.is_empty() {
            return Rc::default();
        }
        if let Some(known) = self.known.borrow().get(path) {
            return known.clone();
        }
        let mut found = BTreeMap::new();
        self.find(conditions, files, path, When::ALWAYS, 0, &mut found);
        let found = found.into_iter().map(|(path, when)| Word::new(when, path));
        let found: Rc<[Word]> = found.collect();
        self.known.borrow_mut().insert(path.into(), found.clone());
        found
    }

    /// The folders of the project that a path with options can be: `arch/$(ARCH)/include`. None when there are too many of them.
    fn folders(&self, conditions: &mut Conditions, files: &Files, path: &str) -> Rc<[Word]> {
        if let Some(known) = self.folders.borrow().get(path) {
            return known.clone();
        }
        let mut found = existing(conditions, files, path);
        found.retain(|word| files.has_folder(&word.text));
        if found.len() > MOST_FOLDERS {
            found.clear();
        }
        let found: Rc<[Word]> = found.into();
        self.folders.borrow_mut().insert(path.into(), found.clone());
        found
    }

    fn find(
        &self,
        conditions: &mut Conditions,
        files: &Files,
        path: &str,
        when: When,
        depth: usize,
        found: &mut BTreeMap<Rc<str>, When>,
    ) {
        for link in &self.list {
            let Some((source, here)) = through(conditions, link, path) else {
                continue;
            };
            let here = conditions.and(here, when);
            if here == When::NEVER {
                continue;
            }
            let there = existing(conditions, files, &source);
            if there.is_empty() && depth < MAX_DEPTH {
                self.find(conditions, files, &source, here, depth + 1, found);
            }
            for word in there {
                let when = conditions.and(here, word.when);
                if when != When::NEVER {
                    let known = found.entry(word.text).or_insert(When::NEVER);
                    *known = conditions.or(*known, when);
                }
            }
        }
    }
}

/// The path that another one is, when it starts with a link. `src/arm/chip/a.c` is `src/arm/$(CHIP)/a.c` with the link from
/// `src/$(ARCH)/chip` to `src/$(ARCH)/$(CHIP)`, when `ARCH = arm`.
fn through(conditions: &mut Conditions, link: &Link, path: &str) -> Option<(String, When)> {
    // Most paths are for no link, and this is asked for each file.
    let mut names = path.split('/');
    let mut place = link.place.split('/');
    let can_be = |wanted: &str, name: &str| {
        wanted == name || (has_unknown(wanted) || has_unknown(name)) && can_be_same(wanted, name)
    };
    if !place.all(|wanted| names.next().is_some_and(|name| can_be(wanted, name))) {
        return None;
    }
    let mut names = path.split('/');
    let mut when = link.when;
    let mut source = link.source.to_string();
    for wanted in link.place.split('/') {
        let name = names.next()?;
        when = {
            let is_same = are_same(conditions, wanted, name);
            conditions.and(when, is_same)
        };
        if when == When::NEVER {
            return None;
        }
        if only_unknown(wanted).is_some() {
            source = source.replace(wanted, name);
        }
    }
    for name in names {
        source.push('/');
        source += name;
    }
    Some((joined("", &source)?, when))
}

/// The files and the folders of the project that a path with unknowns can be, each with its condition.
pub(crate) fn existing(conditions: &mut Conditions, files: &Files, path: &str) -> Vec<Word> {
    let pattern: String = path
        .chars()
        .map(|one| if is_unknown(one) { '*' } else { one })
        .collect();
    let mut found = Vec::new();
    for other in files.matching(&pattern) {
        let mut when = When::ALWAYS;
        for (wanted, name) in path.split('/').zip(other.split('/')) {
            if has_unknown(wanted) {
                let is_same = are_same(conditions, wanted, name);
                when = conditions.and(when, is_same);
            }
        }
        if when != When::NEVER {
            found.push(Word::new(when, other));
        }
    }
    found
}

impl Evaluator<'_, '_> {
    /// Where a path leads when it isn't in the project, but goes through a link. The paths are then those that a command can use
    /// from any folder.
    pub fn follow_links(&mut self, folder: &str, path: &str) -> Vec<Word> {
        if self.links.is_empty() {
            return Vec::new();
        }
        let found = self.follow_from(folder, path);
        found
            .iter()
            .map(|word| Word::new(word.when, self.absolute(&word.text)))
            .collect()
    }

    /// The same, from the folder of the project.
    pub fn follow_from(&mut self, folder: &str, path: &str) -> Rc<[Word]> {
        let Some(path) = self.made_path(folder, path) else {
            return Rc::default();
        };
        if self.files.has(&path) || self.files.has_folder(&path) {
            return Rc::default();
        }
        let links = self.links.clone();
        let found = links.follow(self.conditions, self.files, &path);
        if found.is_empty() {
            self.missing.insert(path.into());
        }
        if self.linked == When::ALWAYS {
            return found;
        }
        let found = found.iter().map(|word| {
            let when = self.conditions.and(word.when, self.linked);
            Word::new(when, word.text.clone())
        });
        found.filter(|word| word.when != When::NEVER).collect()
    }

    /// The folders that a folder leads to.
    pub fn follow_folder(&mut self, folder: &str, path: &str) -> Vec<Word> {
        let mut found = self.follow_from(folder, path).to_vec();
        found.retain(|word| self.files.has_folder(&word.text));
        if !found.is_empty() {
            return found;
        }
        // `arch/$(ARCH)/include`: each folder of the project that it can be. Not `$(DIR)/include`, that can be anything.
        let path = self.made_path(folder, path);
        let is_right = |path: &String| {
            has_unknown(path) && !has_unknown(path.split('/').next().unwrap_or_default())
        };
        let Some(path) = path.filter(is_right) else {
            return Vec::new();
        };
        let links = self.links.clone();
        links.folders(self.conditions, self.files, &path).to_vec()
    }

    /// What the rules make with a command that can create a link: `ln`, a script, or a variable such as `LN_S`.
    pub fn linked_targets(&self) -> Vec<Rc<str>> {
        let is_command = |text: &str| text.contains("ln -") || text.contains(".sh");
        let is_name = |name: &str| name.contains("LN") || name.contains("LINK");
        let mut found = Vec::new();
        for rule in &self.rules.all {
            let mut lines = rule.recipe.iter();
            if rule.is_usual || !lines.any(|line| line.text.has(&is_command, &is_name)) {
                continue;
            }
            for target in &rule.targets {
                if let Some(place) = self.made_path(&self.folder, &target.text)
                    && !target.text.contains('%')
                {
                    found.push(place.into());
                }
            }
        }
        found
    }

    /// `ln -s source place`
    pub fn link_of(&mut self, command: &Command, when: When, folder: &str) -> Vec<Link> {
        let name = command.words.first().map(|word| word.text.clone());
        if name.is_none_or(|name| &*name != "ln" && !name.ends_with("/ln")) {
            return Vec::new();
        }
        let is_option = |word: &&Word| word.text.starts_with('-');
        let options = command.words.iter().filter(is_option);
        let is_symbolic = |word: &Word| {
            !word.text.starts_with("--") && word.text.contains('s') || &*word.text == "--symbolic"
        };
        if !options.clone().any(is_symbolic) {
            return Vec::new();
        }
        let is_name = |word: &&Word| !is_option(word) && !word.text.contains('>');
        let names = command.words.iter().skip(1).filter(is_name);
        let names: Vec<_> = names.cloned().collect();
        // Each word is only there in some configurations: the last one of each is the place.
        let mut found = Vec::new();
        let mut after = When::NEVER;
        for (at, place) in names.iter().enumerate().rev() {
            let here = self.conditions.without(place.when, after);
            let here = self.conditions.and(when, here);
            after = self.conditions.or(after, place.when);
            for source in &names[..at] {
                let when = self.conditions.and(here, source.when);
                if when != When::NEVER {
                    found.extend(self.link(&source.text, &place.text, folder));
                }
            }
        }
        found
    }

    fn link(&self, source: &str, place: &str, folder: &str) -> Option<Link> {
        let mut path = self.made_path(folder, place)?;
        // Inside a folder, it keeps its name.
        if place.ends_with('/') || self.files.has_folder(&path) {
            let name = source.trim_end_matches('/').rsplit('/').next()?;
            path = joined("", &format!("{path}/{name}"))?;
        }
        let around = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let source = self.made_path(around, source)?;
        // A place that can be anything, or outside of the project.
        let first = path.split('/').next()?;
        let last = path.rsplit('/').next()?;
        let is_known = !first.is_empty() && !has_unknown(first) && !has_unknown(last);
        let is_inside = !has_unknown(source.split('/').next()?);
        // When the link is made says nothing more: without it, the build doesn't work.
        // `$(TOPDIR)/$(CUSTOM_DIR)`, when the option is empty: the link would be inside of what it leads to.
        let is_around = source.is_empty()
            || path
                .strip_prefix(&*source)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        (is_known && is_inside && !is_around).then(|| Link {
            when: When::ALWAYS,
            place: path.into(),
            source: source.into(),
        })
    }
}

/// What most of these texts say, outside of their `ifeq`: one of them, where the other lines are empty.
pub(crate) fn common(texts: &[Rc<str>]) -> String {
    fn lines(text: &str) -> Vec<Option<&str>> {
        let mut depth = 0usize;
        let mut is_continued = false;
        let lines = text.lines().map(|line| {
            let word = line.split_whitespace().next().unwrap_or_default();
            let was_continued = std::mem::replace(&mut is_continued, line.ends_with('\\'));
            if !was_continued {
                match word {
                    "ifeq" | "ifneq" | "ifdef" | "ifndef" | "define" => depth += 1,
                    "endif" | "endef" => {
                        depth = depth.saturating_sub(1);
                        return None;
                    }
                    _ => {}
                }
            }
            let is_alone = depth == 0 && !was_continued && !is_continued;
            let is_said = !word.is_empty() && !word.starts_with('#') && !line.starts_with('\t');
            (is_alone && is_said).then(|| line.trim())
        });
        lines.collect()
    }
    let all: Vec<_> = texts.iter().map(|text| lines(text)).collect();
    let mut counts: HashMap<&str, usize> = HashMap::default();
    for lines in &all {
        let mut own: Vec<&str> = lines.iter().flatten().copied().collect();
        own.sort_unstable();
        own.dedup();
        for line in own {
            *counts.entry(line).or_default() += 1;
        }
    }
    let is_common = |line: &str| counts[line] * 4 >= texts.len() * 3;
    let count = |lines: &Vec<Option<&str>>| {
        lines
            .iter()
            .flatten()
            .filter(|line| is_common(line))
            .count()
    };
    // The first one, when several say as much.
    let best = all.iter().rev().max_by_key(|lines| count(lines));
    let best = best.into_iter().flatten().map(|line| match line {
        Some(line) if is_common(line) => *line,
        _ => "",
    });
    best.collect::<Vec<_>>().join("\n")
}
