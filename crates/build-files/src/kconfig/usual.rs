//! The values that the options have when the user only chooses some of them.

use std::rc::Rc;

use super::{Described, Expr, Kconfig, Kind, Operand, Value};
use crate::hash::HashMap;

/// Finds each value once. Some options need each other: one that is being found is off for the others.
struct Finder<'k> {
    options: &'k Kconfig,
    given: &'k HashMap<String, String>,
    known: HashMap<Rc<str>, Option<Rc<str>>>,
}

impl Kconfig {
    /// The options that have a value, with the text that the build gets: `CONFIG_A` is `y`. `given` are the ones that
    /// the user chooses. The others have their default.
    pub fn usual(&self, given: &HashMap<String, String>) -> HashMap<String, String> {
        let mut finder = Finder {
            options: self,
            given,
            known: HashMap::default(),
        };
        let mut found = given.clone();
        for name in self.options.keys() {
            let value = finder.value(name);
            let name = format!("CONFIG_{name}");
            match value.filter(|value| **value != *"n") {
                Some(value) => found.insert(name, value.to_string()),
                None => found.remove(&name),
            };
        }
        found
    }
}

impl Finder<'_> {
    /// The text of an option. `None` when it isn't there.
    fn value(&mut self, name: &Rc<str>) -> Option<Rc<str>> {
        if let Some(known) = self.known.get(name) {
            return known.clone();
        }
        self.known.insert(name.clone(), None);
        let described = self.options.options.get(name)?;
        let value = self.find(name, described);
        self.known.insert(name.clone(), value.clone());
        value
    }

    fn find(&mut self, name: &Rc<str>, described: &Described) -> Option<Rc<str>> {
        let is_text = described.kind == Some(Kind::Text);
        for (_, when) in &described.selected {
            if self.is_on(when) {
                return Some("y".into());
            }
        }
        let given = self.given.get(&format!("CONFIG_{name}"));
        for entry in &described.entries {
            if !self.is_on(&entry.exists) || !self.is_on(&entry.needs) {
                continue;
            }
            if let Some(number) = entry.choice {
                let is_chosen = self.chosen(number).as_ref() == Some(name);
                return is_chosen.then(|| "y".into());
            }
            if let Some(given) = given {
                return Some(given.as_str().into());
            }
            for (value, first, when) in &entry.defaults {
                if !self.is_on(when) {
                    continue;
                }
                let text = match first {
                    Operand::Text(text) => Some(text.clone()),
                    // `default 5`: a word that is not an option is a text.
                    Operand::Option(other) if !self.options.options.contains_key(other) => {
                        Some(other.clone())
                    }
                    Operand::Option(other) if is_text => self.value(other),
                    Operand::Option(_) => None,
                };
                if is_text {
                    return text;
                }
                let is_yes = text.is_some_and(|text| *text == *"y") || self.is_on(value);
                return is_yes.then(|| "y".into());
            }
        }
        for (_, when) in &described.implied {
            if given.is_none() && self.is_on(when) {
                return Some("y".into());
            }
        }
        None
    }

    /// The option of a choice that is on.
    fn chosen(&mut self, number: usize) -> Option<Rc<str>> {
        let choice = &self.options.choices[number];
        let is_given = |name: &&Rc<str>| {
            let given = self.given.get(&format!("CONFIG_{name}"));
            given.is_some_and(|given| given == "y")
        };
        if let Some(given) = choice.options.iter().find(is_given) {
            return Some(given.clone());
        }
        let is_there = |finder: &mut Self, name: &Rc<str>| {
            let described = finder.options.options.get(name);
            let mut entries = described.into_iter().flat_map(|one| &one.entries);
            entries.any(|entry| finder.is_on(&entry.exists) && finder.is_on(&entry.needs))
        };
        for (name, when) in &choice.defaults {
            if self.is_on(when) && is_there(self, name) {
                return Some(name.clone());
            }
        }
        let mut options = choice.options.iter();
        options.find(|name| is_there(self, name)).cloned()
    }

    fn is_on(&mut self, expr: &Expr) -> bool {
        self.level(expr) > Value::No
    }

    fn level(&mut self, expr: &Expr) -> Value {
        match expr {
            Expr::Known(value) => *value,
            Expr::Option(name) => match self.value(name).as_deref() {
                Some("y") => Value::Yes,
                Some("m") => Value::Module,
                _ => Value::No,
            },
            Expr::Not(inside) => match self.level(inside) {
                Value::Yes => Value::No,
                Value::Module => Value::Module,
                Value::No => Value::Yes,
            },
            Expr::And(one, other) => self.level(one).min(self.level(other)),
            Expr::Or(one, other) => self.level(one).max(self.level(other)),
            Expr::Same(one, other, is_same) => {
                let (one, other) = (self.text(one), self.text(other));
                match (one == other) == *is_same {
                    true => Value::Yes,
                    false => Value::No,
                }
            }
            // Only a real build knows it.
            Expr::Modules | Expr::Asked(_) | Expr::Architecture(_) => Value::No,
        }
    }

    fn text(&mut self, operand: &Operand) -> Rc<str> {
        match operand {
            Operand::Text(text) => text.clone(),
            Operand::Option(name) if self.options.options.contains_key(name) => {
                self.value(name).unwrap_or_else(|| "n".into())
            }
            // A word that is not an option is a text.
            Operand::Option(name) => name.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::files::Files;
    use crate::kconfig::read;

    /// The options that have a value, in order.
    fn usual(text: &str, given: &[(&str, &str)]) -> Vec<String> {
        let read_text = |_: &str| Some(text.to_owned());
        let files = Files::new(["Kconfig"], &read_text);
        let kconfig = read(&files, "", false).unwrap();
        let given = given.iter();
        let given = given.map(|(name, value)| (format!("CONFIG_{name}"), (*value).to_owned()));
        let found = kconfig.usual(&given.collect()).into_iter();
        let found = found.map(|(name, value)| format!("{}={value}", &name["CONFIG_".len()..]));
        let mut found: Vec<String> = found.collect();
        found.sort();
        found
    }

    #[test]
    fn defaults() {
        let text = "\
config A\n  bool\n  default y\n
config B\n  bool \"b\"\n  default n if A\n  default y\n
config C\n  bool \"c\"\n  depends on B\n  default y\n
config D\n  bool\n  default A && !B\n
config SIZE\n  int \"size\"\n  default 3 if B\n  default 5\n
config COPY\n  int\n  default SIZE\n
config NAME\n  string\n  default \"some text\" if SIZE = 5\n";
        let expected = ["A=y", "COPY=5", "D=y", "NAME=some text", "SIZE=5"];
        assert_eq!(usual(text, &[]), expected);
        let expected = ["A=y", "B=y", "C=y", "COPY=3", "SIZE=3"];
        assert_eq!(usual(text, &[("B", "y")]), expected);
        // It is not there without `B`.
        assert_eq!(
            usual(text, &[("C", "y"), ("SIZE", "9")]),
            ["A=y", "COPY=9", "D=y", "SIZE=9"]
        );
        assert_eq!(usual(text, &[("A", "n")])[..3], ["B=y", "C=y", "COPY=3"]);
    }

    #[test]
    fn options_that_others_turn_on() {
        let text = "\
config A\n  bool \"a\"\n  select B\n  imply C\n
config B\n  bool\n
config C\n  bool \"c\"\n
config D\n  bool\n  default y if E\n
config E\n  bool\n  default y if D\n";
        assert_eq!(usual(text, &[]), [""; 0]);
        assert_eq!(usual(text, &[("A", "y")]), ["A=y", "B=y", "C=y"]);
        assert_eq!(usual(text, &[("A", "y"), ("C", "n")]), ["A=y", "B=y"]);
    }

    #[test]
    fn choices() {
        let text = "\
config FAST\n  bool \"fast\"\n
choice\n  prompt \"which\"\n  default TWO if FAST\n
config ONE\n  bool \"one\"\n
config TWO\n  bool \"two\"\n
config THREE\n  bool \"three\"\n
endchoice\n";
        assert_eq!(usual(text, &[]), ["ONE=y"]);
        assert_eq!(usual(text, &[("FAST", "y")]), ["FAST=y", "TWO=y"]);
        assert_eq!(
            usual(text, &[("FAST", "y"), ("THREE", "y")]),
            ["FAST=y", "THREE=y"]
        );
    }
}
