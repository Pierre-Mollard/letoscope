//! What can be asked to Make: the targets that the Makefiles write in full, with what each one needs.

use std::rc::Rc;

use super::evaluator::Evaluator;
use super::template::{Part, Template};
use crate::Place;
use crate::conditions::When;
use crate::hash::HashSet;
use crate::text::{Word, has_unknown};

/// A target of a Makefile.
#[derive(Debug)]
pub(crate) struct Target {
    pub name: Name,
    pub place: Place,
    pub when: When,
    pub needs: Vec<(When, Name)>,
}

/// `clean`, or a file.
#[derive(Clone, Debug)]
pub(crate) struct Name {
    /// As it is in the Makefile.
    pub text: Rc<str>,
    /// From the folder of the project, when it is inside.
    pub path: Rc<str>,
    /// When it is only a name: `.PHONY`, or a rule that writes no file, as far as we know.
    pub is_name: bool,
}

/// The targets of a Makefile that was just read.
pub(crate) fn read(all: &mut Evaluator) -> Vec<Target> {
    let mut known = HashSet::default();
    let words: Vec<Word> = all.rules.targets().cloned().collect();
    let words = words.into_iter();
    let words: Vec<_> = words
        .filter(|word| known.insert(word.text.clone()))
        .collect();
    let mut found = Vec::new();
    for word in words {
        // `$(V).SILENT:`
        if word.text.ends_with(".SILENT") {
            continue;
        }
        let name = name(all, &word.text);
        if !name.is_name && is_object(&name.path) {
            continue;
        }
        let mut when = When::NEVER;
        let mut needs: Vec<(When, Name)> = Vec::new();
        let mut place: Option<Place> = None;
        for rule in all.rules.explicit(all.conditions, &word.text) {
            when = all.conditions.or(when, rule.when);
            for (needed, _) in all.rules.prerequisites(&rule) {
                let here = all.conditions.and(rule.when, needed.when);
                match needs
                    .iter_mut()
                    .find(|(_, other)| other.text == needed.text)
                {
                    Some((known, _)) => *known = all.conditions.or(*known, here),
                    None => needs.push((here, self::name(all, &needed.text))),
                }
            }
            let read = &all.rules.all[rule.rule];
            // The one with the commands is the most useful.
            if place.is_none() || !read.recipe.is_empty() {
                place = Some(read.place.clone());
            }
        }
        needs.retain(|(when, _)| *when != When::NEVER);
        for (needed, _) in &mut needs {
            *needed = all.conditions.inside(*needed, when);
        }
        found.push(Target {
            name,
            place: place.unwrap_or_default(),
            when,
            needs,
        });
    }
    found.retain(|target| target.when != When::NEVER);
    found
}

fn name(all: &mut Evaluator, text: &Rc<str>) -> Name {
    let folder = all.folder.to_string();
    let path = all.made_path(&folder, text);
    Name {
        text: text.clone(),
        is_name: is_name(all, text, path.as_deref()),
        path: path.map_or_else(|| text.clone(), Into::into),
    }
}

fn is_name(all: &mut Evaluator, text: &Rc<str>, path: Option<&str>) -> bool {
    if all.rules.phony(text) != When::NEVER {
        return true;
    }
    // Most Makefiles forget to say it.
    let rules = all.rules.explicit(all.conditions, text);
    let mut recipes = rules
        .iter()
        .flat_map(|rule| &all.rules.all[rule.rule].recipe);
    !rules.is_empty()
        && !text.contains(['.', '/'])
        && !has_unknown(text)
        && path.is_none_or(|path| !all.files.has(path))
        && !recipes.any(|line| !only_says(&line.text) && writes(&line.text, text))
}

/// `@echo "TEST $@"`
fn only_says(line: &Template) -> bool {
    let is_literal = |part: &Part, is_right: &dyn Fn(&str) -> bool| matches!(part, Part::Literal(text) if is_right(text));
    let says = |text: &str| {
        text.trim_start_matches(['@', '-', '+', ' '])
            .starts_with("echo")
    };
    let first = line.parts.first();
    first.is_some_and(|part| is_literal(part, &says))
        && !line
            .parts
            .iter()
            .any(|part| is_literal(part, &|text| text.contains(['>', ';', '&'])))
}

/// Whether a command uses its target: `$@`, or its own name. `$(@:fate-%=%)` is another file.
fn writes(line: &Template, target: &str) -> bool {
    line.parts.iter().any(|part| match part {
        Part::Literal(text) => {
            let mut words = text.split(|one: char| one.is_whitespace() || "\"';>".contains(one));
            words.any(|word| word == target)
        }
        Part::Variable(name) => is_target(name) || writes(name, target),
        Part::Replaced { from, to, .. } => writes(from, target) || writes(to, target),
        Part::Call { arguments, .. } => arguments.iter().any(|one| writes(one, target)),
    })
}

fn is_target(name: &Template) -> bool {
    matches!(&name.parts[..], [Part::Literal(name)] if name.starts_with('@'))
}

/// There are too many of them, and each one is only a step. The `.d` files are made with them.
pub(crate) fn is_object(path: &str) -> bool {
    [".o", ".lo", ".obj", ".d"]
        .iter()
        .any(|end| path.ends_with(end))
}
