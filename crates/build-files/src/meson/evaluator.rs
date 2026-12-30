//! Runs the statements of Meson, for all the configurations at once.

use std::rc::Rc;

use super::options::{self, Choices};
use super::syntax::{Arguments, Block, Expression, Node, Operator, Statement, StatementKind};
use super::targets::Target;
use super::value::{Cases, Dictionary, Library, MAX_CASES, Object, Parts, Value};
use crate::conditions::{Conditions, Test, Unknown, UnknownId, When};
use crate::files::{Files, joined};
use crate::hash::{HashMap, HashSet};
use crate::make::{Compile, Product};
use crate::text::{are_same, describe, has_unknown, mark, partial, text_of};
use crate::{NotRead, Place};

/// The folder where the project is built.
pub(super) const BUILD: &str = "build";

/// The files that are inside each other.
const MAX_DEPTH: usize = 60;

/// A `foreach` that is read.
struct Loop {
    /// The configurations that left it.
    broken: When,
}

/// A rule of a `source_set`: when all of these are there, the first parts, or else the other ones.
#[derive(Clone)]
pub(super) struct Rule {
    pub when: When,
    /// The names of the options of the sets that it comes from.
    pub around: Vec<(When, Rc<str>)>,
    /// The names of its options.
    pub keys: Vec<(When, Rc<str>)>,
    /// When the libraries that it asks for are there.
    pub found: When,
    pub yes: Parts,
    pub no: Parts,
}

/// The state of a project, or of a project inside it.
pub(super) struct Scope {
    pub name: Rc<str>,
    pub version: Rc<str>,
    /// From the folder of the whole project.
    pub top: Rc<str>,
    pub variables: HashMap<Rc<str>, Cases>,
    pub options: HashMap<Rc<str>, Choices>,
    /// The options of all its files, with their language: `add_project_arguments()`.
    pub arguments: Vec<(When, Rc<str>, Rc<str>)>,
}

pub(super) struct Evaluator<'p, 'c> {
    pub conditions: &'p mut Conditions<'c>,
    pub files: &'p Files<'p>,
    /// The folder of the project: nobody knows where it is.
    pub root: UnknownId,
    /// The folder of the whole project that is built.
    pub top: Rc<str>,
    pub scope: Scope,
    /// The folder of the `meson.build` that is read, from the one of the whole project.
    pub folder: Rc<str>,
    pub place: Place,
    pub data: Vec<Dictionary>,
    pub sets: Vec<Vec<Rule>>,
    pub targets: Vec<Target>,
    /// The projects inside this one that were read, and when they were.
    pub projects: HashMap<Rc<str>, (When, Scope)>,
    /// `meson.override_dependency()`
    pub given: HashMap<Rc<str>, Cases>,
    pub compiled: Vec<Compile>,
    pub products: Vec<Product>,
    pub not_read: Vec<NotRead>,
    /// The configurations that `error()` refuses.
    pub refused: When,
    /// The files that were read.
    pub known: HashSet<Rc<str>>,
    loops: Vec<Loop>,
    /// The configurations that left the file: `subdir_done()`.
    ended: When,
    depth: usize,
}

impl<'p, 'c> Evaluator<'p, 'c> {
    pub fn new(
        conditions: &'p mut Conditions<'c>,
        files: &'p Files<'p>,
        root: UnknownId,
        top: &str,
    ) -> Self {
        Self {
            conditions,
            files,
            root,
            top: top.into(),
            scope: Scope::new(files, top),
            folder: top.into(),
            place: Place::default(),
            data: Vec::new(),
            sets: Vec::new(),
            targets: Vec::new(),
            projects: HashMap::default(),
            given: HashMap::default(),
            compiled: Vec::new(),
            products: Vec::new(),
            not_read: Vec::new(),
            refused: When::NEVER,
            known: HashSet::default(),
            loops: Vec::new(),
            ended: When::NEVER,
            depth: 0,
        }
    }

    pub fn report(&mut self, reason: impl Into<String>) {
        let found = NotRead {
            place: self.place.clone(),
            reason: reason.into(),
        };
        if !self.not_read.contains(&found) {
            self.not_read.push(found);
        }
    }

    /// Reads the `meson.build` of a folder. `false` when it isn't there.
    pub fn read_folder(&mut self, folder: &str, now: When) -> bool {
        let file = inside(folder, super::NAME);
        let Some(text) = self.files.text(&file) else {
            return false;
        };
        if self.depth >= MAX_DEPTH {
            self.report("too many folders inside each other");
            return true;
        }
        self.known.insert(file.as_str().into());
        let (block, lost) = super::syntax::read(&text);
        let place = Place {
            file: file.as_str().into(),
            line: 0,
        };
        let around_place = std::mem::replace(&mut self.place, place);
        for line in lost {
            self.place.line = line;
            self.report("a line that is not understood");
        }
        let around_folder = std::mem::replace(&mut self.folder, folder.into());
        let around_ended = std::mem::replace(&mut self.ended, When::NEVER);
        let around_loops = std::mem::take(&mut self.loops);
        self.depth += 1;
        self.run(&block, now);
        self.depth -= 1;
        self.loops = around_loops;
        self.ended = around_ended;
        self.folder = around_folder;
        self.place = around_place;
        true
    }

    /// Runs some statements. Gives the configurations where the next ones also run.
    fn run(&mut self, block: &Block, now: When) -> When {
        let mut now = now;
        for statement in block.iter() {
            if now == When::NEVER || self.conditions.are_many() {
                break;
            }
            now = self.statement(statement, now);
        }
        now
    }

    fn statement(&mut self, statement: &Statement, now: When) -> When {
        self.place.line = statement.line;
        self.conditions.start_line();
        match &statement.kind {
            StatementKind::Assign(name, node) => {
                let value = self.value(node, now);
                self.assign(name, value, now);
            }
            StatementKind::Append(name, node) => {
                let value = self.value(node, now);
                self.append(name, value, now);
            }
            StatementKind::Expression(node) => {
                let ended = self.ended;
                self.value(node, now);
                if self.ended != ended {
                    return self.conditions.without(now, self.ended);
                }
            }
            StatementKind::If(sides) => return self.sides(sides, now),
            StatementKind::ForEach(names, list, block) => {
                return self.for_each(names, list, block, now);
            }
            StatementKind::Break => {
                if let Some(last) = self.loops.last_mut() {
                    last.broken = self.conditions.or(last.broken, now);
                }
                return When::NEVER;
            }
            StatementKind::Continue => return When::NEVER,
        }
        now
    }

    fn sides(&mut self, sides: &[(Option<Node>, Block)], now: When) -> When {
        let mut left = now;
        let mut after = When::NEVER;
        for (test, block) in sides {
            let here = match test {
                Some(test) => {
                    let is_true = self.truth_of(test, left);
                    self.conditions.and(left, is_true)
                }
                None => left,
            };
            left = self.conditions.without(left, here);
            if here != When::NEVER {
                let end = self.run(block, here);
                after = self.conditions.or(after, end);
            }
            if left == When::NEVER {
                break;
            }
        }
        self.conditions.or(after, left)
    }

    fn for_each(&mut self, names: &[Rc<str>], list: &Node, block: &Block, now: When) -> When {
        let list = self.value(list, now);
        self.loops.push(Loop {
            broken: When::NEVER,
        });
        for (when, value) in list.0 {
            let mut steps: Vec<(When, Vec<Value>)> = Vec::new();
            match &value {
                Value::List(list) => {
                    steps.extend(list.iter().map(|(when, one)| (*when, vec![one.clone()])));
                }
                Value::Dictionary(all) => {
                    let entries = all.entries.iter();
                    steps.extend(entries.map(|(when, key, value)| {
                        (*when, vec![Value::Text(key.clone()), value.clone()])
                    }));
                }
                Value::Object(Object::Made(paths)) => {
                    let made = |path: &Rc<str>| Value::Object(Object::Made([path.clone()].into()));
                    steps.extend(paths.iter().map(|path| (When::ALWAYS, vec![made(path)])));
                }
                // Nobody knows the elements: the block is read once, for any of them.
                Value::Object(Object::Unknown(_)) => {
                    let values = names.iter().map(|name| self.unknown_option(name));
                    steps.push((When::ALWAYS, values.collect()));
                }
                _ => {}
            }
            for (there, values) in steps {
                let broken = self.loops.last().map_or(When::NEVER, |last| last.broken);
                let here = self.conditions.and(when, there);
                let here = self.conditions.without(here, broken);
                let here = self.conditions.without(here, self.ended);
                if here == When::NEVER {
                    continue;
                }
                for (name, value) in names.iter().zip(values) {
                    self.assign(name, Cases::one(here, value), here);
                }
                self.run(block, here);
            }
        }
        self.loops.pop();
        self.conditions.without(now, self.ended)
    }

    pub fn assign(&mut self, name: &str, value: Cases, now: When) {
        if now == When::ALWAYS {
            self.scope.variables.insert(name.into(), value);
            return;
        }
        let known = self.scope.variables.remove(name).unwrap_or_default();
        let not_now = self.conditions.not(now);
        let mut all = known.inside(self.conditions, not_now).0;
        all.extend(value.0);
        let all = self.together(all, name);
        self.scope.variables.insert(name.into(), all);
    }

    /// `+=`
    fn append(&mut self, name: &Rc<str>, value: Cases, now: When) {
        // The usual case: a list gets some files, only in these configurations.
        let is_list = self
            .scope
            .variables
            .get(name)
            .is_some_and(|known| matches!(&known.0[..], [(_, Value::List(_))]));
        if is_list {
            let mut known = self.scope.variables.remove(name).unwrap_or_default();
            let mut added = Vec::new();
            for (when, value) in value.0 {
                match value {
                    Value::List(list) => {
                        for (there, one) in list.iter() {
                            added.push((self.conditions.and(*there, when), one.clone()));
                        }
                    }
                    value => added.push((when, value)),
                }
            }
            if let [(_, Value::List(list))] = &mut known.0[..] {
                let added = added.into_iter().filter(|(when, _)| *when != When::NEVER);
                Rc::make_mut(list).extend(added);
            }
            self.scope.variables.insert(name.clone(), known);
            return;
        }
        let known = self.scope.variables.get(name).cloned().unwrap_or_default();
        let known = known.inside(self.conditions, now);
        let sum = self.both(Operator::Add, known, value);
        self.assign(name, sum, now);
    }

    /// Several cases as one value. With too many of them, it is an unknown.
    pub fn together(&mut self, all: Vec<(When, Value)>, name: &str) -> Cases {
        let found = Cases::joined(self.conditions, all);
        if found.0.len() <= MAX_CASES {
            return found;
        }
        // What needs it says it: most of the time, it is a text that nothing compiled reads.
        let when = found.when(self.conditions);
        Cases::one(when, self.unknown_text(name))
    }

    // What is not known.

    /// An unknown whose value is a text.
    pub fn unknown_text(&mut self, name: &str) -> Value {
        let unknown = Unknown::Text(name.into());
        let unknown = self.conditions.unknown(unknown);
        Value::Text(text_of(self.conditions, unknown).into())
    }

    /// Something with a name and a value, such as an option.
    pub fn unknown_option(&mut self, name: &str) -> Value {
        let unknown = self.conditions.unknown(Unknown::Option(name.into()));
        Value::Text(text_of(self.conditions, unknown).into())
    }

    /// A question that nobody answers before the build.
    pub fn test(&mut self, question: impl Into<Box<str>>) -> When {
        self.conditions.test(Test::Other(question.into()))
    }

    // The expressions.

    /// When something is true.
    pub fn truth_of(&mut self, node: &Node, now: When) -> When {
        let value = self.value(node, now);
        self.truth(&value)
    }

    pub fn truth(&mut self, value: &Cases) -> When {
        let mut found = When::NEVER;
        for (when, value) in &value.0 {
            let is_true = match value {
                Value::Bool(is_true) => *is_true,
                Value::Text(text) if has_unknown(text) => {
                    let empty = are_same(self.conditions, text, "");
                    self.conditions.not(empty)
                }
                Value::Text(text) if text.is_empty() => When::NEVER,
                Value::Number(0) | Value::Nothing => When::NEVER,
                Value::Object(Object::Unknown(name)) => {
                    let name = name.clone();
                    self.test(&*name)
                }
                _ => When::ALWAYS,
            };
            let is_true = self.conditions.and(is_true, *when);
            found = self.conditions.or(found, is_true);
        }
        found
    }

    pub fn value(&mut self, node: &Node, now: When) -> Cases {
        if now == When::NEVER {
            return Cases::default();
        }
        match &node.expression {
            Expression::Text { text, is_format } => match is_format {
                true => self.formatted_names(text, now),
                false => Cases::text(now, text.clone()),
            },
            Expression::Number(number) => Cases::one(now, Value::Number(*number)),
            Expression::Bool(is_true) => {
                let is_true = if *is_true { When::ALWAYS } else { When::NEVER };
                Cases::one(now, Value::Bool(is_true))
            }
            Expression::Name(name) => self.variable(name, now),
            Expression::List(nodes) => {
                let mut list = Vec::with_capacity(nodes.len());
                for node in nodes {
                    list.extend(self.value(node, now).0);
                }
                Cases::one(now, Value::List(list.into()))
            }
            Expression::Dictionary(nodes) => {
                let mut found = Dictionary::default();
                for (key, value) in nodes {
                    for (when, key) in self.texts(key, now) {
                        for (when, value) in self.value(value, when).0 {
                            found.set(self.conditions, key.clone(), value, when);
                        }
                    }
                }
                Cases::one(now, Value::Dictionary(found.into()))
            }
            Expression::Not(node) => {
                let is_true = self.truth_of(node, now);
                let is_false = self.conditions.not(is_true);
                Cases::one(now, Value::Bool(is_false))
            }
            Expression::Minus(node) => {
                let value = self.value(node, now).0.into_iter();
                let value = value.map(|(when, value)| match value {
                    Value::Number(number) => (when, Value::Number(-number)),
                    other => (when, other),
                });
                Cases(value.collect())
            }
            Expression::Both(Operator::And, left, right) => {
                let left = self.truth_of(left, now);
                let here = self.conditions.and(left, now);
                let right = self.truth_of(right, here);
                Cases::one(now, Value::Bool(self.conditions.and(here, right)))
            }
            Expression::Both(Operator::Or, left, right) => {
                let left = self.truth_of(left, now);
                let here = self.conditions.without(now, left);
                let right = self.truth_of(right, here);
                let right = self.conditions.and(here, right);
                Cases::one(now, Value::Bool(self.conditions.or(left, right)))
            }
            Expression::Both(operator, left, right) => {
                let left = self.value(left, now);
                let right = self.value(right, now);
                self.both(*operator, left, right)
            }
            Expression::Choice(test, yes, no) => {
                let is_true = self.truth_of(test, now);
                let yes_when = self.conditions.and(now, is_true);
                let no_when = self.conditions.without(now, is_true);
                let mut all = self.value(yes, yes_when).0;
                all.extend(self.value(no, no_when).0);
                self.together(all, "a choice")
            }
            Expression::Index(value, index) => {
                let value = self.value(value, now);
                let index = self.value(index, now);
                self.for_pairs(value, index, |all, when, value, index| {
                    all.element(value, index, when)
                })
            }
            Expression::Method(value, name, arguments) => {
                let value = self.value(value, now);
                let mut found = Vec::new();
                for (when, value) in value.0 {
                    found.extend(self.method(value, name, arguments, when).0);
                }
                self.together(found, name)
            }
            Expression::Call(name, arguments) => self.call(name, arguments, now),
        }
    }

    fn variable(&mut self, name: &str, now: When) -> Cases {
        let known = match name {
            "meson" => return Cases::one(now, Value::Object(Object::Meson)),
            "host_machine" | "build_machine" | "target_machine" => {
                return Cases::one(now, Value::Object(Object::Machine));
            }
            _ => self.scope.variables.get(name).cloned(),
        };
        let Some(known) = known else {
            // The build that is refused never reads it.
            self.report(format!("a variable without a value: {name}"));
            return Cases::one(now, Value::Object(Object::Unknown(name.into())));
        };
        known.inside(self.conditions, now)
    }

    /// Ends the file in some configurations.
    pub fn end_file(&mut self, now: When) {
        self.ended = self.conditions.or(self.ended, now);
    }

    /// `f'@NAME@'`
    fn formatted_names(&mut self, text: &str, now: When) -> Cases {
        let mut found = Cases::text(now, "");
        let mut rest = text;
        while let Some(at) = rest.find('@') {
            let after = &rest[at + 1..];
            let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
            let end = after.find(|one| !is_part(one)).unwrap_or(after.len());
            let is_name = end > 0 && after[end..].starts_with('@');
            let known = if is_name { at } else { at + 1 };
            found = self.joined_texts(found, Cases::text(now, &rest[..known]));
            rest = after;
            if is_name {
                let value = self.variable(&after[..end], now);
                let value = self.shown_values(value);
                found = self.joined_texts(found, value);
                rest = &after[end + 1..];
            }
        }
        self.joined_texts(found, Cases::text(now, rest))
    }

    fn joined_texts(&mut self, one: Cases, other: Cases) -> Cases {
        self.for_pairs(one, other, |_, when, one, other| match (one, other) {
            (Value::Text(one), Value::Text(other)) => Cases::text(when, format!("{one}{other}")),
            (one, _) => Cases::one(when, one),
        })
    }

    /// The texts that a program sees.
    fn shown_values(&mut self, values: Cases) -> Cases {
        let mut found = Vec::new();
        for (when, value) in values.0 {
            found.extend(self.shown(value, when));
        }
        Cases(found)
    }

    pub fn shown(&mut self, value: Value, when: When) -> Vec<(When, Value)> {
        let text = |text: &str| Value::Text(text.into());
        match value {
            Value::Bool(is_true) => {
                let not = self.conditions.without(when, is_true);
                let yes = self.conditions.and(when, is_true);
                vec![(yes, text("true")), (not, text("false"))]
            }
            Value::Number(number) => vec![(when, text(&number.to_string()))],
            Value::File(path) => vec![(when, Value::Text(self.absolute(&path).into()))],
            Value::Object(Object::Unknown(name)) => vec![(when, self.unknown_text(&name))],
            Value::Object(Object::Program(_, name)) => vec![(when, Value::Text(name))],
            Value::Text(_) => vec![(when, value)],
            _ => vec![(when, text(""))],
        }
    }

    /// The path of a file of the project, for a command.
    pub fn absolute(&self, path: &str) -> String {
        let root = mark(self.root);
        match path {
            "" => root.to_string(),
            _ => format!("{root}/{path}"),
        }
    }

    /// Does something with each pair of cases.
    pub fn for_pairs(
        &mut self,
        one: Cases,
        other: Cases,
        mut make: impl FnMut(&mut Self, When, Value, Value) -> Cases,
    ) -> Cases {
        let mut found = Vec::new();
        for (when, one) in one.0 {
            for (there, other) in &other.0 {
                let here = self.conditions.and(when, *there);
                if here != When::NEVER {
                    found.extend(make(self, here, one.clone(), other.clone()).0);
                }
            }
        }
        self.together(found, "two values")
    }

    fn both(&mut self, operator: Operator, one: Cases, other: Cases) -> Cases {
        self.for_pairs(one, other, |all, when, one, other| {
            Cases::one(when, all.result(operator, one, other))
        })
    }

    fn result(&mut self, operator: Operator, one: Value, other: Value) -> Value {
        match operator {
            Operator::Add => self.sum(one, other),
            Operator::Divide => match (&one, &other) {
                (Value::Number(one), Value::Number(other)) => {
                    Value::Number(one.checked_div(*other).unwrap_or_default())
                }
                _ => {
                    let one = self.text_in(&one);
                    let other = self.text_in(&other);
                    Value::Text(joined_paths(&one, &other, mark(self.root)).into())
                }
            },
            Operator::Subtract | Operator::Multiply | Operator::Rest => {
                let (Value::Number(one), Value::Number(other)) = (one, other) else {
                    return Value::Object(Object::Unknown("a number".into()));
                };
                Value::Number(match operator {
                    Operator::Subtract => one.wrapping_sub(other),
                    Operator::Multiply => one.wrapping_mul(other),
                    _ => one.checked_rem(other).unwrap_or_default(),
                })
            }
            Operator::Same => Value::Bool(self.are_same(&one, &other)),
            Operator::Other => {
                let is_same = self.are_same(&one, &other);
                Value::Bool(self.conditions.not(is_same))
            }
            Operator::In => Value::Bool(self.is_in(&one, &other)),
            Operator::NotIn => {
                let is_in = self.is_in(&one, &other);
                Value::Bool(self.conditions.not(is_in))
            }
            Operator::Less | Operator::LessOrSame | Operator::More | Operator::MoreOrSame => {
                let order = match (&one, &other) {
                    (Value::Number(one), Value::Number(other)) => Some(one.cmp(other)),
                    (Value::Text(one), Value::Text(other))
                        if !has_unknown(one) && !has_unknown(other) =>
                    {
                        Some(one.cmp(other))
                    }
                    _ => None,
                };
                let Some(order) = order else {
                    let sign = match operator {
                        Operator::Less => "<",
                        Operator::LessOrSame => "<=",
                        Operator::More => ">",
                        _ => ">=",
                    };
                    let (one, other) = (self.name_of(&one), self.name_of(&other));
                    return Value::Bool(self.test(format!("{one} {sign} {other}")));
                };
                let is_true = match operator {
                    Operator::Less => order.is_lt(),
                    Operator::LessOrSame => order.is_le(),
                    Operator::More => order.is_gt(),
                    _ => order.is_ge(),
                };
                Value::Bool(if is_true { When::ALWAYS } else { When::NEVER })
            }
            Operator::And | Operator::Or => Value::Nothing,
        }
    }

    fn sum(&mut self, one: Value, other: Value) -> Value {
        match (one, other) {
            (Value::List(mut one), other) => {
                let list = Rc::make_mut(&mut one);
                match other {
                    Value::List(other) => list.extend(other.iter().cloned()),
                    other => list.push((When::ALWAYS, other)),
                }
                Value::List(one)
            }
            (Value::Dictionary(mut one), Value::Dictionary(other)) => {
                let all = Rc::make_mut(&mut one);
                all.has_others |= other.has_others;
                for (when, key, value) in &other.entries {
                    all.set(self.conditions, key.clone(), value.clone(), *when);
                }
                Value::Dictionary(one)
            }
            (Value::Number(one), Value::Number(other)) => Value::Number(one.wrapping_add(other)),
            // The elements of one that nobody knows are lost, not those of the other one.
            (Value::Object(Object::Unknown(_)), other @ Value::List(_)) => other,
            (one, other) => {
                let one = self.text_in(&one);
                let other = self.text_in(&other);
                Value::Text(format!("{one}{other}").into())
            }
        }
    }

    /// The text of a value, for a name or a path.
    pub fn text_in(&mut self, value: &Value) -> Rc<str> {
        match self.shown(value.clone(), When::ALWAYS).into_iter().next() {
            Some((_, Value::Text(text))) => text,
            _ => "".into(),
        }
    }

    /// How a value is shown in a condition.
    pub fn name_of(&mut self, value: &Value) -> String {
        let text = self.text_in(value);
        describe(self.conditions, &text)
    }

    pub fn are_same(&mut self, one: &Value, other: &Value) -> When {
        let is = |is_true: bool| if is_true { When::ALWAYS } else { When::NEVER };
        match (one, other) {
            (Value::Text(one), Value::Text(other)) => are_same(self.conditions, one, other),
            // The size of a type: only the compiler knows it.
            (Value::Text(text), Value::Number(number))
            | (Value::Number(number), Value::Text(text))
                if has_unknown(text) =>
            {
                are_same(self.conditions, text, &number.to_string())
            }
            (Value::Bool(one), Value::Bool(other)) => {
                let both = self.conditions.and(*one, *other);
                let any = self.conditions.or(*one, *other);
                let none = self.conditions.not(any);
                self.conditions.or(both, none)
            }
            (Value::List(one), Value::List(other)) => {
                let (full, empty) = if one.is_empty() {
                    (other, one)
                } else {
                    (one, other)
                };
                if empty.is_empty() {
                    let mut filled = When::NEVER;
                    for (when, _) in full.iter() {
                        filled = self.conditions.or(filled, *when);
                    }
                    return self.conditions.not(filled);
                }
                is(one == other)
            }
            (Value::Object(Object::Unknown(name)), value)
            | (value, Value::Object(Object::Unknown(name))) => {
                let name = name.clone();
                if let Value::List(list) = value
                    && list.is_empty()
                {
                    return self.test(format!("{name} is empty"));
                }
                let shown = self.name_of(value);
                self.test(format!("{name} = {shown}"))
            }
            (one, other) => is(one == other),
        }
    }

    /// Whether a list has an element, a dictionary a key, or a text another one.
    pub fn is_in(&mut self, one: &Value, all: &Value) -> When {
        match all {
            Value::List(list) => {
                let mut found = When::NEVER;
                for (when, other) in list.iter() {
                    let is_same = self.are_same(one, other);
                    let is_same = self.conditions.and(is_same, *when);
                    found = self.conditions.or(found, is_same);
                }
                found
            }
            Value::Dictionary(all) => {
                let key = self.text_in(one);
                self.has_key(all, &key)
            }
            Value::Text(text) => {
                let part = self.text_in(one);
                self.contains(text, &part)
            }
            Value::Object(Object::Unknown(name)) => {
                let shown = self.name_of(one);
                self.test(format!("{name} contains {shown}"))
            }
            _ => When::NEVER,
        }
    }

    pub fn contains(&mut self, text: &str, part: &str) -> When {
        if !has_unknown(text) && !has_unknown(part) {
            return if text.contains(part) {
                When::ALWAYS
            } else {
                When::NEVER
            };
        }
        let whole = partial(self.conditions, text);
        let part = partial(self.conditions, part);
        self.conditions.test(Test::Contains(whole, part))
    }

    pub fn has_key(&mut self, all: &Dictionary, key: &str) -> When {
        let mut found = When::NEVER;
        for (when, other, _) in &all.entries {
            let is_same = are_same(self.conditions, other, key);
            let is_same = self.conditions.and(is_same, *when);
            found = self.conditions.or(found, is_same);
        }
        if all.has_others && found != When::ALWAYS {
            let unknown = self.conditions.unknown(Unknown::Option(key.into()));
            let empty = self.conditions.is_empty(unknown);
            let given = self.conditions.not(empty);
            found = self.conditions.or(found, given);
        }
        found
    }

    /// The value of a key. The configurations without it have no case.
    pub fn entry(&mut self, all: &Dictionary, key: &str, now: When) -> Cases {
        let mut left = now;
        let mut found = Vec::new();
        for (when, other, value) in &all.entries {
            let is_same = are_same(self.conditions, other, key);
            let here = self.conditions.and(is_same, *when);
            let here = self.conditions.and(here, left);
            if here != When::NEVER {
                left = self.conditions.without(left, here);
                found.push((here, value.clone()));
            }
        }
        if all.has_others && left != When::NEVER {
            let name = describe(self.conditions, key);
            let unknown = self.unknown_option(&name);
            found.push((left, unknown));
        }
        self.together(found, key)
    }

    /// `list[1]`, `dictionary['key']`
    fn element(&mut self, value: Value, index: Value, now: When) -> Cases {
        match (value, index) {
            (Value::Dictionary(all), index) => {
                let key = self.text_in(&index);
                self.entry(&all, &key, now)
            }
            (Value::List(list), Value::Number(index)) => self.element_at(&list, index, now),
            (Value::Object(Object::Made(paths)), Value::Number(index)) => {
                let path = usize::try_from(index)
                    .ok()
                    .and_then(|index| paths.get(index));
                match path {
                    Some(path) => {
                        Cases::one(now, Value::Object(Object::Made([path.clone()].into())))
                    }
                    None => Cases::default(),
                }
            }
            (Value::Object(Object::Unknown(name)), index) => {
                let index = self.name_of(&index);
                let name = format!("{name}[{index}]");
                Cases::one(now, self.unknown_option(&name))
            }
            (Value::Text(text), Value::Number(index)) => {
                let letter = usize::try_from(index)
                    .ok()
                    .and_then(|at| text.chars().nth(at));
                let letter = letter.map(String::from).unwrap_or_default();
                Cases::text(now, letter)
            }
            (value, _) => Cases::one(now, value),
        }
    }

    pub fn element_at(&mut self, list: &[(When, Value)], index: i64, now: When) -> Cases {
        let is_whole = list.iter().all(|(when, _)| *when == When::ALWAYS);
        let index = match usize::try_from(index) {
            Ok(index) => index,
            // -1 is the last one.
            Err(_) => match list.len().checked_sub(index.unsigned_abs() as usize) {
                Some(index) => index,
                None => return Cases::default(),
            },
        };
        if is_whole {
            let found = list.get(index).map(|(_, value)| value.clone());
            return found.map_or_else(Cases::default, |value| Cases::one(now, value));
        }
        // How many elements came before, with the configurations of each number.
        let mut before = vec![now];
        let mut found = Vec::new();
        for (when, value) in list {
            let mut next = vec![When::NEVER; before.len() + 1];
            for (count, here) in before.iter().enumerate() {
                let there = self.conditions.and(*here, *when);
                let not = self.conditions.without(*here, *when);
                if count == index {
                    if there != When::NEVER {
                        found.push((there, value.clone()));
                    }
                } else {
                    next[count + 1] = self.conditions.or(next[count + 1], there);
                }
                next[count] = self.conditions.or(next[count], not);
            }
            next.truncate(index + 1);
            before = next;
        }
        self.together(found, "an element of a list")
    }

    // What the functions receive.

    /// The texts that an argument can be, with their conditions.
    pub fn texts(&mut self, node: &Node, now: When) -> Vec<(When, Rc<str>)> {
        let values = self.value(node, now);
        let values = self.flat(values);
        let mut found = Vec::new();
        for (when, value) in values {
            let texts = self.shown(value, when);
            found.extend(texts.into_iter().filter_map(|(when, value)| match value {
                Value::Text(text) if when != When::NEVER => Some((when, text)),
                _ => None,
            }));
        }
        found
    }

    /// The first text of the arguments.
    pub fn first_text(&mut self, arguments: &Arguments, now: When) -> Vec<(When, Rc<str>)> {
        match arguments.values.first() {
            Some(node) => self.texts(node, now),
            None => Vec::new(),
        }
    }

    /// A named argument, also when it is in `kwargs`.
    pub fn named(&mut self, arguments: &Arguments, name: &str, now: When) -> Option<Cases> {
        if let Some(node) = arguments.named(name) {
            return Some(self.value(node, now));
        }
        let all = arguments.named("kwargs")?;
        let all = self.value(all, now);
        let mut found = Vec::new();
        for (when, value) in all.0 {
            if let Value::Dictionary(all) = value {
                found.extend(self.entry(&all, name, when).0);
            }
        }
        (!found.is_empty()).then(|| self.together(found, name))
    }

    pub fn named_texts(
        &mut self,
        arguments: &Arguments,
        name: &str,
        now: When,
    ) -> Vec<(When, Rc<str>)> {
        let values = self.named(arguments, name, now).unwrap_or_default();
        let values = self.flat(values);
        let texts = values
            .into_iter()
            .map(|(when, value)| (when, self.text_in(&value)));
        texts.collect()
    }

    /// The elements of the lists inside each other.
    pub fn flat(&mut self, values: Cases) -> Vec<(When, Value)> {
        let mut found = Vec::new();
        for (when, value) in values.0 {
            self.flatten(value, when, &mut found);
        }
        found
    }

    fn flatten(&mut self, value: Value, when: When, found: &mut Vec<(When, Value)>) {
        match value {
            Value::List(list) => {
                for (there, value) in list.iter() {
                    let here = self.conditions.and(when, *there);
                    if here != When::NEVER {
                        self.flatten(value.clone(), here, found);
                    }
                }
            }
            value => found.push((when, value)),
        }
    }

    /// All the values of the arguments without a name.
    pub fn all_values(&mut self, nodes: &[Node], now: When) -> Vec<(When, Value)> {
        let mut found = Vec::new();
        for node in nodes {
            let values = self.value(node, now);
            found.extend(self.flat(values));
        }
        found
    }

    /// A path from the folder of the whole project, when it is inside.
    pub fn path_from(&self, folder: &str, path: &str) -> Option<String> {
        let root = mark(self.root);
        if let Some(inside) = path.strip_prefix(root) {
            return joined("", inside.trim_start_matches('/'));
        }
        if path.starts_with('/') {
            return None;
        }
        joined(folder, path)
    }

    /// The files and the folders that a path can be, when a part of it is not known: each one with its condition.
    pub fn paths_like(&mut self, path: &str, now: When) -> Vec<(When, String)> {
        if !has_unknown(path) {
            return vec![(now, path.to_owned())];
        }
        let names = path.split('/');
        let names = names.map(|name| match has_unknown(name) {
            true => {
                let is_unknown = crate::text::is_unknown;
                let parts: Vec<&str> = name.split(is_unknown).collect();
                parts.join("*")
            }
            false => name.to_owned(),
        });
        let pattern = names.collect::<Vec<_>>().join("/");
        let files: Vec<String> = self
            .files
            .matching(&pattern)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut found = Vec::new();
        for file in files.into_iter().take(MAX_CASES * 4) {
            let mut when = now;
            for (wanted, name) in path.split('/').zip(file.split('/')) {
                let is_same = are_same(self.conditions, wanted, name);
                when = self.conditions.and(when, is_same);
            }
            if when != When::NEVER {
                found.push((when, file));
            }
        }
        found
    }

    /// Reads a project that is inside this one, in the configurations where it isn't read yet. `false` when it isn't
    /// there.
    pub fn read_project(&mut self, name: &str, now: When) -> bool {
        let top = inside(&inside(&self.scope.top, "subprojects"), name);
        let file = inside(&top, super::NAME);
        if !self.files.has(&file) || self.depth >= MAX_DEPTH {
            return false;
        }
        let known = self.projects.remove(name);
        let (before, scope) = known.unwrap_or_else(|| (When::NEVER, Scope::new(self.files, &top)));
        let left = self.conditions.without(now, before);
        let around = std::mem::replace(&mut self.scope, scope);
        if left != When::NEVER {
            self.read_folder(&top, left);
        }
        let scope = std::mem::replace(&mut self.scope, around);
        let all = self.conditions.or(before, now);
        self.projects.insert(name.into(), (all, scope));
        true
    }

    /// The parts of a library outside of the project.
    pub fn outside(&self, name: &str, found: When) -> Value {
        let parts = Parts {
            links: vec![(When::ALWAYS, super::value::Link::Other(name.into()))],
            ..Parts::default()
        };
        let library = Library {
            name: name.into(),
            found,
            parts,
        };
        Value::Object(Object::Library(library.into()))
    }
}

impl Scope {
    pub fn new(files: &Files, top: &str) -> Self {
        Self {
            name: "".into(),
            version: "undefined".into(),
            top: top.into(),
            variables: HashMap::default(),
            options: options::read(files, top),
            arguments: Vec::new(),
        }
    }
}

pub(super) fn inside(folder: &str, name: &str) -> String {
    match folder {
        "" => name.to_owned(),
        _ if name.is_empty() => folder.to_owned(),
        _ => format!("{folder}/{name}"),
    }
}

/// `a / b`: a whole path replaces what is before it.
pub(super) fn joined_paths(one: &str, other: &str, root: char) -> String {
    if one.is_empty() || other.starts_with('/') || other.starts_with(root) {
        return other.to_owned();
    }
    format!("{}/{other}", one.trim_end_matches('/'))
}
