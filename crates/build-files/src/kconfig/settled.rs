//! The value of each option in one configuration, from the few values that a `defconfig` gives. The others are found as the
//! program of Kconfig does it: what can be chosen, the usual values, what is turned on by others.
//!
//! What only the compiler or the computer says is not known, nor what depends on it.

use std::rc::Rc;

use super::{Described, Entry, Expr, Form, Kconfig, Kind, Operand, Value};
use crate::hash::{HashMap, HashSet};

/// All the options that are described, with their whole names: `CONFIG_A`.
#[derive(Debug, Default)]
pub(crate) struct Settled {
    /// Those that have a value, written as in a `.config`.
    pub on: Vec<(Box<str>, Box<str>)>,
    pub off: Vec<Box<str>>,
    /// Those whose value is not known.
    pub unclear: Vec<Box<str>>,
}

/// The value is between these two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    least: Value,
    most: Value,
}

impl Span {
    const NO: Self = Self::only(Value::No);
    const YES: Self = Self::only(Value::Yes);
    const ANY: Self = Self {
        least: Value::No,
        most: Value::Yes,
    };

    const fn only(value: Value) -> Self {
        Self {
            least: value,
            most: value,
        }
    }

    fn is(one: bool) -> Self {
        if one { Self::YES } else { Self::NO }
    }

    fn and(self, other: Self) -> Self {
        Self {
            least: self.least.min(other.least),
            most: self.most.min(other.most),
        }
    }

    fn or(self, other: Self) -> Self {
        Self {
            least: self.least.max(other.least),
            most: self.most.max(other.most),
        }
    }

    fn not(self) -> Self {
        let other = |value| match value {
            Value::No => Value::Yes,
            Value::Module => Value::Module,
            Value::Yes => Value::No,
        };
        Self {
            least: other(self.most),
            most: other(self.least),
        }
    }

    /// One or the other: nobody knows which one.
    fn either(self, other: Self) -> Self {
        Self {
            least: self.least.min(other.least),
            most: self.most.max(other.most),
        }
    }

    fn is_never(self) -> bool {
        self.most == Value::No
    }

    /// At least `m`.
    fn is_sure(self) -> bool {
        self.least > Value::No
    }

    fn known(self) -> Option<Value> {
        (self.least == self.most).then_some(self.least)
    }
}

/// A text is as it is written, without the quotes around: `a \"b\"`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Text {
    /// The option isn't there.
    Nothing,
    Known(Rc<str>),
    Unknown,
}

impl Text {
    fn either(self, other: Self) -> Self {
        if self == other { self } else { Self::Unknown }
    }
}

#[derive(Clone, Debug)]
enum Found {
    Switch(Span),
    Text(Text),
}

struct Settling<'k> {
    kconfig: &'k Kconfig,
    /// What the configuration gives, without `CONFIG_`. With the place of each one: the last one counts in a choice.
    given: &'k HashMap<Box<str>, (usize, Box<str>)>,
    architecture: Option<&'k str>,
    known: HashMap<Rc<str>, Found>,
    /// Those that are being searched.
    busy: HashSet<Rc<str>>,
    /// The options that can be the one of each choice.
    choices: HashMap<usize, HashMap<Rc<str>, Span>>,
}

impl Kconfig {
    /// `given` is in the order of the configuration, with whole names. A text has its quotes.
    pub fn settle(&self, given: &[(Box<str>, Box<str>)], architecture: Option<&str>) -> Settled {
        let named = given.iter().enumerate().filter_map(|(at, (name, value))| {
            let name = name.strip_prefix("CONFIG_")?;
            let inside = value.strip_prefix('"');
            let inside = inside.and_then(|text| text.strip_suffix('"'));
            Some((name.into(), (at, inside.unwrap_or(value).into())))
        });
        let named: HashMap<Box<str>, _> = named.collect();
        let mut settling = Settling {
            kconfig: self,
            given: &named,
            architecture,
            known: HashMap::default(),
            busy: HashSet::default(),
            choices: HashMap::default(),
        };
        let mut found = Settled::default();
        for name in self.names() {
            let whole = format!("CONFIG_{name}").into();
            let value: Box<str> = match settling.value(&name) {
                Found::Switch(span) => match span.known() {
                    Some(Value::Yes) => "y".into(),
                    Some(Value::Module) => "m".into(),
                    Some(Value::No) => {
                        found.off.push(whole);
                        continue;
                    }
                    None => {
                        found.unclear.push(whole);
                        continue;
                    }
                },
                Found::Text(Text::Nothing) => {
                    found.off.push(whole);
                    continue;
                }
                Found::Text(Text::Unknown) => {
                    found.unclear.push(whole);
                    continue;
                }
                Found::Text(Text::Known(text)) => match settling.kind(&self.options[&name]).1 {
                    Form::Quoted => format!("\"{text}\"").into(),
                    _ => (*text).into(),
                },
            };
            found.on.push((whole, value));
        }
        // Another file describes them.
        if self.has_lost {
            let others = given.iter().filter(|(name, _)| {
                let name = name.strip_prefix("CONFIG_");
                name.is_some_and(|name| !self.options.contains_key(name))
            });
            for (name, value) in others {
                match &**value {
                    "n" => found.off.push(name.clone()),
                    _ => found.on.push((name.clone(), value.clone())),
                }
            }
        }
        found
    }
}

impl Settling<'_> {
    fn value(&mut self, name: &Rc<str>) -> Found {
        if let Some(known) = self.known.get(name) {
            return known.clone();
        }
        let kconfig = self.kconfig;
        let Some(option) = kconfig.options.get(name) else {
            return Found::Switch(Span::NO);
        };
        let is_text = self.kind(option).0 == Kind::Text;
        if option
            .entries
            .iter()
            .all(|one| self.is_elsewhere(&one.needs))
        {
            return match is_text {
                true => Found::Text(Text::Nothing),
                false => Found::Switch(Span::NO),
            };
        }
        if !self.busy.insert(name.clone()) {
            // Kconfig does the same.
            return match is_text {
                true => Found::Text(Text::Known("".into())),
                false => Found::Switch(Span::NO),
            };
        }
        let found = match is_text {
            true => Found::Text(self.text(name, option)),
            false => Found::Switch(self.switch(name, option)),
        };
        self.busy.remove(name);
        self.known.insert(name.clone(), found.clone());
        found
    }

    fn span(&mut self, name: &Rc<str>) -> Span {
        match self.value(name) {
            Found::Switch(span) => span,
            // In a condition, a text is `n`.
            Found::Text(_) => Span::NO,
        }
    }

    fn kind(&self, option: &Described) -> (Kind, Form) {
        let own = option.entries.iter();
        let mut own = own.filter(|one| !self.is_elsewhere(&one.needs));
        let usual = (option.kind.unwrap_or(Kind::Bool), Form::default());
        own.find_map(|one| one.kind).unwrap_or(usual)
    }

    /// Whether it is only for another architecture. No option is looked at: those of all the architectures together can
    /// need each other.
    fn is_elsewhere(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Architecture(name) => self.architecture.is_some_and(|own| *own != **name),
            Expr::And(one, other) => self.is_elsewhere(one) || self.is_elsewhere(other),
            Expr::Or(one, other) => self.is_elsewhere(one) && self.is_elsewhere(other),
            _ => false,
        }
    }

    fn modules(&mut self) -> Span {
        let modules = self.kconfig.modules.clone();
        modules.map_or(Span::NO, |name| self.span(&name))
    }

    /// `m` is `y` for an option that can't be `m`.
    fn raised(&mut self, span: Span, option: &Described) -> Span {
        if span.least != Value::Module && span.most != Value::Module {
            return span;
        }
        let modules = match self.kind(option).0 {
            Kind::Tristate => self.modules(),
            _ => Span::NO,
        };
        let up = |value: Value| value.max(if value > Value::No { Value::Yes } else { value });
        Span {
            least: match modules.is_never() {
                true => up(span.least),
                false => span.least,
            },
            most: match modules.is_sure() {
                true => span.most,
                false => up(span.most),
            },
        }
    }

    /// Whether the user can choose it.
    fn visible(&mut self, option: &Described) -> Span {
        let mut found = Span::NO;
        for entry in &option.entries {
            let Some(asked) = &entry.asked else {
                continue;
            };
            let needs = self.expr(&entry.needs);
            if needs.is_never() {
                continue;
            }
            let mut asked = self.expr(asked).and(needs);
            if let Some(number) = entry.choice {
                asked = asked.and(self.choice_is_there(number));
            }
            found = found.or(asked);
        }
        self.raised(found, option)
    }

    fn switch(&mut self, name: &Rc<str>, option: &Described) -> Span {
        let visible = self.visible(option);
        let mut chosen = None;
        if visible.most == Value::Yes
            && let Some(number) = self.choice_of(option)
        {
            let own = self.choice(number).get(name).copied();
            let own = own.unwrap_or(Span::NO);
            if visible.least == Value::Yes {
                return own;
            }
            chosen = Some(own);
        }
        let given = self.given.get(&**name).map(|(_, value)| match &**value {
            "y" => Span::YES,
            "m" => Span::only(Value::Module),
            _ => Span::NO,
        });
        let mut found = match given {
            Some(given) if visible.is_sure() => given.and(visible),
            Some(given) if !visible.is_never() => {
                let hidden = match is_nothing_when_hidden(option) {
                    true => Span::NO,
                    false => self.usual(option),
                };
                given.and(visible).either(hidden)
            }
            _ => self.usual(option),
        };
        // `select` does nothing to an option of a choice.
        let mut entries = option.entries.iter();
        if !entries.any(|entry| entry.choice.is_some() && !self.is_elsewhere(&entry.needs)) {
            for (_, when) in &option.selected {
                found = found.or(self.expr(when));
            }
        }
        let found = self.raised(found, option);
        chosen.map_or(found, |chosen| chosen.either(found))
    }

    /// The value when the user gives none.
    fn usual(&mut self, option: &Described) -> Span {
        let mut found = None;
        let mut needs = Span::NO;
        let mut is_done = false;
        for entry in &option.entries {
            let inside = self.expr(&entry.needs);
            needs = needs.or(inside);
            for (value, _, when) in &entry.defaults {
                let when = self.expr(when).and(inside);
                if is_done || when.is_never() {
                    continue;
                }
                let value = self.expr(value).and(when);
                found = Some(found.map_or(value, |before: Span| before.either(value)));
                is_done = when.is_sure();
            }
        }
        let found = match found {
            Some(found) if is_done => found,
            Some(found) => found.either(Span::NO),
            None => Span::NO,
        };
        let mut implied = Span::NO;
        for (_, when) in &option.implied {
            implied = implied.or(self.expr(when));
        }
        if implied.is_never() {
            return found;
        }
        let with = found.or(implied).and(needs);
        match implied.is_sure() {
            true => with,
            false => with.either(found),
        }
    }

    /// Without any question, or any answer when it isn't needed, no option of a choice is on.
    fn choice_is_there(&mut self, number: usize) -> Span {
        let choice = &self.kconfig.choices[number];
        let is_given = |name: &Rc<str>| {
            let given = self.given.get(&**name);
            given.is_some_and(|(_, value)| **value == *"y")
        };
        if choice.is_optional && !choice.options.iter().any(is_given) {
            return Span::NO;
        }
        let asked = &choice.asked;
        asked.as_ref().map_or(Span::NO, |asked| self.expr(asked))
    }

    /// The choice that it is in, for this architecture.
    fn choice_of(&mut self, option: &Described) -> Option<usize> {
        let entries = option.entries.iter();
        let mut entries = entries.filter(|entry| entry.choice.is_some());
        let found = entries.find(|entry| !self.expr(&entry.needs).is_never())?;
        found.choice
    }

    fn choice(&mut self, number: usize) -> HashMap<Rc<str>, Span> {
        if let Some(known) = self.choices.get(&number) {
            return known.clone();
        }
        // When it needs itself.
        self.choices.insert(number, HashMap::default());
        let kconfig = self.kconfig;
        let choice = &kconfig.choices[number];
        let given = choice.options.iter().filter_map(|name| {
            let (at, value) = self.given.get(&**name)?;
            (**value == *"y").then_some((*at, name))
        });
        let given = given.max().map(|(_, name)| (name, Expr::YES));
        let usual = choice.defaults.iter();
        let usual = usual.map(|(name, when)| (name, when.clone()));
        let first = choice.options.iter().map(|name| (name, Expr::YES));
        let mut possible: Vec<Rc<str>> = Vec::new();
        let mut is_done = false;
        for (name, when) in given.into_iter().chain(usual).chain(first) {
            let Some(option) = kconfig.options.get(name) else {
                continue;
            };
            let when = self.expr(&when).and(self.visible(option));
            if when.is_never() {
                continue;
            }
            if !possible.contains(name) {
                possible.push(name.clone());
            }
            if when.is_sure() {
                is_done = true;
                break;
            }
        }
        let span = match possible.len() == 1 && is_done {
            true => Span::YES,
            false => Span::ANY,
        };
        let found: HashMap<_, _> = possible.into_iter().map(|name| (name, span)).collect();
        self.choices.insert(number, found.clone());
        found
    }

    fn text(&mut self, name: &Rc<str>, option: &Described) -> Text {
        let visible = self.visible(option);
        let given = self.given.get(&**name).map(|(_, value)| &**value);
        let found = match given {
            Some(given) if visible.is_sure() => Text::Known(given.into()),
            Some(given) if !visible.is_never() => {
                let hidden = match is_nothing_when_hidden(option) {
                    true => Text::Nothing,
                    false => self.usual_text(option, visible),
                };
                Text::Known(given.into()).either(hidden)
            }
            _ => self.usual_text(option, visible),
        };
        match (found, self.kind(option).1) {
            (Text::Known(text), form @ (Form::Number | Form::Hexadecimal)) => {
                self.in_range(text, &option.entries, form)
            }
            (found, _) => found,
        }
    }

    fn usual_text(&mut self, option: &Described, visible: Span) -> Text {
        let mut found: Option<Text> = None;
        for entry in &option.entries {
            let inside = self.expr(&entry.needs);
            for (_, value, when) in &entry.defaults {
                let when = self.expr(when).and(inside);
                if when.is_never() {
                    continue;
                }
                let value = self.operand(value);
                let value = match value.as_deref() {
                    Some([one]) => Text::Known(one.clone()),
                    _ => Text::Unknown,
                };
                let value = found
                    .take()
                    .map_or(value.clone(), |found| found.either(value));
                if when.is_sure() {
                    return value;
                }
                found = Some(value);
            }
        }
        let last = match visible.is_sure() {
            true => Text::Known("".into()),
            false if visible.is_never() => Text::Nothing,
            false => Text::Unknown,
        };
        found.map_or(last.clone(), |found| found.either(last))
    }

    fn in_range(&mut self, text: Rc<str>, entries: &[Entry], form: Form) -> Text {
        for entry in entries {
            let inside = self.expr(&entry.needs);
            for (low, high, when) in &entry.ranges {
                let when = self.expr(when).and(inside);
                if when.is_never() {
                    continue;
                }
                let mut limit = |operand| {
                    let found = self.operand(operand)?;
                    let [one] = &found[..] else {
                        return None;
                    };
                    number(one)
                };
                let (Some(low), Some(high)) = (limit(low), limit(high)) else {
                    return Text::Unknown;
                };
                let own = number(&text).unwrap_or(0);
                let right = match own {
                    _ if own < low => low,
                    _ if own > high => high,
                    _ if when.is_sure() => return Text::Known(text),
                    _ => continue,
                };
                if !when.is_sure() {
                    return Text::Unknown;
                }
                let right = match form {
                    Form::Hexadecimal => format!("{right:#x}"),
                    _ => right.to_string(),
                };
                return Text::Known(right.into());
            }
        }
        Text::Known(text)
    }

    fn expr(&mut self, expr: &Expr) -> Span {
        match expr {
            Expr::Known(value) => Span::only(*value),
            Expr::Option(name) => self.span(name),
            Expr::Not(inside) => self.expr(inside).not(),
            Expr::And(one, other) => {
                if self.is_elsewhere(expr) {
                    return Span::NO;
                }
                let one = self.expr(one);
                if one.is_never() {
                    return one;
                }
                one.and(self.expr(other))
            }
            Expr::Or(one, other) => {
                let one = self.expr(one);
                if one == Span::YES {
                    return one;
                }
                one.or(self.expr(other))
            }
            Expr::Same(one, other, true) => self.compared(one, "=", other),
            Expr::Same(one, other, false) => self.compared(one, "!=", other),
            Expr::Compared(one, sign, other) => self.compared(one, sign, other),
            Expr::Modules => Span::only(Value::Module).and(self.modules()),
            Expr::Asked(text) => match self.filled(text).as_deref() {
                Some("y") => Span::YES,
                Some("m") => Span::only(Value::Module),
                Some(_) => Span::NO,
                None => Span::ANY,
            },
            Expr::Architecture(name) => match self.architecture {
                Some(own) => Span::is(*own == **name),
                None => Span::ANY,
            },
        }
    }

    fn compared(&mut self, one: &Operand, sign: &str, other: &Operand) -> Span {
        let (Some(one), Some(other)) = (self.operand(one), self.operand(other)) else {
            return Span::ANY;
        };
        let pairs = one
            .iter()
            .flat_map(|one| other.iter().map(move |other| (one, other)));
        let answers = pairs.map(|(one, other)| {
            let order = match (number(one), number(other)) {
                (Some(one), Some(other)) => one.cmp(&other),
                _ => one.cmp(other),
            };
            Span::is(match sign {
                "=" => order.is_eq(),
                "!=" => order.is_ne(),
                "<" => order.is_lt(),
                "<=" => order.is_le(),
                ">" => order.is_gt(),
                _ => order.is_ge(),
            })
        });
        answers.reduce(Span::either).unwrap_or(Span::ANY)
    }

    /// All the texts that it can be. `None` when nobody knows.
    fn operand(&mut self, operand: &Operand) -> Option<Vec<Rc<str>>> {
        let name = match operand {
            // Kconfig has two ways to write a `\`.
            Operand::Text(text) if text.contains('\\') => return None,
            Operand::Text(text) if text.contains('"') => {
                return Some(vec![self.filled(text)?.replace('"', "\\\"").into()]);
            }
            Operand::Text(text) => return Some(vec![self.filled(text)?]),
            // A word that is not an option is a text.
            Operand::Option(name) if !self.kconfig.options.contains_key(name) => {
                return Some(vec![name.clone()]);
            }
            Operand::Option(name) => name,
        };
        match self.value(name) {
            Found::Switch(span) => {
                let all = [(Value::No, "n"), (Value::Module, "m"), (Value::Yes, "y")];
                let inside = all.iter();
                let inside = inside.filter(|(value, _)| (span.least..=span.most).contains(value));
                Some(inside.map(|(_, text)| (*text).into()).collect())
            }
            Found::Text(Text::Known(text)) => Some(vec![text]),
            Found::Text(Text::Nothing) => Some(vec!["".into()]),
            Found::Text(Text::Unknown) => None,
        }
    }

    /// With the architecture. `None` when the text needs something else.
    fn filled(&self, text: &Rc<str>) -> Option<Rc<str>> {
        if !text.contains('$') {
            return Some(text.clone());
        }
        let own = self.architecture?;
        let text = text.replace("$(SRCARCH)", own).replace("$(ARCH)", own);
        (!text.contains('$')).then(|| text.into())
    }
}

/// When the user can always choose it where it exists: hidden, it isn't there, and has no usual value.
fn is_nothing_when_hidden(option: &Described) -> bool {
    let is_always_asked = |one: &Entry| matches!(one.asked, Some(Expr::Known(Value::Yes)));
    let mut entries = option.entries.iter();
    entries.all(|one| is_always_asked(one) && one.choice.is_none())
}

fn number(text: &str) -> Option<i128> {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(digits) => (-1, digits),
        None => (1, text),
    };
    let hexadecimal = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"));
    let found = match hexadecimal {
        Some(digits) => u64::from_str_radix(digits, 16).ok()?,
        None => digits.parse().ok()?,
    };
    Some(sign * i128::from(found))
}
