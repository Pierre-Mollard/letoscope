//! The options of a project: `meson_options.txt` and `meson.options`.

use std::rc::Rc;

use super::evaluator::inside;
use super::syntax::{Expression, Node, StatementKind, read as read_statements};
use crate::files::Files;
use crate::hash::HashMap;

/// What an option can be.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Choices {
    /// Its usual value.
    Bool(bool),
    Feature,
    /// Several of these ones at once.
    Several(Vec<Rc<str>>),
    /// A text or a number.
    Text,
}

const FILES: [&str; 2] = ["meson.options", "meson_options.txt"];

/// The options that every project has, when their type matters.
const USUAL: [(&str, bool); 8] = [
    ("b_coverage", false),
    ("b_lto", false),
    ("b_pie", false),
    ("b_staticpic", true),
    ("b_asneeded", true),
    ("debug", true),
    ("strip", false),
    ("werror", false),
];

pub(super) fn read(files: &Files, top: &str) -> HashMap<Rc<str>, Choices> {
    let usual = USUAL.iter();
    let mut found: HashMap<Rc<str>, Choices> = usual
        .map(|(name, usual)| ((*name).into(), Choices::Bool(*usual)))
        .collect();
    let Some(text) = FILES.iter().find_map(|name| files.text(&inside(top, name))) else {
        return found;
    };
    let (statements, _) = read_statements(&text);
    for statement in statements.iter() {
        let StatementKind::Expression(node) = &statement.kind else {
            continue;
        };
        let Expression::Call(name, arguments) = &node.expression else {
            continue;
        };
        let named = |name: &str| arguments.named(name).and_then(text_of);
        let first = arguments.values.first().and_then(text_of);
        let (true, Some(name)) = (**name == *"option", first) else {
            continue;
        };
        let choices = match named("type").as_deref() {
            Some("boolean") => {
                let value = arguments.named("value").map(|node| &node.expression);
                let is_off = matches!(value, Some(Expression::Bool(false)))
                    || named("value").as_deref() == Some("false");
                Choices::Bool(!is_off)
            }
            Some("feature") => Choices::Feature,
            Some("array") => {
                let choices = arguments.named("choices").map(|node| &node.expression);
                match choices {
                    Some(Expression::List(all)) => {
                        Choices::Several(all.iter().filter_map(text_of).collect())
                    }
                    _ => Choices::Several(Vec::new()),
                }
            }
            _ => Choices::Text,
        };
        found.insert(name, choices);
    }
    found
}

fn text_of(node: &Node) -> Option<Rc<str>> {
    match &node.expression {
        Expression::Text { text, .. } => Some(text.clone()),
        _ => None,
    }
}
