//! What conditions say about each other: whether they can be true together, and whether one of
//! them is always true.
//!
//! `defined(A)` can be true or false, and nothing says which one. So each case is tried: with a
//! few macros, there are not many of them.

use c_parser::Condition;

/// A test whose result was chosen.
struct Known<'c> {
    test: Test<'c>,
    value: bool,
}

/// `defined(A)`, or a test such as `A` or `A >= 3`.
#[derive(Clone, Copy, PartialEq)]
struct Test<'c> {
    text: &'c str,
    is_defined: bool,
}

/// Beyond these numbers, the conditions are too long to say something.
const MAX_TESTS: usize = 12;
const MAX_CASES: usize = 4000;

struct Search<'c> {
    known: Vec<Known<'c>>,
    cases: usize,
}

/// Whether all these conditions can be true together, and all the `others` false.
pub(crate) fn can_be_true(conditions: &[&Condition], others: &[&Condition]) -> bool {
    let mut search = Search {
        known: Vec::new(),
        cases: 0,
    };
    search.can_be_true(conditions, others)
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
    fn can_be_true(&mut self, conditions: &[&'c Condition], others: &[&'c Condition]) -> bool {
        self.cases += 1;
        if self.cases > MAX_CASES || self.known.len() > MAX_TESTS {
            return true;
        }
        // The first test whose result is needed.
        let mut unknown = None;
        for (conditions, expected) in [(conditions, true), (others, false)] {
            for condition in conditions {
                match self.value(condition, &mut unknown) {
                    Some(value) if value != expected => return false,
                    _ => {}
                }
            }
        }
        let Some(test) = unknown else {
            return true;
        };
        [true, false].into_iter().any(|value| {
            self.known.push(Known { test, value });
            let is_possible = self.can_be_true(conditions, others);
            self.known.pop();
            is_possible
        })
    }

    /// `None` when it depends on a test whose result is not known. The first one is kept in
    /// `unknown`.
    fn value(&self, condition: &'c Condition, unknown: &mut Option<Test<'c>>) -> Option<bool> {
        let mut all = |parts: &'c [Condition], stop: bool| {
            let mut value = Some(!stop);
            for part in parts {
                match self.value(part, unknown) {
                    Some(part) if part == stop => return Some(stop),
                    Some(_) => {}
                    None => value = None,
                }
            }
            value
        };
        let (text, is_defined) = match condition {
            Condition::Always => return Some(true),
            Condition::Never => return Some(false),
            Condition::Not(inner) => return Some(!self.value(inner, unknown)?),
            Condition::All(parts) => return all(parts, false),
            Condition::Any(parts) => return all(parts, true),
            Condition::Defined(text) => (text, true),
            Condition::Test(text) => (text, false),
        };
        let test = Test { text, is_defined };
        let value = self.known.iter().find_map(|known| known.says(test));
        if value.is_none() {
            unknown.get_or_insert(test);
        }
        value
    }
}

impl Known<'_> {
    /// The result of another test, when this one is enough to know it.
    fn says(&self, other: Test) -> Option<bool> {
        if self.test == other {
            return Some(self.value);
        }
        // `A` is a number, or 0 when it is not defined.
        let (left, values) = self.test.values(self.value)?;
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

fn is_name(text: &str) -> bool {
    // The number after `@` is the one of a file.
    let is_part = |one: char| one.is_alphanumeric() || one == '_' || one == '@';
    text.chars().all(is_part) && !text.starts_with(|first: char| first.is_ascii_digit())
}

/// `10`, `0xA`, `012` or `10UL`.
fn number(text: &str) -> Option<i128> {
    let text = text.to_ascii_lowercase();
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

/// Whether a condition contains `defined(name)`.
pub(crate) fn tests(condition: &Condition, name: &str) -> bool {
    match condition {
        Condition::Defined(text) => text == name,
        Condition::Not(inner) => tests(inner, name),
        Condition::All(parts) | Condition::Any(parts) => parts.iter().any(|part| tests(part, name)),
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
        Condition::Not(inner) => read_without_test(inner, is_name, !is_negated),
        Condition::All(parts) if !is_negated => Condition::all(parts.iter().map(read)),
        Condition::Any(parts) if is_negated => Condition::all(parts.iter().map(read)),
        Condition::All(parts) | Condition::Any(parts) => Condition::any(parts.iter().map(read)),
        other if is_negated => other.clone().negated(),
        other => other.clone(),
    }
}

/// The names in a test: `A` and `B` in `A >= B(3)`.
pub(crate) fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_alphanumeric() && character != '_')
        .filter(|word| !word.is_empty() && !word.starts_with(|first: char| first.is_ascii_digit()))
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
        check(&test("A != 1"), &test("A == 1"), true);
        check(&test("A == ONE"), &test("A != ONE"), true);
        check(&test("A >= 0x500"), &test("A < 0x300"), true);
        check(&test("A(3) == 1"), &a.clone().negated(), false);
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
        let names: Vec<_> = (0..40).map(|n| defined(&format!("A{n}"))).collect();
        let all = Condition::all(names.clone());
        let any = Condition::any(names.into_iter().map(Condition::negated));
        // They are opposite, but there are too many cases.
        assert!(!are_opposite(&all, &any));
    }
}
