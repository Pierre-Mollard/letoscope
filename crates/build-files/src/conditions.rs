//! The conditions under which something is there, for all the configurations at once.
//!
//! A configuration gives a value to each unknown: an option of the project such as `BUILD_TLS`,
//! what `$(shell uname -s)` prints, or what `./configure` writes in place of `@CC@`.
//!
//! A condition is a decision tree: it looks at one unknown, and each of its values leads to another
//! tree, the last case being "any other value". The same tree is only stored once, and the unknowns
//! are always looked at in the same order, so two equal conditions have the same number.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::hash::{HashMap, HashSet, NameHasher};

/// What gives more to a file isn't in the project, or isn't known.
pub(crate) const NOT_KNOWN: &str = "what adds it is not known";

/// Only the start of a long command is shown.
const MOST_SHOWN: usize = 80;

/// How many nodes one operation can add. `A` is one of 60 optional words: with `A` at the end of the
/// tree, there would be one node for each group of words. Such a condition becomes a single unknown.
const MOST_NEW_NODES: usize = 20_000;

/// How many nodes one line of a Makefile can add. After that, each operation can only add a few: a line with 80 options
/// asks for thousands of operations, and each one would take the most.
const MOST_IN_LINE: usize = 200_000;
const MOST_NEW_AFTER: usize = 200;

/// How many operations one line of a Makefile can ask for. They can all be small ones: a command with 3,000 optional
/// words, each compared with hundreds of others.
const MOST_ASKED: usize = 5_000_000;

/// With more nodes than this, a line can add fewer of them. They take about 2 GB.
const MANY_NODES: usize = 10_000_000;
const MOST_IN_LINE_AFTER: usize = 5_000;

/// The longest condition that is written with all its tests.
const MOST_WRITTEN: usize = 1000;

/// How many options are shown for a longer one.
const MOST_NAMES: usize = 5;

/// The number of a condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct When(u32);

impl When {
    pub const NEVER: Self = Self(0);
    pub const ALWAYS: Self = Self(1);
}

/// The number of an unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct UnknownId(pub u32);

/// The number of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ValueId(u32);

/// An option that nobody gives. `$(A)` is then empty, but `A ?= b` can tell the difference.
const UNSET: ValueId = ValueId(0);
const EMPTY: ValueId = ValueId(1);
/// For a test.
const TRUE: ValueId = ValueId(2);

/// Something whose value is not in the project.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Unknown {
    /// An option of the project, such as `BUILD_TLS`: the user can choose its value.
    Option(Box<str>),
    /// What a command prints: `uname -s`.
    Shell(Box<str>),
    /// What `./configure` writes: `CC` for `@CC@`.
    Configure(Box<str>),
    /// Something that is true or false.
    Test(Box<Test>),
    /// Any other text, such as the result of a function on an unknown.
    Text(Box<str>),
}

/// A question about something that is not known.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Test {
    /// The first text contains the second one.
    Contains(Partial, Partial),
    /// The first text has the form of the second one, where `%` is any text.
    Like(Partial, Partial),
    Same(Partial, Partial),
    /// The value is one of those that mean "yes" for CMake: `ON`, `1`, `TRUE`... The second part says it when
    /// nobody gives a value.
    On(Unknown, bool),
    /// A line that is not understood.
    Other(Box<str>),
}

/// A text that is only known in part: `lib$(NAME).a`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Partial(pub Vec<PartialPart>);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PartialPart {
    Known(Box<str>),
    Unknown(Unknown),
}

/// Gives the text of an unknown in one configuration.
pub trait Configuration {
    /// Whether the text of an unknown is known, or can still be anything.
    fn is_known(&self, _: &Unknown) -> bool {
        true
    }
    /// `None` when nobody gives this option.
    fn option(&self, name: &str) -> Option<String>;
    /// What a command prints.
    fn shell(&self, command: &str) -> String;
    /// What `./configure` writes for `@NAME@`.
    fn configure(&self, name: &str) -> String;
    /// The variables of the command line, `make NAME=value`: they replace those of the Makefiles.
    fn command_line(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

impl fmt::Display for Unknown {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Option(name) => write!(f, "$({name})"),
            Self::Shell(command) => write!(f, "$(shell {command})"),
            Self::Configure(name) => write!(f, "@{name}@"),
            Self::Test(test) => write!(f, "{test}"),
            Self::Text(text) => f.write_str(text),
        }
    }
}

impl Unknown {
    /// Why a file can have more folders and macros than those that are known: `./configure` gives them, or a target that no
    /// file of the project defines.
    pub fn is_incomplete(&self) -> bool {
        match self {
            Self::Configure(_) => true,
            Self::Text(text) => **text == *NOT_KNOWN,
            _ => false,
        }
    }

    /// The same in a condition: `BUILD_TLS = yes`.
    fn name(&self) -> String {
        match self {
            Self::Option(name) => name.to_string(),
            Self::Shell(command) => match command.char_indices().nth(MOST_SHOWN) {
                Some((end, _)) => format!("`{}...`", &command[..end]),
                None => format!("`{command}`"),
            },
            other => other.to_string(),
        }
    }

    /// Its text in one configuration. An option that nobody gives has no text. An error when even a
    /// configuration doesn't say it.
    fn value(&self, configuration: &dyn Configuration) -> Result<Option<String>, Unclear> {
        let is_test = matches!(self, Self::Test(_));
        if !is_test && !configuration.is_known(self) {
            return Err(Unclear);
        }
        Ok(match self {
            Self::Option(name) => configuration.option(name),
            Self::Shell(command) => Some(configuration.shell(command)),
            Self::Configure(name) => Some(configuration.configure(name)),
            Self::Test(test) => {
                let is_true = match &**test {
                    Test::Contains(text, part) => text
                        .value(configuration)?
                        .contains(&part.value(configuration)?),
                    Test::Like(text, form) => {
                        let (text, form) = (text.value(configuration)?, form.value(configuration)?);
                        let (start, end) = form.split_once('%').unwrap_or((&form, ""));
                        let rest = text.strip_prefix(start);
                        rest.is_some_and(|rest| rest.ends_with(end))
                    }
                    Test::Same(one, other) => {
                        one.value(configuration)?.trim() == other.value(configuration)?.trim()
                    }
                    Test::On(unknown, usual) => match unknown.value(configuration)? {
                        Some(text) => is_on(&text),
                        None => *usual,
                    },
                    Test::Other(_) => return Err(Unclear),
                };
                is_true.then(String::new)
            }
            Self::Text(_) => return Err(Unclear),
        })
    }
}

/// What `if(NAME)` of CMake thinks of a value.
pub(crate) fn is_on(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    let is_off = matches!(
        &*upper,
        "" | "0" | "OFF" | "NO" | "FALSE" | "N" | "IGNORE" | "NOTFOUND"
    );
    !is_off && !upper.ends_with("-NOTFOUND")
}

/// Even a configuration doesn't say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unclear;

impl Partial {
    fn value(&self, configuration: &dyn Configuration) -> Result<String, Unclear> {
        let mut found = String::new();
        for part in &self.0 {
            match part {
                PartialPart::Known(text) => found += text,
                PartialPart::Unknown(one) => {
                    found += &one.value(configuration)?.unwrap_or_default();
                }
            }
        }
        Ok(found)
    }
}

impl fmt::Display for Partial {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for part in &self.0 {
            match part {
                PartialPart::Known(text) => f.write_str(text)?,
                PartialPart::Unknown(one) => write!(f, "{one}")?,
            }
        }
        Ok(())
    }
}

impl fmt::Display for Test {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        // `CC contains gcc`
        let name = |text: &Partial| match &text.0[..] {
            [PartialPart::Unknown(one)] => one.name(),
            _ => text.to_string(),
        };
        match self {
            Self::Contains(text, part) => write!(f, "{} contains {part}", name(text)),
            Self::Like(text, form) => write!(f, "{} is like {form}", name(text)),
            Self::Same(one, other) => write!(f, "{} = {}", name(one), name(other)),
            Self::On(unknown, _) => write!(f, "{} is on", unknown.name()),
            Self::Other(text) => f.write_str(text),
        }
    }
}

/// When something is there. This is the readable form of a condition. Thousands of files can have the same one, so a
/// copy shares its parts.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Condition {
    Always,
    Never,
    /// The unknown has this value. An empty value is also the one of an option that nobody gives.
    Is(Unknown, Box<str>),
    /// Somebody gives a value to this option, even an empty one.
    IsSet(Unknown),
    /// For [`Unknown::Test`].
    True(Unknown),
    Not(Arc<Condition>),
    All(Arc<[Condition]>),
    Any(Arc<[Condition]>),
}

#[derive(Clone, Copy, Debug)]
struct Node<'c> {
    unknown: UnknownId,
    /// In order, without those that are like `other`.
    cases: &'c [(ValueId, When)],
    other: When,
}

/// A node, in the table of all of them.
struct Stored {
    unknown: UnknownId,
    other: When,
    /// Where its cases end. They start at the end of those of the node before.
    end: u32,
    uses: Uses,
}

/// The unknowns that a condition looks at. Several of them can share a bit: two conditions without any
/// common bit have no common unknown, but the opposite is not always true.
#[derive(Clone, Copy, Debug, Default)]
struct Uses([u64; 4]);

impl Uses {
    fn one(unknown: UnknownId) -> Self {
        let mut bits = [0; 4];
        bits[unknown.0 as usize / 64 % 4] = 1 << (unknown.0 % 64);
        Self(bits)
    }

    fn add(&mut self, other: Self) {
        for (bits, other) in self.0.iter_mut().zip(other.0) {
            *bits |= other;
        }
    }

    fn are_apart(self, other: Self) -> bool {
        let common = self.0.iter().zip(other.0);
        common.fold(0, |all, (one, other)| all | one & other) == 0
    }
}

/// All the nodes. There can be millions of them, so they don't have their own memory.
struct Nodes {
    list: Vec<Stored>,
    cases: Vec<(ValueId, When)>,
}

impl Nodes {
    #[inline]
    fn get(&self, when: When) -> Node<'_> {
        let at = when.0 as usize;
        let Stored {
            unknown,
            other,
            end,
            ..
        } = self.list[at];
        let start = at.checked_sub(1).map_or(0, |before| self.list[before].end);
        Node {
            unknown,
            cases: &self.cases[start as usize..end as usize],
            other,
        }
    }

    fn len(&self) -> usize {
        self.list.len()
    }

    fn push(&mut self, node: Node) -> When {
        let number = When(self.list.len() as u32);
        let mut uses = Uses::one(node.unknown);
        uses.add(self.uses(node.other));
        for (_, then) in node.cases {
            uses.add(self.uses(*then));
        }
        self.cases.extend_from_slice(node.cases);
        self.list.push(Stored {
            unknown: node.unknown,
            other: node.other,
            end: u32::try_from(self.cases.len()).expect("the memory is full before"),
            uses,
        });
        number
    }

    fn uses(&self, when: When) -> Uses {
        self.list[when.0 as usize].uses
    }
}

/// The values that an unknown can still have.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Allowed {
    Only(BTreeSet<ValueId>),
    Not(BTreeSet<ValueId>),
}

pub(crate) type Values = HashMap<UnknownId, Allowed>;

impl Allowed {
    fn has(&self, value: ValueId) -> bool {
        match self {
            Self::Only(values) => values.contains(&value),
            Self::Not(values) => !values.contains(&value),
        }
    }

    fn is_any(&self) -> bool {
        matches!(self, Self::Not(values) if values.is_empty())
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Self::Only(values) if values.is_empty())
    }

    /// The only value that is left.
    fn only(&self) -> Option<ValueId> {
        match self {
            Self::Only(values) if values.len() == 1 => values.first().copied(),
            _ => None,
        }
    }

    /// Whether a value is in both.
    pub fn can_be(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Only(values), other) | (other, Self::Only(values)) => {
                values.iter().any(|value| other.has(*value))
            }
            (Self::Not(_), Self::Not(_)) => true,
        }
    }

    pub fn and(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Only(values), other) | (other, Self::Only(values)) => {
                let values = values.iter().copied();
                Self::Only(values.filter(|value| other.has(*value)).collect())
            }
            (Self::Not(one), Self::Not(other)) => Self::Not(one | other),
        }
    }

    fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::Only(one), Self::Only(other)) => Self::Only(&one | &other),
            (Self::Only(only), Self::Not(not)) | (Self::Not(not), Self::Only(only)) => {
                Self::Not(&not - &only)
            }
            (Self::Not(one), Self::Not(other)) => Self::Not(&one & &other),
        }
    }
}

/// The answers about two conditions.
struct Answers {
    all: HashMap<u64, When>,
    /// The last ones. The same questions come back for each command, and the whole table is too big for the
    /// cache of the processor.
    last: Box<[(u64, When)]>,
}

impl Default for Answers {
    fn default() -> Self {
        Self {
            all: HashMap::default(),
            // Nobody asks about two conditions that are never true.
            last: vec![(0, When::NEVER); 1 << Self::BITS].into(),
        }
    }
}

impl Answers {
    const BITS: u32 = 16;

    fn key(one: When, other: When) -> u64 {
        u64::from(one.0) << 32 | u64::from(other.0)
    }

    fn place(key: u64) -> usize {
        (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (u64::BITS - Self::BITS)) as usize
    }

    #[inline]
    fn get(&mut self, one: When, other: When) -> Option<When> {
        let key = Self::key(one, other);
        let last = &mut self.last[Self::place(key)];
        if last.0 == key {
            return Some(last.1);
        }
        let found = *self.all.get(&key)?;
        *last = (key, found);
        Some(found)
    }

    fn insert(&mut self, one: When, other: When, found: When) {
        let key = Self::key(one, other);
        self.last[Self::place(key)] = (key, found);
        self.all.insert(key, found);
    }
}

/// All the conditions.
pub(crate) struct Conditions<'c> {
    /// An unknown that always has a text, such as the folder of the project.
    pub filled: Option<UnknownId>,
    /// When only one configuration is read, nothing is unknown.
    configuration: Option<&'c dyn Configuration>,
    nodes: Nodes,
    /// The number of each node, from its hash, or from the next one that is free.
    numbers: HashMap<u64, When>,
    unknowns: Vec<Unknown>,
    unknown_ids: HashMap<Unknown, UnknownId>,
    values: Vec<Box<str>>,
    value_ids: HashMap<Box<str>, ValueId>,
    both: Answers,
    /// The opposite of each node, or `NEVER` when nobody asked for it.
    opposites: Vec<When>,
    simplified: Answers,
    /// How long each condition is once it is written.
    lengths: RefCell<HashMap<When, usize>>,
    /// The cases of the nodes that are being made, one after the other.
    cases: Vec<(ValueId, When)>,
    /// How many conditions became a single unknown.
    too_long: usize,
    /// How many nodes there were when the line of a Makefile that is read started.
    line_start: Option<usize>,
    /// How many operations this line asked for.
    asked: usize,
}

/// The one that is there the most, and the last one of those.
fn most_common(all: &[When]) -> When {
    let count = |one: &When| all.iter().filter(|other| *other == one).count();
    let best = all.iter().max_by_key(|one| count(one));
    best.copied().unwrap_or(When::NEVER)
}

impl<'c> Conditions<'c> {
    pub fn new(configuration: Option<&'c dyn Configuration>) -> Self {
        // The first two are never read: they are the end of the trees.
        let end = |other| Stored {
            unknown: UnknownId(u32::MAX),
            other,
            end: 0,
            uses: Uses::default(),
        };
        let mut conditions = Self {
            filled: None,
            configuration,
            nodes: Nodes {
                list: vec![end(When::NEVER), end(When::ALWAYS)],
                cases: Vec::new(),
            },
            numbers: HashMap::default(),
            unknowns: Vec::new(),
            unknown_ids: HashMap::default(),
            // Neither can be the text of a value: it never has a zero byte.
            values: vec!["\0unset".into()],
            value_ids: HashMap::default(),
            both: Answers::default(),
            opposites: vec![When::NEVER; 2],
            simplified: Answers::default(),
            lengths: RefCell::default(),
            cases: Vec::new(),
            too_long: 0,
            line_start: None,
            asked: 0,
        };
        assert_eq!(conditions.value(""), EMPTY);
        assert_eq!(conditions.value("\0true"), TRUE);
        conditions
    }

    /// Other conditions, where the unknowns have the same numbers: a text with some of them is right in both.
    pub fn with_same_names(&self) -> Self {
        let mut other = Self::new(self.configuration);
        other.add_names_of(self);
        other
    }

    /// Adds the unknowns that only the other ones know, when these ones have found nothing since [`Self::with_same_names`].
    pub fn add_names_of(&mut self, other: &Self) {
        for unknown in &other.unknowns[self.unknowns.len()..] {
            self.unknown(unknown.clone());
        }
    }

    pub fn unknown(&mut self, unknown: Unknown) -> UnknownId {
        if let Some(&known) = self.unknown_ids.get(&unknown) {
            return known;
        }
        let id = UnknownId(self.unknowns.len() as u32);
        self.unknowns.push(unknown.clone());
        self.unknown_ids.insert(unknown, id);
        id
    }

    /// Those that say whether a file is there, when its name is not known: `$(wildcard $(A)/b)`.
    pub fn tests_of_files(&self) -> Vec<UnknownId> {
        let is_file = |unknown: &Unknown| matches!(unknown, Unknown::Text(text) if text.starts_with("$(wildcard "));
        let numbers = (0..).zip(&self.unknowns);
        let files = numbers.filter(|(_, unknown)| is_file(unknown));
        files.map(|(number, _)| UnknownId(number)).collect()
    }

    pub fn get(&self, id: UnknownId) -> &Unknown {
        &self.unknowns[id.0 as usize]
    }

    fn value(&mut self, text: &str) -> ValueId {
        if let Some(&known) = self.value_ids.get(text) {
            return known;
        }
        let id = ValueId(self.values.len() as u32);
        self.values.push(text.into());
        self.value_ids.insert(text.into(), id);
        id
    }

    pub fn configuration(&self) -> Option<&'c dyn Configuration> {
        self.configuration
    }

    /// The value of an unknown, when only one configuration is read.
    pub fn fixed(&self, id: UnknownId) -> Option<String> {
        let value = self.get(id).value(self.configuration?).ok()?;
        Some(value.unwrap_or_default())
    }

    /// Whether the text of an unknown is exactly this one.
    pub fn is(&mut self, unknown: UnknownId, text: &str) -> When {
        if text.is_empty() {
            return self.is_empty(unknown);
        }
        let value = self.value(text);
        self.node(unknown, vec![(value, When::ALWAYS)], When::NEVER)
    }

    pub fn is_empty(&mut self, unknown: UnknownId) -> When {
        if self.filled == Some(unknown) {
            return When::NEVER;
        }
        let cases = vec![(UNSET, When::ALWAYS), (EMPTY, When::ALWAYS)];
        self.node(unknown, cases, When::NEVER)
    }

    /// Whether somebody gives this option.
    pub fn is_set(&mut self, option: UnknownId) -> When {
        if let Some(configuration) = self.configuration
            && let Ok(value) = self.get(option).value(configuration)
        {
            return if value.is_some() {
                When::ALWAYS
            } else {
                When::NEVER
            };
        }
        self.node(option, vec![(UNSET, When::NEVER)], When::ALWAYS)
    }

    /// Whether an option of CMake is on. `usual` is what it is when nobody gives it.
    pub fn is_on(&mut self, option: UnknownId, usual: bool) -> When {
        let unknown = self.get(option).clone();
        if let Some(configuration) = self.configuration
            && let Ok(value) = unknown.value(configuration)
        {
            let is_on = value.map_or(usual, |text| is_on(&text));
            return if is_on { When::ALWAYS } else { When::NEVER };
        }
        self.test(Test::On(unknown, usual))
    }

    /// How much the conditions take.
    pub fn size(&self) -> usize {
        self.nodes.len()
    }

    pub fn test(&mut self, test: Test) -> When {
        let id = self.unknown(Unknown::Test(test.into()));
        self.node(id, vec![(TRUE, When::ALWAYS)], When::NEVER)
    }

    fn node(&mut self, unknown: UnknownId, mut cases: Vec<(ValueId, When)>, other: When) -> When {
        cases.sort_by_key(|(value, _)| *value);
        let start = self.cases.len();
        self.cases.append(&mut cases);
        self.node_from(unknown, start, other)
    }

    /// The node with the last cases of `self.cases`, which are in order, and removes them from there.
    fn node_from(&mut self, unknown: UnknownId, start: usize, other: When) -> When {
        let mut end = start;
        for at in start..self.cases.len() {
            if self.cases[at].1 != other {
                self.cases.swap(at, end);
                end += 1;
            }
        }
        self.cases.truncate(end);
        let cases = &self.cases[start..];
        if cases.is_empty() {
            return other;
        }
        let mut hasher = NameHasher::default();
        (unknown, cases, other).hash(&mut hasher);
        let mut hash = hasher.finish();
        while let Some(&known) = self.numbers.get(&hash) {
            let node = self.nodes.get(known);
            if node.unknown == unknown && node.other == other && *node.cases == *cases {
                self.cases.truncate(start);
                return known;
            }
            hash = hash.wrapping_add(1);
        }
        let number = self.nodes.push(Node {
            unknown,
            cases,
            other,
        });
        self.opposites.push(When::NEVER);
        self.numbers.insert(hash, number);
        self.cases.truncate(start);
        number
    }

    /// Whether a condition can be true in one configuration: what nobody knows can have any value.
    pub fn can_hold(&self, when: When, configuration: &dyn Configuration) -> bool {
        let mut seen: HashSet<When> = HashSet::default();
        let mut left = vec![when];
        while let Some(when) = left.pop() {
            if when == When::ALWAYS {
                return true;
            }
            if when == When::NEVER || !seen.insert(when) {
                continue;
            }
            let node = self.at(when);
            let unknown = self.get(node.unknown);
            let Ok(value) = unknown.value(configuration) else {
                left.push(node.other);
                left.extend(node.cases.iter().map(|(_, then)| *then));
                continue;
            };
            let value = match (unknown, value) {
                (_, None) => Some(UNSET),
                (Unknown::Test(_), _) => Some(TRUE),
                (_, Some(text)) => self.value_ids.get(&*text).copied(),
            };
            left.push(self.then(when, node.unknown, value));
        }
        false
    }

    /// What a condition says of the values, when some are already limited: only what changes. `None` when it
    /// can't be true. A tree is only read once, whatever its number of paths is.
    pub fn narrow(&self, when: When, known: &Values) -> Option<Vec<(UnknownId, Allowed)>> {
        // The usual case: the values that are known already lead to an end.
        let mut when = when;
        while !matches!(when, When::ALWAYS | When::NEVER) {
            let node = self.at(when);
            let Some(value) = known.get(&node.unknown).and_then(Allowed::only) else {
                break;
            };
            when = self.then(when, node.unknown, Some(value));
        }
        match when {
            When::ALWAYS => return Some(Vec::new()),
            When::NEVER => return None,
            _ => {}
        }
        let mut can = HashMap::from_iter([(When::ALWAYS, true), (When::NEVER, false)]);
        if !self.can_be(when, known, &mut can) {
            return None;
        }
        let possible = can.iter().filter(|(_, can)| **can);
        let mut order: Vec<_> = possible
            .filter(|(when, _)| **when != When::ALWAYS)
            .map(|(when, _)| (self.at(*when).unknown, *when))
            .collect();
        order.sort_unstable();
        // Only the nodes that a path from the first one reaches.
        let mut seen: HashSet<When> = HashSet::from_iter([when]);
        let mut changed = Vec::new();
        // The last unknown that a step from an earlier one leads to: those between can have any value.
        let mut reached = UnknownId(0);
        let mut left = &order[..];
        while let Some(&(unknown, _)) = left.first() {
            let count = left.partition_point(|(other, _)| *other == unknown);
            let (nodes, others) = left.split_at(count);
            left = others;
            let before = known.get(&unknown);
            let mut is_limited = reached <= unknown;
            let mut allowed: Option<Allowed> = None;
            for &(_, when) in nodes {
                if !seen.contains(&when) {
                    continue;
                }
                let node = self.at(when);
                let mut is_whole = true;
                for then in self.next(node, before) {
                    if !can[&then] {
                        is_whole = false;
                        continue;
                    }
                    seen.insert(then);
                    reached = reached.max(match then {
                        When::ALWAYS => UnknownId(u32::MAX),
                        then => self.at(then).unknown,
                    });
                }
                is_limited &= !is_whole;
                if is_limited {
                    let ways = self.ways(node, before).into_iter();
                    for (value, _) in ways.filter(|(_, then)| can[then]) {
                        allowed = Some(match allowed {
                            Some(allowed) => allowed.or(value),
                            None => value,
                        });
                    }
                }
            }
            changed.extend(
                allowed
                    .filter(|allowed| is_limited && before != Some(allowed) && !allowed.is_any())
                    .map(|allowed| (unknown, allowed)),
            );
        }
        Some(changed)
    }

    /// Where the ways out of a node lead: the same as `ways`.
    fn next<'n>(
        &self,
        node: Node<'n>,
        known: Option<&'n Allowed>,
    ) -> impl Iterator<Item = When> + use<'n, 'c> {
        let is_known = move |value| known.is_none_or(|known| known.has(value));
        let cases = node.cases.iter();
        let cases = cases.filter(move |(value, _)| is_known(*value));
        let has_others = match known {
            Some(Allowed::Only(values)) => {
                let is_case = |value| node.cases.binary_search_by_key(value, |(case, _)| *case);
                values.iter().any(|value| is_case(value).is_err())
            }
            _ => true,
        };
        cases
            .map(|(_, then)| *then)
            .chain(has_others.then_some(node.other))
    }

    fn can_be(&self, when: When, known: &Values, can: &mut HashMap<When, bool>) -> bool {
        if let Some(&found) = can.get(&when) {
            return found;
        }
        let node = self.at(when);
        let mut found = false;
        for then in self.next(node, known.get(&node.unknown)) {
            // All of them: `narrow` reads the answers.
            found |= self.can_be(then, known, can);
        }
        can.insert(when, found);
        found
    }

    /// The ways out of a node that the known values leave, with the values of each one.
    fn ways(&self, node: Node, known: Option<&Allowed>) -> Vec<(Allowed, When)> {
        let mut ways = Vec::with_capacity(node.cases.len() + 1);
        for &(value, then) in node.cases {
            if known.is_none_or(|known| known.has(value)) {
                ways.push((Allowed::Only(BTreeSet::from([value])), then));
            }
        }
        let others = Allowed::Not(node.cases.iter().map(|(value, _)| *value).collect());
        let others = match known {
            Some(known) => known.and(&others),
            None => others,
        };
        if others != Allowed::Only(BTreeSet::new()) {
            ways.push((others, node.other));
        }
        ways
    }

    /// The first unknown of a condition that still has several ways to make it true, with each one.
    pub fn split(&self, when: When, known: &Values) -> Option<(UnknownId, Vec<Allowed>)> {
        let mut can = HashMap::from_iter([(When::ALWAYS, true), (When::NEVER, false)]);
        self.can_be(when, known, &mut can);
        let mut now = when;
        while !matches!(now, When::ALWAYS | When::NEVER) {
            let node = self.at(now);
            let mut ways = self.ways(node, known.get(&node.unknown));
            ways.retain(|(_, then)| can[then]);
            match &ways[..] {
                [] => return None,
                [(_, only)] => now = *only,
                _ => {
                    // `y` and `m` often lead to the same.
                    let mut groups: Vec<(Allowed, When)> = Vec::new();
                    for (value, then) in ways {
                        match groups.iter_mut().find(|(_, other)| *other == then) {
                            Some((known, _)) => {
                                let before =
                                    std::mem::replace(known, Allowed::Not(BTreeSet::new()));
                                *known = before.or(value);
                            }
                            None => groups.push((value, then)),
                        }
                    }
                    if let [(_, only)] = &groups[..] {
                        now = *only;
                        continue;
                    }
                    let ways = groups.into_iter().map(|(value, _)| value);
                    return Some((node.unknown, ways.collect()));
                }
            }
        }
        None
    }

    /// The text of the only value that is left.
    pub fn text_of(&self, allowed: &Allowed) -> Option<&str> {
        Some(&*self.values[allowed.only()?.0 as usize])
    }

    #[inline]
    fn at(&self, when: When) -> Node<'_> {
        self.nodes.get(when)
    }

    /// What is left of a condition when an unknown has a value, or another one than those of the
    /// cases. The unknown must not be after the first one of the condition.
    fn then(&self, when: When, unknown: UnknownId, value: Option<ValueId>) -> When {
        let node = self.at(when);
        if node.unknown != unknown {
            return when;
        }
        let Some(value) = value else {
            return node.other;
        };
        let found = node.cases.binary_search_by_key(&value, |(value, _)| *value);
        found.map_or(node.other, |at| node.cases[at].1)
    }

    /// The first unknown that one of two conditions looks at, and its values.
    fn first(&self, one: When, other: When) -> (UnknownId, Vec<ValueId>) {
        let (one, other) = (self.at(one), self.at(other));
        let unknown = one.unknown.min(other.unknown);
        let nodes = [one, other].into_iter();
        let cases = nodes.filter(|node| node.unknown == unknown);
        let values = cases.flat_map(|node| node.cases.iter().map(|(value, _)| *value));
        let mut values: Vec<_> = values.collect();
        values.sort();
        values.dedup();
        (unknown, values)
    }

    /// What comes next is another line of a Makefile.
    pub fn start_line(&mut self) {
        self.line_start = Some(self.nodes.len());
        self.asked = 0;
    }

    /// The Makefiles are read: nothing limits the rest.
    pub fn end_lines(&mut self) {
        self.line_start = None;
    }

    /// Whether the line of a Makefile takes too much time.
    pub fn is_line_too_long(&self) -> bool {
        self.line_start.is_some() && self.asked > MOST_ASKED
    }

    /// Whether the conditions take too much to read more Makefiles.
    pub fn are_many(&self) -> bool {
        self.nodes.len() > MANY_NODES
    }

    /// How many nodes the next operation can add.
    fn most_new(&self) -> usize {
        let most = match self.are_many() {
            true => MOST_IN_LINE_AFTER,
            false => MOST_IN_LINE,
        };
        match self.line_start {
            Some(start) if self.nodes.len() - start > most => MOST_NEW_AFTER,
            _ => MOST_NEW_NODES,
        }
    }

    pub fn and(&mut self, one: When, other: When) -> When {
        match (one, other) {
            (When::NEVER, _) | (_, When::NEVER) => return When::NEVER,
            (When::ALWAYS, when) | (when, When::ALWAYS) => return when,
            _ if one == other => return one,
            _ => {}
        }
        self.asked += 1;
        let most = self.nodes.len() + self.most_new();
        self.and_until(one, other, most).unwrap_or_else(|| {
            self.too_long += 1;
            let name = format!("a condition that is too long ({})", self.too_long);
            let found = self.test(Test::Other(name.into()));
            self.both.insert(one.min(other), one.max(other), found);
            found
        })
    }

    /// `None` when there are more nodes than `most`.
    fn and_until(&mut self, one: When, other: When, most: usize) -> Option<When> {
        match (one, other) {
            (When::NEVER, _) | (_, When::NEVER) => return Some(When::NEVER),
            (When::ALWAYS, when) | (when, When::ALWAYS) => return Some(when),
            _ if one == other => return Some(one),
            _ => {}
        }
        let (one, other) = (one.min(other), one.max(other));
        if let Some(known) = self.both.get(one, other) {
            return Some(known);
        }
        if self.nodes.len() > most {
            return None;
        }
        let unknown = self.at(one).unknown.min(self.at(other).unknown);
        let start = self.cases.len();
        // The cases of both are in order: where the reading of each one is.
        let mut places = (0, 0);
        loop {
            let (left, right) = (
                self.case(one, unknown, places.0),
                self.case(other, unknown, places.1),
            );
            let value = match (left, right) {
                (None, None) => break,
                (Some((value, _)), None) | (None, Some((value, _))) => value,
                (Some((left, _)), Some((right, _))) => left.min(right),
            };
            let then = |when, case: Option<(ValueId, When)>, place: &mut usize| match case {
                Some((other, then)) if other == value => {
                    *place += 1;
                    then
                }
                _ => self.then(when, unknown, None),
            };
            let left = then(one, left, &mut places.0);
            let right = then(other, right, &mut places.1);
            let Some(both) = self.and_until(left, right, most) else {
                self.cases.truncate(start);
                return None;
            };
            self.cases.push((value, both));
        }
        let left = self.then(one, unknown, None);
        let right = self.then(other, unknown, None);
        let Some(left) = self.and_until(left, right, most) else {
            self.cases.truncate(start);
            return None;
        };
        let found = self.node_from(unknown, start, left);
        self.both.insert(one, other, found);
        Some(found)
    }

    /// A case of a condition, when it starts with this unknown.
    fn case(&self, when: When, unknown: UnknownId, at: usize) -> Option<(ValueId, When)> {
        let node = self.at(when);
        let cases = (node.unknown == unknown).then_some(node.cases)?;
        cases.get(at).copied()
    }

    pub fn not(&mut self, when: When) -> When {
        match when {
            When::NEVER => return When::ALWAYS,
            When::ALWAYS => return When::NEVER,
            _ => {}
        }
        let known = self.opposites[when.0 as usize];
        if known != When::NEVER {
            return known;
        }
        let Node { unknown, other, .. } = self.at(when);
        let start = self.cases.len();
        let mut at = 0;
        while let Some((value, then)) = self.case(when, unknown, at) {
            let then = self.not(then);
            self.cases.push((value, then));
            at += 1;
        }
        let other = self.not(other);
        let found = self.node_from(unknown, start, other);
        self.opposites[when.0 as usize] = found;
        self.opposites[found.0 as usize] = when;
        found
    }

    pub fn or(&mut self, one: When, other: When) -> When {
        match (one, other) {
            (When::ALWAYS, _) | (_, When::ALWAYS) => return When::ALWAYS,
            (When::NEVER, when) | (when, When::NEVER) => return when,
            _ if one == other => return one,
            _ => {}
        }
        let (one, other) = (self.not(one), self.not(other));
        let neither = self.and(one, other);
        self.not(neither)
    }

    /// `one`, but not `other`.
    pub fn without(&mut self, one: When, other: When) -> When {
        let other = self.not(other);
        self.and(one, other)
    }

    /// Whether two conditions have no common unknown. What one says is then never known from the other.
    fn are_apart(&self, one: When, other: When) -> bool {
        self.nodes.uses(one).are_apart(self.nodes.uses(other))
    }

    /// Whether two conditions are never true in the same configuration.
    pub fn are_never_both(&mut self, one: When, other: When) -> bool {
        if one == When::NEVER || other == When::NEVER {
            return true;
        }
        !self.are_apart(one, other) && self.and(one, other) == When::NEVER
    }

    /// The simplest condition that says when both are true, for who knows that `known` is: it is the same as
    /// `simplify(and(when, known), known)`.
    pub fn inside(&mut self, when: When, known: When) -> When {
        if known == When::NEVER {
            return When::NEVER;
        }
        if self.are_apart(when, known) {
            return when;
        }
        let both = self.and(when, known);
        self.simplify(both, known)
    }

    /// The simplest condition that is the same as `when` in the configurations of `known`: what it
    /// says of the others doesn't matter.
    pub fn simplify(&mut self, when: When, known: When) -> When {
        if known == When::NEVER || self.are_apart(when, known) {
            return when;
        }
        if let Some(found) = self.simplified.get(when, known) {
            return found;
        }
        let found = self.simplify_new(when, known);
        self.simplified.insert(when, known, found);
        found
    }

    fn simplify_new(&mut self, when: When, known: When) -> When {
        if self.without(known, when) == When::NEVER {
            return When::ALWAYS;
        }
        if self.and(when, known) == When::NEVER {
            return When::NEVER;
        }
        let around = self.at(known);
        if around.unknown < self.at(when).unknown {
            // The condition says nothing of this unknown: any of its values will do.
            let cases = around.cases.iter().map(|(_, then)| *then);
            let (cases, other): (Vec<_>, _) = (cases.collect(), around.other);
            let any = cases.into_iter();
            let any = any.fold(other, |any, then| self.or(any, then));
            self.simplify(when, any)
        } else {
            let (unknown, values) = self.first(when, known);
            // What is known and what is wanted for each value, the others at the end.
            let values = values.into_iter().map(Some).chain([None]);
            let parts = values.map(|value| {
                let known = self.then(known, unknown, value);
                (value, known, self.then(when, unknown, value))
            });
            // The cases that never happen say nothing.
            let parts: Vec<_> = parts
                .filter(|(_, known, _)| *known != When::NEVER)
                .collect();
            let simple = |all: &mut Self| -> Vec<_> {
                let simple = parts
                    .iter()
                    .map(|&(_, known, when)| all.simplify(when, known));
                simple.collect()
            };
            let simple = simple(self);
            // Maybe one of them is also right for the others: the unknown then doesn't matter.
            let is_right = |all: &mut Self, found: When, known: When, when: When| {
                all.and(found, known) == all.and(when, known)
            };
            let mut same = simple.iter().chain(parts.iter().map(|(_, _, when)| when));
            let same = same.find(|found| {
                let mut parts = parts.iter();
                parts.all(|&(_, known, when)| is_right(self, **found, known, when))
            });
            if let Some(&same) = same {
                same
            } else {
                // Without other values, the shortest is to only name those that are not like most of them.
                let other = match parts.last() {
                    Some((None, ..)) => simple[simple.len() - 1],
                    _ => most_common(&simple),
                };
                let mut cases = Vec::with_capacity(parts.len());
                for (&(value, known, when), simple) in parts.iter().zip(simple) {
                    if let Some(value) = value
                        && !is_right(self, other, known, when)
                    {
                        cases.push((value, simple));
                    }
                }
                self.node(unknown, cases, other)
            }
        }
    }

    /// The readable form of a condition. A very long one, which nobody can read, only says what it depends on.
    pub fn describe(&self, when: When) -> Condition {
        match self.length(when) > MOST_WRITTEN {
            true => self.describe_names(when),
            false => self.describe_all(when),
        }
    }

    /// How many tests a condition has once it is written: the same one is there each time that something needs it.
    /// How many tests a condition has, once it is written.
    pub fn length(&self, when: When) -> usize {
        if matches!(when, When::ALWAYS | When::NEVER) {
            return 0;
        }
        if let Some(known) = self.lengths.borrow().get(&when) {
            return *known;
        }
        let node = self.at(when);
        let thens = node.cases.iter().map(|(_, then)| *then);
        let lengths = thens.chain([node.other]).map(|then| self.length(then));
        let length = lengths.fold(1, usize::saturating_add);
        self.lengths.borrow_mut().insert(when, length);
        length
    }

    fn describe_names(&self, when: When) -> Condition {
        let mut known = HashSet::default();
        let mut names = BTreeSet::new();
        let mut left = vec![when];
        while let Some(when) = left.pop() {
            if matches!(when, When::ALWAYS | When::NEVER) || !known.insert(when) {
                continue;
            }
            let node = self.at(when);
            names.insert(node.unknown);
            left.extend(node.cases.iter().map(|(_, then)| *then));
            left.push(node.other);
        }
        let count = names.len();
        let shown = names
            .iter()
            .take(MOST_NAMES)
            .map(|name| self.get(*name).name());
        let shown = shown.collect::<Vec<_>>().join(", ");
        let rest = if count > MOST_NAMES { ", ..." } else { "" };
        let text = format!("{count} options and tests allow it: {shown}{rest}");
        Condition::True(Unknown::Test(Test::Other(text.into()).into()))
    }

    fn describe_all(&self, when: When) -> Condition {
        match when {
            When::ALWAYS => return Condition::Always,
            When::NEVER => return Condition::Never,
            _ => {}
        }
        if let Some(found) = self.describe_same(when) {
            return found;
        }
        let node = self.at(when);
        // `A = 1 or A = 2` lead to the same.
        let mut thens: Vec<When> = Vec::new();
        for (_, then) in node.cases {
            if !thens.contains(then) {
                thens.push(*then);
            }
        }
        let has_value = |then: When| {
            let same = node.cases.iter().filter(|(_, other)| *other == then);
            self.describe_values(node.unknown, same.map(|(value, _)| *value).collect())
        };
        let all = node.cases.iter().map(|(value, _)| *value).collect();
        let is_other = self.describe_values(node.unknown, all).negated();
        // `A = 1 or (A != 1 and A != 2 and b)`: `A != 1` says nothing.
        let left = node.cases.iter().filter(|(_, then)| *then != When::ALWAYS);
        let left = left.map(|(value, _)| *value).collect();
        let is_left = self.describe_values(node.unknown, left).negated();
        let other = self.describe_all(node.other);
        // `A = 1 or b` says the same as `A = 1 or (A != 1 and b)`.
        let is_simple = |then: &When| matches!(*then, When::ALWAYS | When::NEVER);
        if let [then] = thens[..]
            && (is_simple(&then) || is_simple(&node.other))
        {
            return match (then, node.other) {
                (When::ALWAYS, _) => Condition::any(vec![has_value(then), other]),
                (When::NEVER, _) => Condition::all(vec![is_other, other]),
                (_, When::ALWAYS) => Condition::any(vec![is_other, self.describe_all(then)]),
                _ => Condition::all(vec![has_value(then), self.describe_all(then)]),
            };
        }
        let cases = thens.into_iter();
        let cases =
            cases.map(|then| Condition::all(vec![has_value(then), self.describe_all(then)]));
        let mut parts: Vec<_> = cases.collect();
        parts.push(Condition::all(vec![is_left, other]));
        Condition::any(parts)
    }

    /// `(A = 1 or B = 1) and c`, when several unknowns in a row lead to the same condition. Written one
    /// after the other, each of them would repeat it.
    fn describe_same(&self, when: When) -> Option<Condition> {
        let mut parts = Vec::new();
        let mut same = None;
        let mut left = when;
        while !matches!(left, When::ALWAYS | When::NEVER) {
            let node = self.at(left);
            let then = node.cases.first()?.1;
            let is_same = node.cases.iter().all(|(_, other)| *other == then);
            if !is_same || same.is_some_and(|same| same != then) {
                break;
            }
            same = Some(then);
            let values = node.cases.iter().map(|(value, _)| *value);
            parts.push(self.describe_values(node.unknown, values.collect()));
            left = node.other;
        }
        let same = same.filter(|same| !matches!(*same, When::ALWAYS | When::NEVER))?;
        if parts.len() < 2 {
            return None;
        }
        let any = Condition::any(parts);
        let first = Condition::all(vec![any.clone(), self.describe_all(same)]);
        Some(match left {
            When::NEVER => first,
            _ => Condition::any(vec![
                first,
                Condition::all(vec![any.negated(), self.describe_all(left)]),
            ]),
        })
    }

    fn describe_values(&self, unknown: UnknownId, mut values: Vec<ValueId>) -> Condition {
        let name = self.get(unknown);
        if matches!(name, Unknown::Test(_)) {
            return Condition::True(name.clone());
        }
        let mut parts = Vec::new();
        if !(values.contains(&UNSET) && values.contains(&EMPTY)) && values.contains(&UNSET) {
            parts.push(Condition::IsSet(name.clone()).negated());
        }
        // `A is empty` is also true when nobody gives it.
        let is_option = matches!(name, Unknown::Option(_));
        if is_option && values.contains(&EMPTY) && !values.contains(&UNSET) {
            values.retain(|value| *value != EMPTY);
            let empty = Condition::Is(name.clone(), "".into());
            parts.push(Condition::all(vec![Condition::IsSet(name.clone()), empty]));
        }
        values.retain(|value| *value != UNSET);
        let texts = values.iter().map(|value| &self.values[value.0 as usize]);
        parts.extend(texts.map(|text| Condition::Is(name.clone(), text.clone())));
        Condition::any(parts)
    }
}

impl Condition {
    /// Whether it is true in one configuration.
    pub fn holds(&self, configuration: &dyn Configuration) -> Result<bool, Unclear> {
        Ok(match self {
            Self::Always => true,
            Self::Never => false,
            Self::Is(unknown, wanted) => {
                *unknown.value(configuration)?.unwrap_or_default() == **wanted
            }
            Self::IsSet(unknown) | Self::True(unknown) => unknown.value(configuration)?.is_some(),
            Self::Not(inner) => !inner.holds(configuration)?,
            Self::All(parts) => {
                let mut all = Ok(true);
                for part in parts.iter() {
                    match part.holds(configuration) {
                        Ok(true) => {}
                        Ok(false) => return Ok(false),
                        Err(unclear) => all = Err(unclear),
                    }
                }
                return all;
            }
            Self::Any(parts) => {
                let mut any = Ok(false);
                for part in parts.iter() {
                    match part.holds(configuration) {
                        Ok(true) => return Ok(true),
                        Ok(false) => {}
                        Err(unclear) => any = Err(unclear),
                    }
                }
                return any;
            }
        })
    }

    pub fn negated(self) -> Self {
        match self {
            Self::Always => Self::Never,
            Self::Never => Self::Always,
            Self::Not(inner) => Arc::unwrap_or_clone(inner),
            Self::All(parts) => Self::Any(parts.iter().cloned().map(Self::negated).collect()),
            Self::Any(parts) => Self::All(parts.iter().cloned().map(Self::negated).collect()),
            other => Self::Not(Arc::new(other)),
        }
    }

    pub fn all(parts: Vec<Self>) -> Self {
        let mut all = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                Self::Always => {}
                Self::Never => return Self::Never,
                Self::All(inner) => all.extend(inner.iter().cloned()),
                other => all.push(other),
            }
        }
        match all.len() {
            0 => Self::Always,
            1 => all.remove(0),
            _ => Self::All(all.into()),
        }
    }

    pub fn any(parts: Vec<Self>) -> Self {
        let mut any = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                Self::Never => {}
                Self::Always => return Self::Always,
                Self::Any(inner) => any.extend(inner.iter().cloned()),
                other => any.push(other),
            }
        }
        match any.len() {
            0 => Self::Never,
            1 => any.remove(0),
            _ => Self::Any(any.into()),
        }
    }
}

impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let list = |f: &mut fmt::Formatter, parts: &[Self], between: &str| {
            for (at, part) in parts.iter().enumerate() {
                if at > 0 {
                    f.write_str(between)?;
                }
                match part {
                    Self::All(_) | Self::Any(_) => write!(f, "({part})")?,
                    _ => write!(f, "{part}")?,
                }
            }
            Ok(())
        };
        match self {
            Self::Always => f.write_str("always"),
            Self::Never => f.write_str("never"),
            Self::Is(unknown, value) if value.is_empty() => {
                write!(f, "{} is empty", unknown.name())
            }
            Self::Is(unknown, value) => write!(f, "{} = {value}", unknown.name()),
            Self::IsSet(unknown) => write!(f, "{} is given", unknown.name()),
            Self::True(test) => write!(f, "{test}"),
            Self::Not(inner) => match &**inner {
                Self::Is(unknown, value) if value.is_empty() => {
                    write!(f, "{} is not empty", unknown.name())
                }
                Self::Is(unknown, value) => write!(f, "{} != {value}", unknown.name()),
                Self::IsSet(unknown) => write!(f, "{} is not given", unknown.name()),
                inner => write!(f, "not ({inner})"),
            },
            Self::All(parts) => list(f, parts, " and "),
            Self::Any(parts) => list(f, parts, " or "),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All the options have the same value.
    struct One(Option<String>);

    impl Configuration for One {
        fn option(&self, _: &str) -> Option<String> {
            self.0.clone()
        }

        fn shell(&self, _: &str) -> String {
            String::new()
        }

        fn configure(&self, _: &str) -> String {
            String::new()
        }
    }

    fn option(conditions: &mut Conditions, name: &str) -> UnknownId {
        conditions.unknown(Unknown::Option(name.into()))
    }

    #[test]
    fn equal_conditions_have_the_same_number() {
        let mut all = Conditions::new(None);
        let (a, b) = (option(&mut all, "A"), option(&mut all, "B"));
        let (yes, no, one) = (all.is(a, "yes"), all.is(a, "no"), all.is(b, "1"));
        assert_eq!(all.and(yes, no), When::NEVER);
        let either = all.or(yes, no);
        assert_eq!(all.without(either, no), yes);
        let left = all.and(either, one);
        let (first, second) = (all.and(yes, one), all.and(no, one));
        assert_eq!(all.or(first, second), left);
        let opposite = all.not(left);
        assert_eq!(all.or(left, opposite), When::ALWAYS);
        assert_eq!(all.not(opposite), left);
    }

    #[test]
    fn an_option_that_nobody_gives_is_empty() {
        let mut all = Conditions::new(None);
        let a = option(&mut all, "A");
        let (empty, set) = (all.is_empty(a), all.is_set(a));
        let given_empty = all.and(empty, set);
        assert_ne!(given_empty, When::NEVER);
        let other = all.is(a, "x");
        let holds = |when, value: Option<&str>| {
            let value = One(value.map(str::to_owned));
            all.describe(when).holds(&value).unwrap()
        };
        assert!(holds(empty, None) && !holds(set, None));
        assert!(holds(empty, Some("")) && holds(set, Some("")) && holds(given_empty, Some("")));
        assert!(holds(other, Some("x")) && !holds(other, Some("y")) && !holds(other, None));
    }

    #[test]
    fn simplified_when_something_is_known() {
        let mut all = Conditions::new(None);
        let (a, b) = (option(&mut all, "A"), option(&mut all, "B"));
        let (yes, one) = (all.is(a, "yes"), all.is(b, "1"));
        let both = all.and(yes, one);
        assert_eq!(all.simplify(both, yes), one);
        assert_eq!(all.simplify(both, one), yes);
        let not_yes = all.not(yes);
        assert_eq!(all.simplify(both, not_yes), When::NEVER);
        assert_eq!(all.simplify(yes, both), When::ALWAYS);
    }

    /// The short way for two conditions without any common unknown gives the same as the long one.
    #[test]
    fn conditions_that_are_apart() {
        const COUNT: usize = 6;
        // In the second one, all the unknowns share the same bit: the short way is never taken.
        let [mut short, mut long] = [1, 256].map(|step| {
            let mut all = Conditions::new(None);
            for number in 0..COUNT * step {
                let name = match number % step {
                    0 => format!("O{}", number / step),
                    _ => format!("unused{number}"),
                };
                option(&mut all, &name);
            }
            (all, step as u32)
        });
        let mut seed = 1u32;
        let mut random = |most: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % most
        };
        let mut count = 0;
        for _ in 0..3000 {
            // Two conditions, from the same operations.
            let steps: Vec<_> = (0..random(5) + 2)
                .map(|_| (random(COUNT as u32), random(4), random(4), random(2)))
                .collect();
            let mut found = [&mut short, &mut long].map(|(all, step)| {
                let mut both = [When::NEVER; 2];
                for &(unknown, value, how, side) in &steps {
                    let unknown = UnknownId(unknown * *step);
                    let one = match value {
                        3 => all.is_set(unknown),
                        value => all.is(unknown, ["", "y", "m"][value as usize]),
                    };
                    let known = &mut both[side as usize];
                    *known = match how {
                        0 | 1 => all.or(*known, one),
                        2 => all.without(one, *known),
                        _ => all.and(*known, one),
                    };
                }
                let [when, known] = both;
                let is_apart = all.are_apart(when, known);
                let found = [all.inside(when, known), all.simplify(when, known)];
                let shown = found.map(|when| all.describe(when).to_string());
                let is_never = all.are_never_both(when, known);
                let is_same = is_never == (all.and(when, known) == When::NEVER);
                let is_end = |when| matches!(when, When::ALWAYS | When::NEVER);
                assert!(is_same);
                (shown, is_never, is_apart && !is_end(when) && !is_end(known))
            });
            count += usize::from(found[0].2);
            assert!(!found[1].2);
            found[0].2 = false;
            assert_eq!(found[0], found[1]);
        }
        assert!(count > 300, "{count}");
    }

    /// `A` is one of 40 optional words: a tree that ends with `A` would need 2^40 nodes.
    #[test]
    fn too_long() {
        let mut conditions = Conditions::new(None);
        let options = 0..40;
        let options = options.map(|number| option(&mut conditions, &format!("O{number}")));
        let options: Vec<_> = options.collect();
        let word = option(&mut conditions, "A");
        let mut any = When::NEVER;
        for (number, option) in options.iter().enumerate() {
            let there = conditions.is(*option, "y");
            let same = conditions.is(word, &format!("name{number}"));
            let both = conditions.and(there, same);
            any = conditions.or(any, both);
        }
        assert!(conditions.nodes.len() < 40 * 4 * MOST_NEW_NODES);
        // Nobody can say it is true, but it isn't said to be false either.
        assert!(!matches!(any, When::ALWAYS | When::NEVER));
        assert!(
            conditions
                .describe(any)
                .holds(&One(Some("y".into())))
                .is_err()
        );
    }

    /// Each operation is small enough, but a line asks for thousands of them.
    #[test]
    fn too_many_for_a_line() {
        let grown = |has_line: bool| {
            let mut conditions = Conditions::new(None);
            let options: Vec<_> = (0..60)
                .map(|number| option(&mut conditions, &format!("O{number}")))
                .collect();
            let words: Vec<_> = (0..30)
                .map(|number| option(&mut conditions, &format!("A{number}")))
                .collect();
            if has_line {
                conditions.start_line();
            }
            for word in words {
                let mut any = When::NEVER;
                for (number, option) in options.iter().enumerate() {
                    let there = conditions.is(*option, "y");
                    let same = conditions.is(word, &format!("name{number}"));
                    let both = conditions.and(there, same);
                    any = conditions.or(any, both);
                }
                assert!(!matches!(any, When::ALWAYS | When::NEVER));
            }
            conditions.size()
        };
        let (without, with) = (grown(false), grown(true));
        // The opposites of the conditions count too.
        assert!(with < 3 * MOST_IN_LINE, "{with}");
        assert!(without > 2 * with, "{without} {with}");
    }

    #[test]
    fn readable() {
        let mut all = Conditions::new(None);
        let (a, b) = (option(&mut all, "A"), option(&mut all, "B"));
        let (yes, no, one) = (all.is(a, "yes"), all.is(a, "no"), all.is(b, "1"));
        let text = |all: &Conditions, when| all.describe(when).to_string();
        let either = all.or(yes, no);
        assert_eq!(text(&all, either), "A = yes or A = no");
        let neither = all.not(either);
        assert_eq!(text(&all, neither), "A != yes and A != no");
        let left = all.or(yes, one);
        assert_eq!(text(&all, left), "A = yes or B = 1");
        let left = all.without(one, yes);
        assert_eq!(text(&all, left), "A != yes and B = 1");
        let empty = all.is_empty(a);
        assert_eq!(text(&all, empty), "A is empty");
        let set = all.is_set(a);
        assert_eq!(text(&all, set), "A is given");
        let text = Partial(vec![PartialPart::Unknown(Unknown::Option("CC".into()))]);
        let test = Test::Contains(text, Partial(vec![PartialPart::Known("gcc".into())]));
        let test = all.test(test);
        let not = all.not(test);
        assert_eq!(all.describe(not).to_string(), "not (CC contains gcc)");
    }
}
