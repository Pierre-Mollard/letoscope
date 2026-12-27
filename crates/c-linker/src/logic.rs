//! What conditions say about each other: whether they can be true together, and whether one of
//! them is always true.
//!
//! `defined(A)` can be true or false, and nothing says which one. So each case is tried: with a
//! few macros, there are not many of them.

use c_parser::Condition;

// The linker adds its own tests to the conditions. C has none of these characters there.

/// `A`, this mark and the number of a file: whether the macro `A` is defined before this file.
pub(crate) const MARK: char = '`';

/// The start of a test whose result is which header an `#include` is.
pub(crate) const CHOICE: char = '?';

/// The start of a test whose result is what the build decides: this mark, then `HAVE_A`, for the
/// `#undef HAVE_A` of a template such as `config.h.in`. With the number of the template, since each
/// one has its own `./configure`.
pub(crate) const BUILD: char = '%';

/// The start of a test of the build files: this mark, then `CHIP = esp32`. Its name is never the one of a
/// macro. When all the values of the option are known, their number is between two of these marks: a value is
/// then always one of them.
pub(crate) const OPTION: char = '&';

/// `defined(A)`, or a test such as `A` or `A >= 3`.
#[derive(Clone, Copy, PartialEq)]
struct Test<'c> {
    text: &'c str,
    is_defined: bool,
}

/// Beyond these numbers, the conditions are too long to say something.
const MAX_TESTS: usize = 12;
const MAX_CASES: usize = 4000;

/// Most of the time, there are fewer tests than this.
const USUAL_SIZE: usize = 8;

/// A part of a condition, where each test is a number. What is inside comes just after it.
#[derive(Clone, Copy)]
struct Node {
    kind: NodeKind,
    /// The number of the node that comes after what is inside.
    end: u32,
}

#[derive(Clone, Copy)]
enum NodeKind {
    Known(bool),
    Test(u32),
    Not,
    All,
    Any,
}

/// The tests that have the same macro as another one, with what they are worth when the result of
/// this one is `false`, then `true`.
type Related = Vec<(u32, [Option<bool>; 2])>;

struct Search<'c> {
    nodes: Vec<Node>,
    tests: Vec<Test<'c>>,
    /// The macro of each test: `A` in `A >= 3`.
    macros: Vec<&'c str>,
    /// Whether two tests are about the same macro, or a test is written twice.
    are_linked: bool,
    /// Found when a result is chosen for the test.
    related: Vec<Option<Related>>,
    /// The result of each test, when it was chosen or when another one says it.
    values: Vec<Option<bool>>,
    /// The tests whose result is known, in the order they were found.
    known: Vec<u32>,
    /// How many results were chosen.
    chosen: usize,
    cases: usize,
}

/// Whether all these conditions can be true together, and all the `others` false.
pub(crate) fn can_be_true(conditions: &[&Condition], others: &[&Condition]) -> bool {
    // Most of the time, the tests are not needed, or there is only one.
    let mut have_tests = false;
    for (conditions, expected) in [(conditions, true), (others, false)] {
        for condition in conditions {
            match value_without_tests(condition) {
                Some(value) if value != expected => return false,
                Some(_) => {}
                None => have_tests = true,
            }
        }
    }
    if !have_tests {
        return true;
    }
    let mut search = Search {
        nodes: Vec::with_capacity(4 * USUAL_SIZE),
        tests: Vec::with_capacity(USUAL_SIZE),
        macros: Vec::with_capacity(USUAL_SIZE),
        are_linked: false,
        related: Vec::new(),
        values: Vec::new(),
        known: Vec::new(),
        chosen: 0,
        cases: 0,
    };
    for condition in conditions.iter().chain(others) {
        search.add(condition);
    }
    if !search.are_linked {
        // Each test can have any result, whatever the others are.
        return true;
    }
    search.related.resize_with(search.tests.len(), || None);
    search.values.resize(search.tests.len(), None);
    search.set_known(conditions.len()) && search.can_be_true(conditions.len())
}

/// What a condition is worth when nothing is known about its tests.
fn value_without_tests(condition: &Condition) -> Option<bool> {
    let all = |parts: &[Condition], stop: bool| {
        let mut value = Some(!stop);
        for part in parts {
            match value_without_tests(part) {
                Some(part) if part == stop => return Some(stop),
                Some(_) => {}
                None => value = None,
            }
        }
        value
    };
    match condition {
        Condition::Always => Some(true),
        Condition::Never => Some(false),
        Condition::Not(inner) => Some(!value_without_tests(inner)?),
        Condition::All(parts) => all(parts, false),
        Condition::Any(parts) => all(parts, true),
        Condition::Defined(_) | Condition::Test(_) => None,
    }
}

/// Whether two conditions are never true together.
pub(crate) fn are_opposite(one: &Condition, other: &Condition) -> bool {
    *one != Condition::Always && *other != Condition::Always && !can_be_true(&[one, other], &[])
}

/// Whether at least one of these conditions is true each time `around` is.
pub(crate) fn cover(around: &Condition, conditions: &[&Condition]) -> bool {
    conditions.contains(&&Condition::Always)
        || (!conditions.is_empty() && !can_be_true(&[around], conditions))
}

impl<'c> Search<'c> {
    fn add(&mut self, condition: &'c Condition) {
        let at = self.nodes.len();
        let mut parts: &[Condition] = &[];
        let kind = match condition {
            Condition::Always => NodeKind::Known(true),
            Condition::Never => NodeKind::Known(false),
            Condition::Not(inner) => {
                parts = std::slice::from_ref(inner);
                NodeKind::Not
            }
            Condition::All(all) => {
                parts = all;
                NodeKind::All
            }
            Condition::Any(any) => {
                parts = any;
                NodeKind::Any
            }
            Condition::Defined(text) => self.test(text, true),
            Condition::Test(text) => self.test(text, false),
        };
        self.nodes.push(Node { kind, end: 0 });
        for part in parts {
            self.add(part);
        }
        self.nodes[at].end = self.nodes.len() as u32;
    }

    fn test(&mut self, text: &'c str, is_defined: bool) -> NodeKind {
        let test = Test { text, is_defined };
        let name = test.macro_name();
        let same = self.macros.iter().position(|known| *known == name);
        self.are_linked |= same.is_some();
        // The first test with this macro is often another one.
        let known = same.and_then(|first| {
            let known = self.tests[first..].iter().position(|known| *known == test);
            known.map(|at| first + at)
        });
        let number = known.unwrap_or_else(|| {
            self.tests.push(test);
            self.macros.push(name);
            self.tests.len() - 1
        });
        NodeKind::Test(number as u32)
    }

    /// Gives their result to the tests that have only one, in the conditions that must be true: `A` and `B` in
    /// `A && !B && (C || D)`. They don't make the search longer. `false` when this is not possible.
    fn set_known(&mut self, expected: usize) -> bool {
        let (mut at, mut number, mut end) = (0, 0, 0);
        while at < self.nodes.len() {
            let node = self.nodes[at];
            if at >= end {
                if number == expected {
                    break;
                }
                number += 1;
                end = node.end as usize;
            }
            let (test, value) = match node.kind {
                NodeKind::All => {
                    at += 1;
                    continue;
                }
                NodeKind::Test(test) => (test, true),
                NodeKind::Not => match self.nodes[at + 1].kind {
                    NodeKind::Test(test) => (test, false),
                    _ => {
                        at = node.end as usize;
                        continue;
                    }
                },
                _ => {
                    at = node.end as usize;
                    continue;
                }
            };
            at = node.end as usize;
            match self.values[test as usize] {
                None => self.choose(test, value),
                Some(known) if known != value => return false,
                Some(_) => {}
            }
        }
        self.chosen = 0;
        true
    }

    /// The first conditions are those that must be true.
    fn can_be_true(&mut self, expected: usize) -> bool {
        self.cases += 1;
        if self.cases > MAX_CASES || self.chosen > MAX_TESTS {
            return true;
        }
        // The first test whose result is needed.
        let mut unknown = None;
        let (mut at, mut number) = (0, 0);
        while at < self.nodes.len() {
            match self.value(at, &mut unknown) {
                Some(value) if value != (number < expected) => return false,
                _ => {}
            }
            at = self.nodes[at].end as usize;
            number += 1;
        }
        let Some(test) = unknown else {
            return true;
        };
        [true, false].into_iter().any(|value| {
            let before = self.known.len();
            self.choose(test, value);
            let is_possible = self.can_be_true(expected);
            self.chosen -= self.cost(test, value);
            for test in self.known.drain(before..) {
                self.values[test as usize] = None;
            }
            is_possible
        })
    }

    /// The option of a test of the build files, when it is about one of its values.
    fn option(&self, test: u32) -> Option<&'c str> {
        let (text, name) = (self.tests[test as usize].text, self.macros[test as usize]);
        (text.starts_with(OPTION) && name.len() < text.len()).then_some(name)
    }

    /// How much a result makes the search longer. An option has only one value: without this one, only the
    /// others are left.
    fn cost(&self, test: u32, value: bool) -> usize {
        usize::from(value || self.option(test).is_none())
    }

    /// When an option has none of its other values, it has the last one.
    fn choose_last(&mut self, test: u32) {
        let Some(name) = self.option(test) else {
            return;
        };
        // How many values it can have, when they are known.
        let count = name[OPTION.len_utf8()..].split_once(OPTION);
        let Some(count) = count.and_then(|(count, _)| count.parse::<usize>().ok()) else {
            return;
        };
        let same = (0..).zip(&self.macros).filter(|(_, other)| **other == name);
        let same: Vec<u32> = same.map(|(test, _)| test).collect();
        let mut left = same
            .iter()
            .filter(|&&test| self.values[test as usize] != Some(false));
        if let (Some(&last), None) = (left.next(), left.next())
            && same.len() == count
            && self.values[last as usize].is_none()
        {
            self.values[last as usize] = Some(true);
            self.known.push(last);
        }
    }

    /// Gives a result to a test, and to those that it is enough to know.
    fn choose(&mut self, test: u32, value: bool) {
        self.chosen += self.cost(test, value);
        self.values[test as usize] = Some(value);
        self.known.push(test);
        let related = self.related[test as usize].get_or_insert_with(|| {
            let one = self.tests[test as usize];
            let others = (0..).zip(&self.tests);
            let others = others.filter(|&(other, _)| other != test);
            let name = self.macros[test as usize];
            let same = others.filter(|&(other, _)| self.macros[other as usize] == name);
            let related = same
                .map(|(other, asked)| (other, [false, true].map(|value| one.says(value, *asked))));
            related.collect()
        });
        for &(other, says) in &*related {
            // What was chosen first decides.
            if self.values[other as usize].is_none()
                && let Some(value) = says[usize::from(value)]
            {
                self.values[other as usize] = Some(value);
                self.known.push(other);
            }
        }
        if !value {
            self.choose_last(test);
        }
    }

    /// `None` when it depends on a test whose result is not known. The first one is kept in
    /// `unknown`.
    fn value(&self, at: usize, unknown: &mut Option<u32>) -> Option<bool> {
        let node = self.nodes[at];
        let stop = match node.kind {
            NodeKind::Known(value) => return Some(value),
            NodeKind::Test(test) => {
                let value = self.values[test as usize];
                if value.is_none() {
                    unknown.get_or_insert(test);
                }
                return value;
            }
            NodeKind::Not => return Some(!self.value(at + 1, unknown)?),
            NodeKind::All => false,
            NodeKind::Any => true,
        };
        let mut value = Some(!stop);
        let mut part = at + 1;
        while part < node.end as usize {
            match self.value(part, unknown) {
                Some(part) if part == stop => return Some(stop),
                Some(_) => {}
                None => value = None,
            }
            part = self.nodes[part].end as usize;
        }
        value
    }
}

/// What a macro is worth when a test has some result.
enum Values<'c> {
    Numbers(Vec<Range>),
    /// Compared with another macro.
    Text(&'static str, &'c str),
}

/// All the numbers between two others, both included. A macro that is not defined is apart: it is
/// also worth 0, but `defined(A)` is false.
#[derive(Clone, Copy)]
struct Range {
    first: i128,
    last: i128,
    is_defined: bool,
}

const MIN: i128 = i128::MIN;
const MAX: i128 = i128::MAX;

impl Range {
    fn new(first: i128, last: i128) -> Self {
        Self {
            first,
            last,
            is_defined: true,
        }
    }

    fn contains(&self, other: &Self) -> bool {
        self.is_defined == other.is_defined && self.first <= other.first && other.last <= self.last
    }

    fn meets(&self, other: &Self) -> bool {
        self.is_defined == other.is_defined && self.first <= other.last && other.first <= self.last
    }
}

impl<'c> Test<'c> {
    /// `A` in `A >= 3`. Tests of different macros say nothing about each other.
    fn macro_name(self) -> &'c str {
        if let Some((name, _)) = option_value(self.text) {
            return name;
        }
        if self.text.starts_with(OPTION) {
            return self.text;
        }
        let mut bytes = self.text.bytes();
        match bytes.position(|byte| byte == b' ') {
            Some(end) if !self.is_defined => &self.text[..end],
            _ => self.text,
        }
    }

    /// The result of another test, when the one of this test is enough to know it.
    fn says(self, value: bool, other: Self) -> Option<bool> {
        if self.text.starts_with(OPTION) {
            // Two values of the same option.
            return value.then_some(false);
        }
        // `A` is a number, or 0 when it is not defined.
        let (left, values) = self.values(value)?;
        let (other_left, other_values) = other.values(true)?;
        if left != other_left {
            return None;
        }
        match (values, other_values) {
            (Values::Text(operator, right), Values::Text(other_operator, other_right)) => {
                let is_opposite = right == other_right && opposite(operator) == other_operator;
                is_opposite.then_some(false)
            }
            (Values::Numbers(known), Values::Numbers(asked)) => {
                if known
                    .iter()
                    .all(|one| asked.iter().any(|all| all.contains(one)))
                {
                    return Some(true);
                }
                let mut pairs = known
                    .iter()
                    .flat_map(|one| asked.iter().map(move |all| (one, all)));
                let can_be_both = pairs.any(|(one, all)| one.meets(all));
                (!can_be_both).then_some(false)
            }
            _ => None,
        }
    }

    /// The name, and what it is worth when the test has this result.
    fn values(self, result: bool) -> Option<(&'c str, Values<'c>)> {
        let (left, operator, right) = if self.is_defined {
            let ranges = match result {
                true => vec![Range::new(MIN, MAX)],
                false => vec![Range {
                    is_defined: false,
                    ..Range::new(0, 0)
                }],
            };
            return Some((self.text, Values::Numbers(ranges)));
        } else if is_name(self.text) {
            (self.text, "!=", "0")
        } else {
            comparison(self.text)?
        };
        let operator = if result { operator } else { opposite(operator) };
        let Some(number) = number(right) else {
            return Some((left, Values::Text(operator, right)));
        };
        let mut ranges = match operator {
            "==" => vec![Range::new(number, number)],
            "!=" => vec![Range::new(MIN, number - 1), Range::new(number + 1, MAX)],
            "<" => vec![Range::new(MIN, number - 1)],
            "<=" => vec![Range::new(MIN, number)],
            ">" => vec![Range::new(number + 1, MAX)],
            _ => vec![Range::new(number, MAX)],
        };
        if ranges
            .iter()
            .any(|range| range.first <= 0 && 0 <= range.last)
        {
            ranges.push(Range {
                is_defined: false,
                ..Range::new(0, 0)
            });
        }
        Some((left, Values::Numbers(ranges)))
    }
}

/// The option and its value in `CHIP = esp32`, for a test of the build files.
fn option_value(text: &str) -> Option<(&str, &str)> {
    if !text.starts_with(OPTION) {
        return None;
    }
    let mut parts = text.as_bytes().windows(3);
    let at = parts.position(|part| part == b" = ")?;
    Some((&text[..at], &text[at + 3..]))
}

/// A test of the build files, or its opposite, as it is shown. `None` for a test of the code.
pub(crate) fn shown_option(text: &str, is_opposite: bool) -> Option<Condition> {
    let text = text.strip_prefix(OPTION)?;
    let text = text.split_once(OPTION).map_or(text, |(_, text)| text);
    let not = if is_opposite { "not " } else { "" };
    let shown = match text.split_once(" = ") {
        Some((name, "")) => format!("{name} is {not}empty"),
        Some((name, value)) if is_opposite => format!("{name} != {value}"),
        Some(_) => text.to_owned(),
        None if is_opposite => match text.strip_suffix(" is given") {
            Some(name) => format!("{name} is not given"),
            None => return Some(Condition::Test(text.to_owned()).negated()),
        },
        None => text.to_owned(),
    };
    Some(Condition::Test(shown))
}

/// When one of them is true. The conditions of the build files often cover all the builds together.
pub(crate) fn any_of(all: Vec<Condition>) -> Condition {
    let is_option = |text: &str| text.starts_with(OPTION);
    let have_options = all.len() > 1 && all.iter().any(|one| any_text(one, &is_option));
    if have_options && cover(&Condition::Always, &all.iter().collect::<Vec<_>>()) {
        return Condition::Always;
    }
    Condition::any(all)
}

fn is_name(text: &str) -> bool {
    // `@HAVE_A@` is what `./configure` writes in a template.
    let is_part = |one: char| one.is_alphanumeric() || matches!(one, '_' | '@' | MARK);
    text.chars().all(is_part) && !text.starts_with(|first: char| first.is_ascii_digit())
}

/// `10`, `0xA`, `012`, `10UL` or `1'000`.
fn number(text: &str) -> Option<i128> {
    // `'1'` is a character.
    if text.starts_with('\'') {
        return None;
    }
    let text = text.to_ascii_lowercase().replace('\'', "");
    let digits = text.trim_end_matches(['u', 'l']);
    let (digits, base) = match digits.strip_prefix("0x") {
        Some(digits) => (digits, 16),
        None if digits.len() > 1 && digits.starts_with('0') => (&digits[1..], 8),
        None => (digits, 10),
    };
    i64::from_str_radix(digits, base).ok().map(i128::from)
}

fn opposite(operator: &str) -> &'static str {
    match operator {
        "==" => "!=",
        "!=" => "==",
        "<" => ">=",
        ">=" => "<",
        ">" => "<=",
        _ => ">",
    }
}

/// `A`, `==` and `1` in `A == 1`.
fn comparison(text: &str) -> Option<(&str, &'static str, &str)> {
    let mut parts = text.split(' ');
    let (left, operator, right) = (parts.next()?, parts.next()?, parts.next()?);
    let operators = ["==", "!=", "<", "<=", ">", ">="];
    let operator = operators.into_iter().find(|known| *known == operator)?;
    (parts.next().is_none() && is_name(left)).then_some((left, operator, right))
}

/// Whether one of the tests of a condition is accepted.
pub(crate) fn any_text(condition: &Condition, accepts: &impl Fn(&str) -> bool) -> bool {
    match condition {
        Condition::Always | Condition::Never => false,
        Condition::Defined(text) | Condition::Test(text) => accepts(text),
        Condition::Not(inner) => any_text(inner, accepts),
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter().any(|part| any_text(part, accepts))
        }
    }
}

/// Whether a condition contains `defined(name)`.
pub(crate) fn tests(condition: &Condition, name: &str) -> bool {
    has_test(condition, &|text| text == name)
}

/// The same for all the names that are accepted.
pub(crate) fn has_test(condition: &Condition, is_name: &impl Fn(&str) -> bool) -> bool {
    match condition {
        Condition::Defined(text) => is_name(text),
        Condition::Not(inner) => has_test(inner, is_name),
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter().any(|part| has_test(part, is_name))
        }
        Condition::Always | Condition::Never | Condition::Test(_) => false,
    }
}

/// The same condition, with another one in place of `defined(name)`.
pub(crate) fn replace_test(condition: &Condition, name: &str, new: &Condition) -> Condition {
    replace_tests(condition, &|text| text == name, new)
}

/// The same for all the names that are accepted.
pub(crate) fn replace_tests(
    condition: &Condition,
    is_name: &impl Fn(&str) -> bool,
    new: &Condition,
) -> Condition {
    let replace = |part: &Condition| replace_tests(part, is_name, new);
    match condition {
        Condition::Defined(text) if is_name(text) => new.clone(),
        Condition::Not(inner) => replace(inner).negated(),
        Condition::All(parts) => Condition::all(parts.iter().map(replace)),
        Condition::Any(parts) => Condition::any(parts.iter().map(replace)),
        other => other.clone(),
    }
}

/// Adds to `found` the tests of what the build decides, without repeating one.
pub(crate) fn build_options<'c>(condition: &'c Condition, found: &mut Vec<&'c str>) {
    match condition {
        Condition::Defined(text) if text.starts_with(BUILD) && !found.contains(&&**text) => {
            found.push(text);
        }
        Condition::Not(inner) => build_options(inner, found),
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter().for_each(|part| build_options(part, found));
        }
        _ => {}
    }
}

/// The same condition, where the tests `defined(name)` say nothing: `A` for `A && !defined(name)`.
pub(crate) fn without_test(condition: &Condition, is_name: &impl Fn(&str) -> bool) -> Condition {
    read_without_test(condition, is_name, false)
}

fn read_without_test(
    condition: &Condition,
    is_name: &impl Fn(&str) -> bool,
    is_negated: bool,
) -> Condition {
    let read = |part| read_without_test(part, is_name, is_negated);
    match condition {
        Condition::Defined(text) if is_name(text) => Condition::Always,
        Condition::Test(text) if text.starts_with(OPTION) && is_name(text) => Condition::Always,
        Condition::Not(inner) => read_without_test(inner, is_name, !is_negated),
        Condition::All(parts) if !is_negated => Condition::all(parts.iter().map(read)),
        Condition::Any(parts) if is_negated => Condition::all(parts.iter().map(read)),
        Condition::All(parts) | Condition::Any(parts) => Condition::any(parts.iter().map(read)),
        other if is_negated => other.clone().negated(),
        other => other.clone(),
    }
}

/// The names in a test: `A` and `B` in `A >= B(3)`. There is none in `0xFF'FF` or in `'a'`.
pub(crate) fn words(text: &str) -> impl Iterator<Item = &str> {
    let is_part = |one: char| one.is_alphanumeric() || matches!(one, '_' | '\'');
    text.split(move |character| !is_part(character))
        .filter(|word| !word.is_empty() && !word.contains('\''))
        .filter(|word| !word.starts_with(|first: char| first.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_that_says_nothing() {
        let is_name = |text: &str| text == "B";
        let without = |condition: Condition| without_test(&condition, &is_name);
        let both = Condition::all([defined("A"), defined("B").negated()]);
        assert_eq!(without(both.clone()), defined("A"));
        assert_eq!(without(defined("B")), Condition::Always);
        let either = Condition::any([defined("A"), defined("B")]);
        assert_eq!(without(either.negated()), defined("A").negated());
        assert_eq!(without(both.negated()), Condition::Always);
    }

    #[test]
    fn options_of_the_build() {
        let is = |value: &str| test(&format!("&CHIP = {value}"));
        let of_three = |value: &str| test(&format!("&3&CHIP = {value}"));
        assert!(are_opposite(&is("a"), &is("b")));
        assert!(!are_opposite(&is("a"), &test("&SMP is on")));
        // A macro of the code can have the same name.
        assert!(!are_opposite(&is("a"), &test("CHIP == 3")));
        let all = [is("a"), is("b"), is("c")];
        assert!(!cover(&Condition::Always, &all.each_ref()));
        let all = [of_three("a"), of_three("b"), of_three("c")];
        assert!(cover(&Condition::Always, &all.each_ref()));
        assert!(!cover(&Condition::Always, &[&all[0], &all[1]]));
        assert!(cover(&all[0].clone().negated(), &[&all[1], &all[2]]));
        // With many values too.
        let all: Vec<_> = (0..30).map(|n| test(&format!("&30&CHIP = {n}"))).collect();
        assert!(cover(&Condition::Always, &all.iter().collect::<Vec<_>>()));
        assert!(!cover(
            &Condition::Always,
            &all[1..].iter().collect::<Vec<_>>()
        ));
        let shown = |text, is_opposite| shown_option(text, is_opposite).unwrap().to_string();
        assert_eq!(shown("&30&CHIP = 4", false), "CHIP = 4");
        assert_eq!(shown("&30&CHIP = 4", true), "CHIP != 4");
        assert_eq!(shown("&CHIP = ", false), "CHIP is empty");
        assert_eq!(shown("&SMP is on", true), "!(SMP is on)");
    }

    fn defined(name: &str) -> Condition {
        Condition::Defined(name.into())
    }

    fn test(text: &str) -> Condition {
        Condition::Test(text.into())
    }

    #[test]
    fn opposites() {
        let (a, b) = (defined("A"), defined("B"));
        let check = |one: &Condition, other: &Condition, expected| {
            assert_eq!(are_opposite(one, other), expected, "{one} / {other}");
            assert_eq!(are_opposite(other, one), expected, "{other} / {one}");
        };
        check(&a, &a.clone().negated(), true);
        check(&a, &b, false);
        check(&a, &Condition::Always, false);
        check(
            &Condition::all([a.clone(), b.clone()]),
            &a.clone().negated(),
            true,
        );
        check(
            &Condition::any([a.clone(), b.clone()]),
            &a.clone().negated(),
            false,
        );
        check(
            &Condition::any([a.clone(), b.clone()]),
            &Condition::all([a.clone().negated(), b.clone().negated()]),
            true,
        );
        check(&test("A"), &a.clone().negated(), true);
        check(&test("A").negated(), &a, false);
        check(&test("A == 1"), &test("A == 2"), true);
        check(&test("A == 1"), &test("A == ONE"), false);
        check(&test("A >= 3"), &test("A < 3"), true);
        check(&test("A >= 3"), &test("A < 4"), false);
        // A macro that is not defined is worth 0.
        check(&test("A == 1"), &a.clone().negated(), true);
        check(&test("A == 0"), &a.clone().negated(), false);
        check(&test("A < 3"), &a.clone().negated(), false);
        check(&test("A"), &test("A == 0"), true);
        check(&test("A").negated(), &test("A > 2"), true);
        check(&test("A >= 4"), &test("A < 3"), true);
        check(&test("A == 1"), &test("A == 0x1"), false);
        check(&test("A == 1"), &test("A == 1UL"), false);
        check(&test("A == 1'000"), &test("A == 1000"), false);
        check(&test("A == 1'000"), &test("A == 2'000"), true);
        check(&test("A == 0xF'F"), &test("A > 0xFE"), false);
        // The character `0` is worth 48.
        check(&test("A == '0'"), &test("A == 48"), false);
        check(&test("A != 1"), &test("A == 1"), true);
        check(&test("A == ONE"), &test("A != ONE"), true);
        check(&test("A >= 0x500"), &test("A < 0x300"), true);
        check(&test("A(3) == 1"), &a.clone().negated(), false);
    }

    #[test]
    fn names_in_a_test() {
        let names = |text| words(text).collect::<Vec<_>>();
        assert_eq!(names("A >= B ( 3 )"), ["A", "B"]);
        assert_eq!(names("A == 0xFF'FF || B == 'a'"), ["A", "B"]);
    }

    #[test]
    fn covering() {
        let (a, b) = (defined("A"), defined("B"));
        let (not_a, not_b) = (a.clone().negated(), b.clone().negated());
        let check = |around: &Condition, conditions: &[&Condition], expected| {
            assert_eq!(
                cover(around, conditions),
                expected,
                "{around}: {conditions:?}"
            );
        };
        let always = Condition::Always;
        check(&always, &[], false);
        check(&always, &[&always], true);
        check(&always, &[&a], false);
        check(&always, &[&a, &not_a], true);
        check(&a, &[&a], true);
        check(&Condition::all([a.clone(), b.clone()]), &[&a], true);
        check(&b, &[&a], false);
        let only_b = Condition::all([not_a.clone(), b.clone()]);
        let nothing = Condition::all([not_a.clone(), not_b]);
        check(&always, &[&a, &only_b, &nothing], true);
        check(&always, &[&a, &only_b], false);
    }

    #[test]
    fn too_many_macros() {
        let name = |start: &str, n: usize| defined(&format!("{start}{n}"));
        let names = 0..40;
        let all = names
            .clone()
            .map(|n| Condition::any([name("A", n), name("B", n)]));
        let any =
            names.map(|n| Condition::all([name("A", n), name("B", n)].map(Condition::negated)));
        // They are opposite, but there are too many cases.
        assert!(!are_opposite(&Condition::all(all), &Condition::any(any)));
        // Here, each test has only one result.
        let all = Condition::all((0..40).map(|n| name("A", n)));
        let any = Condition::any((0..40).map(|n| name("A", n).negated()));
        assert!(are_opposite(&all, &any));
    }
}
